//! Embed already-fetched, same-origin SVG sprites into the rasterizer input.
//! Each sprite gets a private ID prefix so its paint servers and symbols
//! cannot collide with definitions in the referring SVG or another sprite.
use resvg::usvg::roxmltree::{Document, Node};
use simplecss::{AttributeOperator, Declaration, DeclarationTokenizer, PseudoClass, StyleSheet};
use std::{borrow::Cow, collections::HashMap, fmt::Write, ops::Range};

const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";

pub(super) fn with_external_symbols<'a>(xml: &'a str, sprites: &[(&str, &str)]) -> Cow<'a, str> {
    if sprites.is_empty() {
        return Cow::Borrowed(xml);
    }
    let Ok(document) = Document::parse(xml) else {
        return Cow::Borrowed(xml);
    };
    let Some(first_child) = document.root_element().first_child() else {
        return Cow::Borrowed(xml);
    };
    let mut prefix = "lp-sprite-".to_owned();
    while xml.contains(&prefix) {
        prefix.push('_');
    }
    let mut definitions = String::new();
    let mut edits = Vec::new();
    for (index, (path, sprite)) in sprites.iter().enumerate() {
        let Ok(sprite_doc) = Document::parse(sprite) else {
            continue;
        };
        let sprite_root = sprite_doc.root_element();
        if !sprite_root.has_tag_name((SVG, "svg")) {
            continue;
        }
        let ids: HashMap<_, _> = sprite_root
            .descendants()
            .filter_map(|node| node.attribute("id"))
            .enumerate()
            .map(|(id_index, id)| (id, format!("{prefix}{index}-{id_index}")))
            .collect();
        let old_edits = edits.len();
        for node in document
            .descendants()
            .filter(|n| n.has_tag_name((SVG, "use")) || n.has_tag_name("use"))
        {
            let Some(href) = use_href(node) else { continue };
            let Some((source, id)) = href.value().split_once('#') else {
                continue;
            };
            if source == *path {
                if let Some(replacement) = ids.get(id) {
                    edits.push((href.range_value(), format!("#{replacement}")));
                }
            }
        }
        if old_edits == edits.len() {
            continue;
        }

        let sprite_edits = document_edits(sprite, sprite_root, &ids);
        definitions.push_str(&apply_edits(sprite, sprite_root.range(), sprite_edits));
    }
    if edits.is_empty() {
        return Cow::Borrowed(xml);
    }
    let insert = first_child.range().start;
    // Resolve the host CSS in its own tree too. A selector in either document
    // must not match the other document's nodes after the XML is assembled.
    edits.extend(document_edits(
        xml,
        document.root_element(),
        &HashMap::new(),
    ));
    edits.push((insert..insert, format!("<defs>{definitions}</defs>")));
    Cow::Owned(apply_edits(xml, 0..xml.len(), edits))
}

fn document_edits(
    xml: &str,
    root: Node<'_, '_>,
    ids: &HashMap<&str, String>,
) -> Vec<(Range<usize>, String)> {
    let style_nodes: Vec<_> = root
        .descendants()
        .filter(|n| n.has_tag_name("style"))
        .collect();
    let sheets: Vec<String> = style_nodes
        .iter()
        .filter(|node| {
            node.attribute("type")
                .is_none_or(|value| value.eq_ignore_ascii_case("text/css"))
        })
        .map(|node| {
            node.children()
                .filter_map(|child| child.is_text().then(|| child.text()).flatten())
                .collect()
        })
        .collect();
    let mut stylesheet = StyleSheet::new();
    for css in &sheets {
        stylesheet.parse_more(css);
    }
    let mut edits: Vec<_> = style_nodes
        .iter()
        .map(|node| (node.range(), String::new()))
        .collect();
    for node in root.descendants().filter(Node::is_element) {
        if node.has_tag_name("style") {
            continue;
        }
        let style = inline_cascade(node, &stylesheet, ids);
        if let Some(style) = &style {
            let value = escape_attribute(style);
            if let Some(attr) = node.attribute_node("style") {
                edits.push((attr.range_value(), value));
            } else {
                let start = node.range().start + 1;
                let end = start
                    + xml[start..]
                        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
                        .unwrap();
                edits.push((end..end, format!(" style=\"{value}\"")));
            }
        }
        for attr in node.attributes() {
            let value = attr.value();
            let replacement = match attr.name() {
                "id" => ids.get(value).cloned(),
                "href" => value
                    .strip_prefix('#')
                    .and_then(|id| ids.get(id))
                    .map(|id| format!("#{id}")),
                "style" if style.is_some() => None,
                _ => rewrite_urls(value, ids),
            };
            if let Some(replacement) = replacement {
                edits.push((attr.range_value(), escape_attribute(&replacement)));
            }
        }
    }
    edits
}

fn inline_cascade(
    node: Node<'_, '_>,
    sheet: &StyleSheet<'_>,
    ids: &HashMap<&str, String>,
) -> Option<String> {
    let matched = sheet
        .rules
        .iter()
        .filter(|rule| rule.selector.matches(&SvgElement(node)))
        .flat_map(|rule| rule.declarations.iter().copied());
    let mut matched = matched.peekable();
    matched.peek()?;
    let inline = DeclarationTokenizer::from(node.attribute("style").unwrap_or(""));
    let mut selected: HashMap<String, (usize, Declaration<'_>)> = HashMap::new();
    // simplecss supplies rules in stable specificity order. Inline declarations
    // win ties, and only an important declaration can replace an important one.
    for (order, declaration) in matched.chain(inline).enumerate() {
        let name = declaration.name.to_ascii_lowercase();
        if selected
            .get(&name)
            .is_none_or(|(_, existing)| !existing.important || declaration.important)
        {
            selected.insert(name, (order, declaration));
        }
    }
    let mut declarations: Vec<_> = selected.into_iter().collect();
    declarations.sort_unstable_by_key(|(_, (order, _))| *order);
    let mut style = String::new();
    for (name, (_, declaration)) in declarations {
        let value = rewrite_urls(declaration.value, ids);
        let priority = if declaration.important {
            "!important"
        } else {
            ""
        };
        write!(
            &mut style,
            "{name}:{}{priority};",
            value.as_deref().unwrap_or(declaration.value)
        )
        .unwrap();
    }
    Some(style)
}

struct SvgElement<'a, 'input>(Node<'a, 'input>);

impl simplecss::Element for SvgElement<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.0.parent_element().map(Self)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.0.prev_sibling_element().map(Self)
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.0.tag_name().name() == name
    }

    fn attribute_matches(&self, name: &str, operator: AttributeOperator<'_>) -> bool {
        self.0
            .attribute(name)
            .is_some_and(|value| operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: PseudoClass<'_>) -> bool {
        matches!(class, PseudoClass::FirstChild) && self.0.prev_sibling_element().is_none()
    }
}

fn use_href<'a, 'input>(
    node: Node<'a, 'input>,
) -> Option<resvg::usvg::roxmltree::Attribute<'a, 'input>> {
    node.attribute_node("href")
        .or_else(|| node.attribute_node((XLINK, "href")))
}

fn rewrite_urls(value: &str, ids: &HashMap<&str, String>) -> Option<String> {
    let mut edits = Vec::new();
    for (start, _) in value.match_indices("url(") {
        let start = start + 4;
        let Some(length) = value[start..].find(')') else {
            break;
        };
        let end = start + length;
        let target = value[start..end].trim().trim_matches(['\'', '"']);
        if let Some(id) = target.strip_prefix('#').and_then(|id| ids.get(id)) {
            edits.push((start..end, format!("#{id}")));
        }
    }
    (!edits.is_empty()).then(|| apply_edits(value, 0..value.len(), edits))
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn apply_edits(
    source: &str,
    range: Range<usize>,
    mut edits: Vec<(Range<usize>, String)>,
) -> String {
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = String::new();
    let mut offset = range.start;
    for (edit, replacement) in edits {
        if edit.start >= offset {
            out.push_str(&source[offset..edit.start]);
            out.push_str(&replacement);
            offset = edit.end;
        }
    }
    out.push_str(&source[offset..range.end]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_sprite_ids_and_rewrites_paint_and_symbol_references() {
        let xml = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><use href="a.svg#mark" width="20" height="20"/><use href="b.svg#mark" x="20" width="20" height="20"/></svg>"##;
        let a = r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><linearGradient id="g"><stop stop-color="red"/><stop offset="1" stop-color="red"/></linearGradient></defs><symbol id="mark" viewBox="0 0 20 20"><rect width="20" height="20" fill="url(#g)"/></symbol></svg>"##;
        let b = r##"<svg xmlns="http://www.w3.org/2000/svg"><symbol id="mark" viewBox="0 0 20 20"><rect width="20" height="20" fill="blue"/></symbol></svg>"##;
        let output = with_external_symbols(xml, &[("a.svg", a), ("b.svg", b)]);
        let tree = resvg::usvg::Tree::from_str(&output, &Default::default()).unwrap();
        let mut pixels = tiny_skia::Pixmap::new(40, 20).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        assert_eq!(pixels.pixel(10, 10).unwrap().red(), 255);
        assert_eq!(pixels.pixel(30, 10).unwrap().blue(), 255);
    }

    #[test]
    fn resolves_each_stylesheet_before_embedding_the_sprite() {
        let host = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="20">
            <style>.paint { fill:#1849c0!important }</style>
            <use href="a.svg#mark" width="20" height="20"/>
            <use href="b.svg#mark" x="20" width="20" height="20"/>
            <rect class="paint" x="40" width="20" height="20"/>
        </svg>"##;
        let a = r##"<svg xmlns="http://www.w3.org/2000/svg"><style><![CDATA[
            rect { fill:#b51a36 }
            symbol > .paint { fill:#188548 }
            #right { fill:url("#g") !important }
            .stop { stop-color:#e38a13 }
        ]]></style><defs><linearGradient id="g"><stop class="stop"/><stop offset="1" class="stop"/></linearGradient></defs>
        <symbol id="mark" viewBox="0 0 20 20">
            <rect class="paint" width="10" height="20"/>
            <rect id="right" class="paint" x="10" width="10" height="20" style="fill:black"/>
        </symbol></svg>"##;
        let b = r##"<svg xmlns="http://www.w3.org/2000/svg"><style>
            .paint { fill:#922dc0!important }
        </style><symbol id="mark" viewBox="0 0 20 20">
            <rect class="paint" width="10" height="20"/>
            <rect class="paint" x="10" width="10" height="20" style="fill:#242752!important"/>
        </symbol></svg>"##;
        let output = with_external_symbols(host, &[("a.svg", a), ("b.svg", b)]);
        let tree = resvg::usvg::Tree::from_str(&output, &Default::default()).unwrap();
        let mut pixels = tiny_skia::Pixmap::new(60, 20).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        for (x, expected) in [
            (5, [24, 133, 72]),
            (15, [227, 138, 19]),
            (25, [146, 45, 192]),
            (35, [36, 39, 82]),
            (45, [24, 73, 192]),
        ] {
            let pixel = pixels.pixel(x, 10).unwrap();
            assert_eq!(
                [pixel.red(), pixel.green(), pixel.blue()],
                expected,
                "x={x}"
            );
        }
    }
}
