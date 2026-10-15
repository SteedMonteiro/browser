//! On-demand CSS boxes for PNG captures. Taffy handles block/flex/grid layout;
//! Parley shapes text once per anonymous inline box, then reuses the layout
//! during intrinsic measurement. No window system, GPU or animation clock.
use super::{
    LpRenderOpts, LpWriteFn, Renderer, Rgb, Sink, MAX_RASTER_DIM, MAX_RASTER_PIXELS,
    RC_ENCODE_FAILED, RC_INVALID, RC_NO_RASTER, RC_OK, RC_PANIC, RC_WRITE_REFUSED,
    RENDER_MEASURE_ONLY,
};
use parley::{
    Alignment, AlignmentOptions, FontFamily, FontStyle, FontWeight, LineHeight, OverflowWrap,
    PositionedLayoutItem, StyleProperty, TextStyle, WhiteSpaceCollapse,
};
use std::{borrow::Cow, os::raw::c_void};
use taffy::prelude::*;
use taffy::style::{BoxSizing, GridAutoTracks, GridTemplateTracks, Overflow};
use tiny_skia::{
    Color, FillRule, IntRect, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform,
};

#[repr(C)]
pub struct Declaration {
    name: *const u8,
    name_len: usize,
    value: *const u8,
    value_len: usize,
}
#[repr(C)]
pub struct BoxNode {
    parent: u32,
    kind: u32,
    tag: *const u8,
    tag_len: usize,
    text: *const u8,
    text_len: usize,
    declarations: *const Declaration,
    declarations_len: usize,
    scroll_x: f32,
    scroll_y: f32,
    translate_x: f32,
}

// The ABI only borrows buffers owned by the capture arena for this call.
unsafe fn string<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if len == 0 {
        return Some("");
    }
    if ptr.is_null() || len > 16 * 1024 * 1024 {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()
}

#[derive(Clone)]
struct Typography {
    family: String,
    size: f32,
    weight: f32,
    italic: bool,
    underline: bool,
    strike: bool,
    color: [u8; 4],
    line_height: LineHeight,
    spacing: f32,
    align: Alignment,
    whitespace: String,
    transform: String,
}
impl Default for Typography {
    fn default() -> Self {
        Self {
            family: "sans-serif".into(),
            size: 16.0,
            weight: 400.0,
            italic: false,
            underline: false,
            strike: false,
            color: [0, 0, 0, 255],
            line_height: LineHeight::FontSizeRelative(1.2),
            spacing: 0.0,
            align: Alignment::Start,
            whitespace: "normal".into(),
            transform: String::new(),
        }
    }
}
#[derive(Clone)]
struct Visual {
    text: Typography,
    background: [u8; 4],
    border_colors: [[u8; 4]; 4],
    radius: [f32; 4],
    opacity: f32,
    visible: bool,
    z: i32,
}
impl Default for Visual {
    fn default() -> Self {
        Self {
            text: Typography::default(),
            background: [0; 4],
            border_colors: [[0; 4]; 4],
            radius: [0.0; 4],
            opacity: 1.0,
            visible: true,
            z: 0,
        }
    }
}
struct Node<'a> {
    style: Style,
    visual: Visual,
    inline: bool,
    fixed: bool,
    scroll_x: f32,
    scroll_y: f32,
    translate_x: f32,
    kind: u32,
    tag: &'a str,
    text: &'a str,
    children: Vec<usize>,
}

fn length(v: &str, font: f32, root: f32, viewport: Size<f32>) -> Option<String> {
    let v = v.trim();
    for (unit, factor) in [
        ("rem", root),
        ("em", font),
        ("vw", viewport.width / 100.0),
        ("vh", viewport.height / 100.0),
        ("vmin", viewport.width.min(viewport.height) / 100.0),
        ("vmax", viewport.width.max(viewport.height) / 100.0),
        ("pt", 96.0 / 72.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
    ] {
        if let Some(n) = v.strip_suffix(unit).and_then(|s| s.parse::<f32>().ok()) {
            return n.is_finite().then(|| format!("{}px", n * factor));
        }
    }
    if let Ok(n) = v.parse::<f32>() {
        return n.is_finite().then(|| format!("{n}px"));
    }
    Some(v.into())
}
fn px(v: &str, font: f32, root: f32, viewport: Size<f32>) -> Option<f32> {
    length(v, font, root, viewport)?
        .strip_suffix("px")?
        .parse::<f32>()
        .ok()
        .filter(|x| x.is_finite() && x.abs() <= 1_000_000.0)
}
fn number(v: &str) -> Option<f32> {
    v.parse::<f32>().ok().filter(|x| x.is_finite())
}
fn color(v: &str, current: [u8; 4]) -> Option<[u8; 4]> {
    color_at(v, current, 0)
}
fn color_at(v: &str, current: [u8; 4], depth: u8) -> Option<[u8; 4]> {
    if depth > 8 {
        return None;
    }
    let v = v.trim();
    if v.eq_ignore_ascii_case("currentcolor") {
        return Some(current);
    }
    if let Some(mix) = v
        .strip_prefix("color-mix(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let mut parts = Vec::new();
        let mut nested = 0usize;
        let mut start = 0;
        for (i, c) in mix.char_indices() {
            match c {
                '(' => nested += 1,
                ')' => nested = nested.saturating_sub(1),
                ',' if nested == 0 => {
                    parts.push(mix[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(mix[start..].trim());
        if parts.len() != 3 || !parts[0].eq_ignore_ascii_case("in srgb") {
            return None;
        }
        fn split_weight(part: &str) -> (&str, Option<f32>) {
            if let Some((c, w)) = part.rsplit_once(' ') {
                if let Some(n) = w.strip_suffix('%').and_then(number) {
                    return (c, Some(n / 100.0));
                }
            }
            (part, None)
        }
        let (a, aw) = split_weight(parts[1]);
        let (b, bw) = split_weight(parts[2]);
        let mut aw = aw.unwrap_or_else(|| bw.map(|w| 1.0 - w).unwrap_or(0.5));
        let mut bw = bw.unwrap_or(1.0 - aw);
        if aw < 0.0 || bw < 0.0 || aw + bw <= 0.0 {
            return None;
        }
        let multiplier = (aw + bw).min(1.0);
        let sum = aw + bw;
        aw /= sum;
        bw /= sum;
        let a = color_at(a, current, depth + 1)?;
        let b = color_at(b, current, depth + 1)?;
        let aa = a[3] as f32 / 255.0 * aw;
        let ba = b[3] as f32 / 255.0 * bw;
        let alpha = aa + ba;
        if alpha == 0.0 {
            return Some([0; 4]);
        }
        let mut result = [0; 4];
        for i in 0..3 {
            result[i] = ((a[i] as f32 * aa + b[i] as f32 * ba) / alpha).round() as u8;
        }
        result[3] = (alpha * multiplier * 255.0).round() as u8;
        return Some(result);
    }
    v.parse::<csscolorparser::Color>()
        .ok()
        .map(|c| c.to_rgba8())
}

fn is_inline(tag: &str) -> bool {
    matches!(
        tag,
        "span"
            | "a"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "u"
            | "s"
            | "del"
            | "ins"
            | "small"
            | "code"
            | "label"
            | "br"
            | "svg"
            | "img"
            | "input"
            | "button"
            | "textarea"
    )
}

unsafe fn nodes_from_ffi<'a>(
    raw: *const BoxNode,
    len: usize,
    viewport: Size<f32>,
) -> Option<Vec<Node<'a>>> {
    if len == 0 || len > 65536 || raw.is_null() {
        return None;
    }
    let mut nodes: Vec<Node> = Vec::with_capacity(len);
    let mut root_font = 16.0;
    for (i, r) in std::slice::from_raw_parts(raw, len).iter().enumerate() {
        if i > 0 && r.parent as usize >= i {
            return None;
        }
        if r.declarations_len > 256 || (r.declarations_len > 0 && r.declarations.is_null()) {
            return None;
        }
        let tag = string(r.tag, r.tag_len)?;
        let parent = if i > 0 {
            Some(&nodes[r.parent as usize])
        } else {
            None
        };
        let inherited = parent.map(|p| p.visual.text.clone()).unwrap_or_default();
        let mut node = Node {
            style: Style {
                display: Display::Block,
                box_sizing: BoxSizing::ContentBox,
                ..Default::default()
            },
            visual: Visual {
                text: inherited,
                visible: parent.is_none_or(|p| p.visual.visible),
                opacity: parent.map(|p| p.visual.opacity).unwrap_or(1.0),
                ..Default::default()
            },
            inline: r.kind == 1 || is_inline(tag),
            fixed: false,
            scroll_x: r.scroll_x,
            scroll_y: r.scroll_y,
            translate_x: r.translate_x,
            kind: r.kind,
            tag,
            text: string(r.text, r.text_len)?,
            children: Vec::new(),
        };
        // Small UA defaults; author declarations below override each property.
        if tag == "body" {
            node.style.margin = taffy::geometry::Rect::length(8.0);
        }
        if matches!(
            tag,
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" | "ul" | "ol" | "blockquote"
        ) {
            let size = match tag {
                "h1" => 32.0,
                "h2" => 24.0,
                "h3" => 18.72,
                "h4" => 16.0,
                "h5" => 13.28,
                "h6" => 10.72,
                _ => node.visual.text.size,
            };
            node.visual.text.size = size;
            if tag.starts_with('h') {
                node.visual.text.weight = 700.0;
            }
            node.style.margin.top =
                LengthPercentageAuto::length(size * if tag.starts_with('h') { 0.67 } else { 1.0 });
            node.style.margin.bottom = node.style.margin.top;
        }
        if matches!(tag, "b" | "strong" | "th") {
            node.visual.text.weight = 700.0;
        }
        if matches!(tag, "i" | "em") {
            node.visual.text.italic = true;
        }
        if matches!(tag, "code" | "pre") {
            node.visual.text.family = "monospace".into();
        }
        if tag == "pre" {
            node.visual.text.whitespace = "pre".into();
        }
        if matches!(tag, "u" | "ins") {
            node.visual.text.underline = true;
        }
        if matches!(tag, "s" | "del") {
            node.visual.text.strike = true;
        }
        if tag == "small" {
            node.visual.text.size *= 0.8333;
        }
        if tag == "button" {
            node.inline = false;
            node.style.display = Display::Flex;
            node.style.align_items = Some("center".parse().unwrap());
            node.style.justify_content = Some("center".parse().unwrap());
        }
        if matches!(tag, "input" | "textarea") {
            node.inline = false;
            node.style.size.width = Dimension::length(185.0);
            node.style.item_is_replaced = true;
            node.visual.text.whitespace = if tag == "input" { "pre" } else { "pre-wrap" }.into();
        }
        let declarations = if r.declarations_len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.declarations, r.declarations_len)
        };
        let mut props = Vec::with_capacity(declarations.len());
        for d in declarations {
            props.push((string(d.name, d.name_len)?, string(d.value, d.value_len)?));
        }
        // Resolve font and currentColor before lengths and borders regardless
        // of author declaration order.
        for (name, v) in &props {
            if *name == "font-size" {
                if let Some(n) = v
                    .strip_suffix('%')
                    .and_then(number)
                    .map(|n| n * node.visual.text.size / 100.0)
                    .or_else(|| {
                        px(
                            v,
                            parent.map(|p| p.visual.text.size).unwrap_or(16.0),
                            root_font,
                            viewport,
                        )
                    })
                {
                    node.visual.text.size = n.clamp(0.0, 4096.0);
                }
            }
            if *name == "color" {
                if let Some(c) = color(v, node.visual.text.color) {
                    node.visual.text.color = c;
                }
            }
        }
        if tag == "html" {
            root_font = node.visual.text.size;
        }
        let font = node.visual.text.size;
        node.visual.border_colors = [node.visual.text.color; 4];
        let mut border_styles = ["none"; 4];
        let mut border_width = [0.0; 4];
        let mut inline_container = false;
        let mut floated = false;
        for (name, v) in props {
            if matches!(v, "inherit" | "unset")
                && matches!(
                    name,
                    "color"
                        | "font-size"
                        | "font-weight"
                        | "font-family"
                        | "font-style"
                        | "line-height"
                        | "text-align"
                        | "white-space"
                )
            {
                continue;
            }
            let l = length(v, font, root_font, viewport).unwrap_or_default();
            macro_rules! set {
                ($field:expr) => {
                    if let Ok(value) = l.parse() {
                        $field = value;
                    }
                };
            }
            match name {
                "display" => {
                    inline_container = matches!(v, "inline-block" | "inline-flex" | "inline-grid");
                    node.inline = matches!(v, "inline" | "contents");
                    node.style.display = match v {
                        "flex" | "inline-flex" => Display::Flex,
                        "grid" | "inline-grid" => Display::Grid,
                        "none" => Display::None,
                        _ => Display::Block,
                    };
                }
                "position" => {
                    node.fixed = v == "fixed";
                    if matches!(v, "absolute" | "fixed") {
                        node.inline = false;
                    }
                    node.style.position = if matches!(v, "absolute" | "fixed") {
                        Position::Absolute
                    } else {
                        Position::Relative
                    };
                }
                "float" => floated = matches!(v, "left" | "right" | "inline-start" | "inline-end"),
                "top" => set!(node.style.inset.top),
                "right" => set!(node.style.inset.right),
                "bottom" => set!(node.style.inset.bottom),
                "left" => set!(node.style.inset.left),
                "width" => set!(node.style.size.width),
                "height" => set!(node.style.size.height),
                "min-width" => set!(node.style.min_size.width),
                "min-height" => set!(node.style.min_size.height),
                "max-width" => set!(node.style.max_size.width),
                "max-height" => set!(node.style.max_size.height),
                "box-sizing" => {
                    if let Ok(b) = v.parse() {
                        node.style.box_sizing = b;
                    }
                }
                "margin-top" => set!(node.style.margin.top),
                "margin-right" => set!(node.style.margin.right),
                "margin-bottom" => set!(node.style.margin.bottom),
                "margin-left" => set!(node.style.margin.left),
                "padding-top" => set!(node.style.padding.top),
                "padding-right" => set!(node.style.padding.right),
                "padding-bottom" => set!(node.style.padding.bottom),
                "padding-left" => set!(node.style.padding.left),
                "row-gap" => set!(node.style.gap.height),
                "column-gap" => set!(node.style.gap.width),
                "flex-direction" => {
                    if let Ok(a) = v.parse() {
                        node.style.flex_direction = a;
                    }
                }
                "flex-wrap" => {
                    if let Ok(a) = v.parse() {
                        node.style.flex_wrap = a;
                    }
                }
                "flex-grow" => {
                    if let Some(n) = number(v).filter(|n| *n >= 0.0) {
                        node.style.flex_grow = n;
                    }
                }
                "flex-shrink" => {
                    if let Some(n) = number(v).filter(|n| *n >= 0.0) {
                        node.style.flex_shrink = n;
                    }
                }
                "flex-basis" => set!(node.style.flex_basis),
                "justify-content" => {
                    if let Ok(a) = v.parse() {
                        node.style.justify_content = Some(a);
                    }
                }
                "align-items" => {
                    if let Ok(a) = v.parse() {
                        node.style.align_items = Some(a);
                    }
                }
                "align-content" => {
                    if let Ok(a) = v.parse() {
                        node.style.align_content = Some(a);
                    }
                }
                "align-self" => {
                    if let Ok(a) = v.parse() {
                        node.style.align_self = Some(a);
                    }
                }
                "justify-items" => {
                    if let Ok(a) = v.parse() {
                        node.style.justify_items = Some(a);
                    }
                }
                "justify-self" => {
                    if let Ok(a) = v.parse() {
                        node.style.justify_self = Some(a);
                    }
                }
                "grid-template-columns" => {
                    if let Ok(a) =
                        v.parse::<GridTemplateTracks<String, GridTemplateComponent<String>>>()
                    {
                        node.style.grid_template_columns = a.tracks;
                        node.style.grid_template_column_names = a.line_names;
                    }
                }
                "grid-template-rows" => {
                    if let Ok(a) =
                        v.parse::<GridTemplateTracks<String, GridTemplateComponent<String>>>()
                    {
                        node.style.grid_template_rows = a.tracks;
                        node.style.grid_template_row_names = a.line_names;
                    }
                }
                "grid-auto-columns" => {
                    if let Ok(a) = v.parse::<GridAutoTracks>() {
                        node.style.grid_auto_columns = a.0;
                    }
                }
                "grid-auto-rows" => {
                    if let Ok(a) = v.parse::<GridAutoTracks>() {
                        node.style.grid_auto_rows = a.0;
                    }
                }
                "grid-auto-flow" => {
                    if let Ok(a) = v.parse() {
                        node.style.grid_auto_flow = a;
                    }
                }
                "grid-column" | "grid-row" => {
                    let mut it = v.split('/');
                    if let Ok(start) = it.next().unwrap_or("auto").trim().parse() {
                        let end = it
                            .next()
                            .unwrap_or("auto")
                            .trim()
                            .parse()
                            .unwrap_or_default();
                        let line = taffy::geometry::Line { start, end };
                        if name == "grid-column" {
                            node.style.grid_column = line;
                        } else {
                            node.style.grid_row = line;
                        }
                    }
                }
                "aspect-ratio" => {
                    let mut it = v.split('/');
                    if let Some(a) = it.next().and_then(|s| number(s.trim())) {
                        let b = it.next().and_then(|s| number(s.trim())).unwrap_or(1.0);
                        if a > 0.0 && b > 0.0 {
                            node.style.aspect_ratio = Some(a / b);
                        }
                    }
                }
                // Taffy has no Auto variant. Scroll has the same flex/grid
                // automatic minimum size and clipping, with no reserved
                // scrollbar width in this renderer.
                "overflow-x" => {
                    if v == "auto" {
                        node.style.overflow.x = Overflow::Scroll;
                    } else if let Ok(a) = v.parse() {
                        node.style.overflow.x = a;
                    }
                }
                "overflow-y" => {
                    if v == "auto" {
                        node.style.overflow.y = Overflow::Scroll;
                    } else if let Ok(a) = v.parse() {
                        node.style.overflow.y = a;
                    }
                }
                "background-color" => {
                    if let Some(c) = color(v, node.visual.text.color) {
                        node.visual.background = c;
                    }
                }
                "font-weight" => {
                    node.visual.text.weight = match v {
                        "bold" | "bolder" => 700.0,
                        "normal" => 400.0,
                        _ => number(v)
                            .unwrap_or(node.visual.text.weight)
                            .clamp(1.0, 1000.0),
                    };
                }
                "font-style" => node.visual.text.italic = matches!(v, "italic" | "oblique"),
                // Named fonts may be absent from the bundled font set.
                "font-family" => node.visual.text.family = format!("{v}, sans-serif"),
                "line-height" => {
                    if let Some(n) = number(v).filter(|n| *n >= 0.0) {
                        node.visual.text.line_height = LineHeight::FontSizeRelative(n);
                    } else if let Some(n) = px(v, font, root_font, viewport).filter(|n| *n >= 0.0) {
                        node.visual.text.line_height = LineHeight::Absolute(n);
                    }
                }
                "letter-spacing" => {
                    if let Some(n) = px(v, font, root_font, viewport) {
                        node.visual.text.spacing = n;
                    }
                }
                "text-align" => {
                    node.visual.text.align = match v {
                        "center" => Alignment::Center,
                        "right" | "end" => Alignment::End,
                        "justify" => Alignment::Justify,
                        _ => Alignment::Start,
                    }
                }
                "text-decoration-line" => {
                    node.visual.text.underline = v.contains("underline");
                    node.visual.text.strike = v.contains("line-through");
                }
                "white-space" => node.visual.text.whitespace = v.into(),
                "text-transform" => node.visual.text.transform = v.into(),
                "opacity" => {
                    if let Some(n) = number(v) {
                        node.visual.opacity *= n.clamp(0.0, 1.0);
                    }
                }
                "visibility" => node.visual.visible = !matches!(v, "hidden" | "collapse"),
                "z-index" => node.visual.z = v.parse().unwrap_or(0),
                _ => {
                    if let Some(border) = name.strip_prefix("border-") {
                        for (j, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
                            if let Some(suffix) = border.strip_prefix(side) {
                                match suffix {
                                    "-width" => {
                                        border_width[j] = match v {
                                            "thin" => 1.0,
                                            "medium" => 3.0,
                                            "thick" => 5.0,
                                            _ => px(v, font, root_font, viewport)
                                                .unwrap_or(0.0)
                                                .max(0.0),
                                        }
                                    }
                                    "-style" => border_styles[j] = v,
                                    "-color" => {
                                        if let Some(c) = color(v, node.visual.text.color) {
                                            node.visual.border_colors[j] = c;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        for (j, corner) in [
                            "top-left-radius",
                            "top-right-radius",
                            "bottom-right-radius",
                            "bottom-left-radius",
                        ]
                        .iter()
                        .enumerate()
                        {
                            if border == *corner {
                                node.visual.radius[j] =
                                    if let Some(n) = v.strip_suffix('%').and_then(number) {
                                        -n.max(0.0) / 100.0
                                    } else {
                                        px(v, font, root_font, viewport).unwrap_or(0.0).max(0.0)
                                    };
                            }
                        }
                    }
                }
            }
        }
        // Auto widths of inline containers and floats shrink to their content.
        if (inline_container || floated) && node.style.size.width.is_auto() {
            node.style.size.width = Dimension::fit_content();
        }
        if floated {
            // shortcut: floats are blockified and sized; add float placement when needed.
            node.inline = false;
        }
        for j in 0..4 {
            if matches!(border_styles[j], "none" | "hidden") {
                border_width[j] = 0.0;
            }
        }
        node.style.border = taffy::geometry::Rect {
            top: LengthPercentage::length(border_width[0]),
            right: LengthPercentage::length(border_width[1]),
            bottom: LengthPercentage::length(border_width[2]),
            left: LengthPercentage::length(border_width[3]),
        };
        if r.kind == 2 {
            node.inline = false;
            node.style.item_is_replaced = true;
            if node.style.size.width.is_auto() {
                node.style.size.width = Dimension::length(24.0);
            }
            if node.style.size.height.is_auto() {
                node.style.size.height = Dimension::length(24.0);
            }
        }
        nodes.push(node);
        if i > 0 {
            nodes[r.parent as usize].children.push(i);
        }
    }
    Some(nodes)
}

struct TextBox {
    layout: parley::Layout<Rgb>,
    nowrap: bool,
    intrinsic_height: f32,
    align: Alignment,
}
struct Item {
    id: NodeId,
    source: usize,
    text: Option<usize>,
    text_sources: Vec<usize>,
    anonymous: bool,
    children: Vec<usize>,
}
struct Scene<'a> {
    nodes: Vec<Node<'a>>,
    tree: TaffyTree<usize>,
    texts: Vec<TextBox>,
    items: Vec<Item>,
    fixed: Vec<usize>,
}
impl<'a> Scene<'a> {
    fn new(nodes: Vec<Node<'a>>) -> Self {
        Self {
            nodes,
            tree: {
                let mut tree = TaffyTree::new();
                tree.disable_rounding();
                tree
            },
            texts: Vec::new(),
            items: Vec::new(),
            fixed: Vec::new(),
        }
    }
    fn text_box(
        &mut self,
        renderer: &mut Renderer,
        source: usize,
        indices: &[usize],
        scale: f32,
    ) -> usize {
        let base = &self.nodes[source].visual.text;
        let root = TextStyle {
            font_family: FontFamily::Source(Cow::Borrowed(&base.family)),
            font_size: base.size,
            font_weight: FontWeight::new(base.weight),
            brush: Rgb(base.color[0], base.color[1], base.color[2], base.color[3]),
            line_height: base.line_height,
            overflow_wrap: OverflowWrap::Normal,
            ..Default::default()
        };
        let mut builder = renderer
            .lcx
            .tree_builder(&mut renderer.fcx, scale, true, &root);
        // Collapse normal whitespace while walking, so explicit <br> and
        // preformatted newlines survive Parley's whitespace processing.
        builder.set_white_space_mode(WhiteSpaceCollapse::Preserve);
        let mut pending_space = false;
        let mut line_start = true;
        let mut stack: Vec<usize> = indices.iter().rev().copied().collect();
        if indices.is_empty() {
            stack.push(source);
        }
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            let t = &n.visual.text;
            if n.tag == "br" {
                builder.push_text("\n");
                pending_space = false;
                line_start = true;
                continue;
            }
            if !n.text.is_empty() && n.kind != 2 {
                let props = [
                    StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(&t.family))),
                    StyleProperty::FontSize(t.size),
                    StyleProperty::FontWeight(FontWeight::new(t.weight)),
                    StyleProperty::FontStyle(if t.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    }),
                    StyleProperty::Brush(Rgb(
                        t.color[0],
                        t.color[1],
                        t.color[2],
                        if n.visual.visible {
                            (t.color[3] as f32
                                * (n.visual.opacity
                                    / self.nodes[source].visual.opacity.max(0.00001)))
                            .clamp(0.0, 255.0)
                            .round() as u8
                        } else {
                            0
                        },
                    )),
                    StyleProperty::LineHeight(t.line_height),
                    StyleProperty::LetterSpacing(t.spacing),
                    StyleProperty::Underline(t.underline),
                    StyleProperty::Strikethrough(t.strike),
                ];
                builder.push_style_modification_span(&props);
                let mut content = String::new();
                if matches!(t.whitespace.as_str(), "pre" | "pre-wrap" | "break-spaces") {
                    content.push_str(n.text);
                    pending_space = false;
                    line_start = n.text.ends_with('\n');
                } else {
                    for c in n.text.chars() {
                        if c == '\n' && t.whitespace == "pre-line" {
                            content.push('\n');
                            pending_space = false;
                            line_start = true;
                        } else if matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000c}') {
                            pending_space = true;
                        } else {
                            if pending_space && !line_start {
                                content.push(' ');
                            }
                            pending_space = false;
                            content.push(c);
                            line_start = false;
                        }
                    }
                }
                match t.transform.as_str() {
                    "uppercase" => builder.push_text(&content.to_uppercase()),
                    "lowercase" => builder.push_text(&content.to_lowercase()),
                    _ => builder.push_text(&content),
                }
                builder.pop_style_span();
            }
            if i != source || !indices.is_empty() {
                stack.extend(n.children.iter().rev());
            }
        }
        let (layout, _) = builder.build();
        let index = self.texts.len();
        let control_rows = match self.nodes[source].tag {
            "input" => 1.0,
            "textarea" => 2.0,
            _ => 0.0,
        };
        let line_height = match base.line_height {
            LineHeight::Absolute(value) => value,
            LineHeight::FontSizeRelative(value) | LineHeight::MetricsRelative(value) => {
                value * base.size
            }
        };
        self.texts.push(TextBox {
            layout,
            nowrap: self.nodes[source].tag == "input"
                || matches!(base.whitespace.as_str(), "nowrap" | "pre"),
            intrinsic_height: control_rows * line_height,
            align: base.align,
        });
        index
    }
    fn anonymous(
        &mut self,
        renderer: &mut Renderer,
        source: usize,
        indices: &[usize],
        scale: f32,
    ) -> Result<usize, taffy::TaffyError> {
        let text = self.text_box(renderer, source, indices, scale);
        let id = self.tree.new_leaf_with_context(
            Style {
                display: Display::Block,
                ..Default::default()
            },
            text,
        )?;
        let index = self.items.len();
        self.items.push(Item {
            id,
            source,
            text: Some(text),
            text_sources: indices.to_vec(),
            anonymous: true,
            children: Vec::new(),
        });
        Ok(index)
    }
    fn build(
        &mut self,
        renderer: &mut Renderer,
        i: usize,
        scale: f32,
        depth: usize,
    ) -> Result<usize, taffy::TaffyError> {
        // DOM snapshot already enforces depth <=256.
        assert!(depth <= 256);
        let n = &self.nodes[i];
        let mut style = n.style.clone();
        let kind = n.kind;
        let children = n.children.clone();
        let inline_context = style.display == Display::Block;
        let only_inline =
            kind != 2 && children.iter().all(|c| self.nodes[*c].inline) && !children.is_empty();
        let mut item_children = Vec::new();
        let mut text = None;
        let mut text_sources = Vec::new();
        let id = if kind == 2 {
            self.tree.new_leaf(style)?
        } else if kind == 1
            || only_inline && inline_context
            || !n.text.is_empty()
            || matches!(n.tag, "input" | "textarea")
        {
            text_sources = children.clone();
            let t = self.text_box(renderer, i, &children, scale);
            text = Some(t);
            self.tree.new_leaf_with_context(style, t)?
        } else {
            let mut run = Vec::new();
            for c in children {
                if inline_context && self.nodes[c].inline {
                    run.push(c);
                    continue;
                }
                if !run.is_empty() {
                    item_children.push(self.anonymous(renderer, i, &run, scale)?);
                    run.clear();
                }
                let child = self.build(renderer, c, scale, depth + 1)?;
                if self.nodes[c].fixed {
                    self.fixed.push(child);
                } else {
                    item_children.push(child);
                }
            }
            if !run.is_empty() {
                item_children.push(self.anonymous(renderer, i, &run, scale)?);
            }
            // A synthetic root stretches to the viewport but keeps content
            // height automatic, so full-page captures include overflowing flow.
            if i == 0 {
                style.size.width = Dimension::percent(1.0);
            }
            let ids: Vec<_> = item_children.iter().map(|c| self.items[*c].id).collect();
            self.tree.new_with_children(style, &ids)?
        };
        let index = self.items.len();
        self.items.push(Item {
            id,
            source: i,
            text,
            text_sources,
            anonymous: false,
            children: item_children,
        });
        Ok(index)
    }
    fn compute(
        &mut self,
        renderer: &mut Renderer,
        viewport: Size<f32>,
        scale: f32,
    ) -> Result<(usize, u32), taffy::TaffyError> {
        let root = self.build(renderer, 0, scale, 0)?;
        if !self.fixed.is_empty() {
            // Fixed descendants use the viewport as their containing block,
            // even when the document is taller than the viewport.
            let ids: Vec<_> = self.fixed.iter().map(|c| self.items[*c].id).collect();
            let id = self.tree.new_with_children(
                Style {
                    display: Display::Block,
                    position: Position::Absolute,
                    size: Size {
                        width: Dimension::length(viewport.width),
                        height: Dimension::length(viewport.height),
                    },
                    inset: taffy::geometry::Rect {
                        left: LengthPercentageAuto::length(0.0),
                        top: LengthPercentageAuto::length(0.0),
                        right: LengthPercentageAuto::AUTO,
                        bottom: LengthPercentageAuto::AUTO,
                    },
                    ..Default::default()
                },
                &ids,
            )?;
            let index = self.items.len();
            self.items.push(Item {
                id,
                source: 0,
                text: None,
                text_sources: Vec::new(),
                anonymous: true,
                children: self.fixed.clone(),
            });
            self.tree.add_child(self.items[root].id, id)?;
            self.items[root].children.push(index);
        }
        let texts = &mut self.texts;
        self.tree.compute_layout_with_measure(
            self.items[root].id,
            Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::Definite(viewport.height),
            },
            |inputs, _, ctx, style| {
                taffy::compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known, available| {
                        let Some(index) = ctx.as_deref() else {
                            return Size::ZERO;
                        };
                        let text = &mut texts[*index];
                        let width = if text.nowrap {
                            None
                        } else {
                            known.width.or(match available.width {
                                AvailableSpace::Definite(w) => Some(w),
                                AvailableSpace::MinContent => Some(0.0),
                                _ => None,
                            })
                        };
                        text.layout
                            .break_all_lines(width.map(|w| w.max(0.0) * scale));
                        Size {
                            width: known.width.unwrap_or(text.layout.width() / scale),
                            // Empty text controls retain their UA line/row box.
                            height: known.height.unwrap_or(
                                (text.layout.height() / scale).max(text.intrinsic_height),
                            ),
                        }
                    },
                )
            },
        )?;
        let mut max_bottom = self.tree.layout(self.items[root].id)?.size.height;
        let mut stack = vec![(root, 0.0, 0.0)];
        while let Some((i, px, py)) = stack.pop() {
            let l = self.tree.layout(self.items[i].id)?;
            let x = px + l.location.x;
            let y = py + l.location.y;
            max_bottom = max_bottom.max(y + l.size.height);
            for c in &self.items[i].children {
                stack.push((*c, x, y));
            }
        }
        Ok((root, max_bottom.ceil().max(1.0) as u32))
    }
    fn paint(&mut self, renderer: &mut Renderer, root: usize, pixmap: &mut Pixmap, scale: f32) {
        self.paint_scrolled(renderer, root, pixmap, scale, 0.0, 0.0);
    }
    fn paint_scrolled(
        &mut self,
        renderer: &mut Renderer,
        root: usize,
        pixmap: &mut Pixmap,
        scale: f32,
        scroll_x: f32,
        scroll_y: f32,
    ) {
        let bounds =
            Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap();
        let mut stack = vec![(root, -scroll_x * scale, -scroll_y * scale, bounds)];
        while let Some((i, px, py, clip)) = stack.pop() {
            let item = &self.items[i];
            let l = self.tree.layout(item.id).unwrap();
            let node = &self.nodes[item.source];
            if node.style.display == Display::None {
                continue;
            }
            let (px, py, clip) = if node.fixed && !item.anonymous {
                (0.0, 0.0, bounds)
            } else {
                (px, py, clip)
            };
            let x = px
                + (l.location.x
                    + if item.anonymous {
                        0.0
                    } else {
                        node.translate_x
                    })
                    * scale;
            let y = py + l.location.y * scale;
            let w = l.size.width * scale;
            let h = l.size.height * scale;
            let mut mask = None;
            if clip != bounds {
                mask = Mask::new(pixmap.width(), pixmap.height());
                if let Some(m) = &mut mask {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(clip);
                    m.fill_path(
                        &pb.finish().unwrap(),
                        FillRule::Winding,
                        false,
                        Transform::identity(),
                    );
                }
            }
            if node.visual.visible && node.visual.opacity > 0.0 {
                // Anonymous inline boxes inherit typography but do not paint
                // their parent's background or border a second time.
                if !item.anonymous
                    && Rect::from_xywh(x, y, w, h)
                        .and_then(|r| r.intersect(&clip))
                        .is_some()
                {
                    paint_box(
                        pixmap,
                        x,
                        y,
                        w,
                        h,
                        l.border,
                        scale,
                        &node.visual,
                        mask.as_ref(),
                    );
                }
                if let Some(t) = item.text {
                    let text = &mut self.texts[t];
                    let cw = (w
                        - (l.padding.left + l.padding.right + l.border.left + l.border.right)
                            * scale)
                        .max(0.0);
                    text.layout
                        .break_all_lines(if text.nowrap { None } else { Some(cw + 0.01) });
                    text.layout.align(text.align, AlignmentOptions::default());
                    let ox = x + (l.padding.left + l.border.left) * scale;
                    let oy = y + (l.padding.top + l.border.top) * scale;
                    for line in text.layout.lines() {
                        for run in line.items() {
                            if let PositionedLayoutItem::GlyphRun(gr) = run {
                                renderer.draw_glyph_run(
                                    pixmap,
                                    &gr,
                                    ox,
                                    oy,
                                    mask.as_ref(),
                                    node.visual.opacity,
                                );
                            }
                        }
                    }
                }
                if node.kind == 2
                    && w > 0.0
                    && h > 0.0
                    && (w as f64 * h as f64) <= MAX_RASTER_PIXELS as f64
                    && Rect::from_xywh(x, y, w, h)
                        .and_then(|r| r.intersect(&clip))
                        .is_some()
                {
                    let c = node.visual.text.color;
                    let xml = node.text.replace(
                        "currentColor",
                        &format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]),
                    );
                    let options = resvg::usvg::Options {
                        image_href_resolver: resvg::usvg::ImageHrefResolver {
                            resolve_data: Box::new(|_, _, _| None),
                            resolve_string: Box::new(|_, _| None),
                        },
                        ..Default::default()
                    };
                    if let Ok(svg) = resvg::usvg::Tree::from_str(&xml, &options) {
                        let mut layer =
                            Pixmap::new(w.ceil().min(16384.0) as u32, h.ceil().min(16384.0) as u32);
                        if let Some(layer) = &mut layer {
                            let size = svg.size();
                            resvg::render(
                                &svg,
                                Transform::from_scale(w / size.width(), h / size.height()),
                                &mut layer.as_mut(),
                            );
                            pixmap.draw_pixmap(
                                x.floor() as i32,
                                y.floor() as i32,
                                layer.as_ref(),
                                &PixmapPaint {
                                    opacity: node.visual.opacity,
                                    ..Default::default()
                                },
                                Transform::identity(),
                                mask.as_ref(),
                            );
                        }
                    }
                }
            }
            let child_clip = if node.style.overflow.x != Overflow::Visible
                || node.style.overflow.y != Overflow::Visible
            {
                let cx = if node.style.overflow.x != Overflow::Visible {
                    (x + l.border.left * scale).max(clip.left())
                } else {
                    clip.left()
                };
                let cy = if node.style.overflow.y != Overflow::Visible {
                    (y + l.border.top * scale).max(clip.top())
                } else {
                    clip.top()
                };
                let cr = if node.style.overflow.x != Overflow::Visible {
                    (x + w - l.border.right * scale).min(clip.right())
                } else {
                    clip.right()
                };
                let cb = if node.style.overflow.y != Overflow::Visible {
                    (y + h - l.border.bottom * scale).min(clip.bottom())
                } else {
                    clip.bottom()
                };
                Rect::from_ltrb(cx, cy, cr, cb)
            } else {
                Some(clip)
            };
            if let Some(child_clip) = child_clip {
                let mut children = item.children.clone();
                children.sort_by_key(|c| self.nodes[self.items[*c].source].visual.z);
                for child in children.into_iter().rev() {
                    stack.push((
                        child,
                        x - node.scroll_x * scale,
                        y - node.scroll_y * scale,
                        child_clip,
                    ));
                }
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SceneRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    client_width: f32,
    client_height: f32,
    scroll_width: f32,
    scroll_height: f32,
    client_left: f32,
    client_top: f32,
    css_width: f32,
    css_height: f32,
    flags: u32,
    order: u32,
}

impl Scene<'_> {
    fn rects(&self, root: usize, out: &mut [SceneRect]) {
        let mut stack = vec![(root, 0.0, 0.0, false)];
        let mut order = 0;
        while let Some((i, px, py, fixed)) = stack.pop() {
            let item = &self.items[i];
            let node = &self.nodes[item.source];
            if node.style.display == Display::None {
                continue;
            }
            let l = self.tree.layout(item.id).unwrap();
            let (px, py) = if node.fixed && !item.anonymous {
                (0.0, 0.0)
            } else {
                (px, py)
            };
            let fixed = fixed || node.fixed;
            let x = px + l.location.x;
            let y = py + l.location.y;
            if !item.anonymous {
                out[item.source] = SceneRect {
                    x,
                    y,
                    width: l.size.width,
                    height: l.size.height,
                    client_width: (l.size.width - l.border.left - l.border.right).max(0.0),
                    client_height: (l.size.height - l.border.top - l.border.bottom).max(0.0),
                    scroll_width: l.scrollable_overflow_rect.right.max(l.size.width),
                    scroll_height: l.scrollable_overflow_rect.bottom.max(l.size.height),
                    client_left: l.border.left,
                    client_top: l.border.top,
                    css_width: if node.style.box_sizing == BoxSizing::BorderBox {
                        l.size.width
                    } else {
                        (l.size.width
                            - l.border.left
                            - l.border.right
                            - l.padding.left
                            - l.padding.right)
                            .max(0.0)
                    },
                    css_height: if node.style.box_sizing == BoxSizing::BorderBox {
                        l.size.height
                    } else {
                        (l.size.height
                            - l.border.top
                            - l.border.bottom
                            - l.padding.top
                            - l.padding.bottom)
                            .max(0.0)
                    },
                    flags: 1
                        | if fixed { 2 } else { 0 }
                        | if node.fixed { 16 } else { 0 }
                        | if node.style.overflow.x != Overflow::Visible {
                            4
                        } else {
                            0
                        }
                        | if node.style.overflow.y != Overflow::Visible {
                            8
                        } else {
                            0
                        },
                    order,
                };
                order += 1;
            }
            // Inline descendants share the shaped text box until range geometry
            // is exported by Parley; they must never regain synthetic positions.
            if item.text.is_some() {
                let rect = SceneRect {
                    x,
                    y,
                    width: l.size.width,
                    height: l.size.height,
                    flags: 1 | if fixed { 2 } else { 0 },
                    order,
                    ..Default::default()
                };
                let mut inline = item.text_sources.clone();
                while let Some(source) = inline.pop() {
                    out[source] = rect;
                    inline.extend_from_slice(&self.nodes[source].children);
                }
                order += 1;
            }
            let mut children = item.children.clone();
            children.sort_by_key(|c| self.nodes[self.items[*c].source].visual.z);
            for child in children.into_iter().rev() {
                stack.push((child, x, y, fixed));
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn lp_scene_layout(
    renderer: *mut Renderer,
    raw: *const BoxNode,
    len: usize,
    width: u32,
    height: u32,
    out: *mut SceneRect,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if renderer.is_null() || out.is_null() || width == 0 {
            return RC_INVALID;
        }
        let viewport = Size {
            width: width as f32,
            height: height.max(1) as f32,
        };
        let Some(nodes) = nodes_from_ffi(raw, len, viewport) else {
            return RC_INVALID;
        };
        let mut scene = Scene::new(nodes);
        let Ok((root, _)) = scene.compute(&mut *renderer, viewport, 1.0) else {
            return RC_INVALID;
        };
        let out = std::slice::from_raw_parts_mut(out, len);
        out.fill(SceneRect::default());
        scene.rects(root, out);
        RC_OK
    }))
    .unwrap_or(RC_PANIC)
}

fn rounded(x: f32, y: f32, w: f32, h: f32, radii: [f32; 4]) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radii.map(|r| r.min(w / 2.0).min(h / 2.0));
    let k = 0.5522848;
    let mut p = PathBuilder::new();
    p.move_to(x + r[0], y);
    p.line_to(x + w - r[1], y);
    p.cubic_to(
        x + w - r[1] + r[1] * k,
        y,
        x + w,
        y + r[1] - r[1] * k,
        x + w,
        y + r[1],
    );
    p.line_to(x + w, y + h - r[2]);
    p.cubic_to(
        x + w,
        y + h - r[2] + r[2] * k,
        x + w - r[2] + r[2] * k,
        y + h,
        x + w - r[2],
        y + h,
    );
    p.line_to(x + r[3], y + h);
    p.cubic_to(
        x + r[3] - r[3] * k,
        y + h,
        x,
        y + h - r[3] + r[3] * k,
        x,
        y + h - r[3],
    );
    p.line_to(x, y + r[0]);
    p.cubic_to(x, y + r[0] - r[0] * k, x + r[0] - r[0] * k, y, x + r[0], y);
    p.close();
    p.finish()
}
fn paint_box(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    b: taffy::geometry::Rect<f32>,
    scale: f32,
    v: &Visual,
    mask: Option<&Mask>,
) {
    let Some(path) = rounded(
        x,
        y,
        w,
        h,
        v.radius
            .map(|r| if r < 0.0 { -r * w.min(h) } else { r * scale }),
    ) else {
        return;
    };
    let mut paint = Paint::default();
    paint.anti_alias = true;
    let mut fill = |path: &tiny_skia::Path, c: [u8; 4]| {
        paint.set_color_rgba8(c[0], c[1], c[2], (c[3] as f32 * v.opacity).round() as u8);
        pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), mask);
    };
    // Equal borders are a rounded ring. Different side colors use rectangular
    // sides; this is sufficient for the library's ordinary card/form controls.
    if b.top == b.right
        && b.top == b.bottom
        && b.top == b.left
        && v.border_colors.iter().all(|c| *c == v.border_colors[0])
        && b.top > 0.0
    {
        let t = b.top * scale;
        let inner = rounded(
            x + t,
            y + t,
            w - 2.0 * t,
            h - 2.0 * t,
            v.radius
                .map(|r| ((if r < 0.0 { -r * w.min(h) } else { r * scale }) - t).max(0.0)),
        );
        let mut pb = PathBuilder::new();
        pb.push_path(&path);
        if let Some(inner) = &inner {
            pb.push_path(inner);
        }
        let ring = pb.finish().unwrap();
        paint.set_color_rgba8(
            v.border_colors[0][0],
            v.border_colors[0][1],
            v.border_colors[0][2],
            (v.border_colors[0][3] as f32 * v.opacity).round() as u8,
        );
        pixmap.fill_path(
            &ring,
            &paint,
            FillRule::EvenOdd,
            Transform::identity(),
            mask,
        );
        if let Some(inner) = inner {
            paint.set_color_rgba8(
                v.background[0],
                v.background[1],
                v.background[2],
                (v.background[3] as f32 * v.opacity).round() as u8,
            );
            pixmap.fill_path(
                &inner,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                mask,
            );
        }
    } else {
        fill(&path, v.background);
        for (j, r) in [
            (x, y, w, b.top * scale),
            (x + w - b.right * scale, y, b.right * scale, h),
            (x, y + h - b.bottom * scale, w, b.bottom * scale),
            (x, y, b.left * scale, h),
        ]
        .iter()
        .enumerate()
        {
            if let Some(rect) = Rect::from_xywh(r.0, r.1, r.2, r.3) {
                let mut pb = PathBuilder::new();
                pb.push_rect(rect);
                fill(&pb.finish().unwrap(), v.border_colors[j]);
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn lp_render_scene_png(
    renderer: *mut Renderer,
    raw: *const BoxNode,
    len: usize,
    opts: LpRenderOpts,
    viewport_height: u32,
    scroll_x: f32,
    scroll_y: f32,
    content_height: *mut u32,
    ctx: *mut c_void,
    write: LpWriteFn,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if renderer.is_null() || opts.width == 0 || !(opts.scale > 0.0 && opts.scale <= 8.0) {
            return RC_INVALID;
        }
        let viewport = Size {
            width: opts.width as f32,
            height: viewport_height.max(1) as f32,
        };
        let Some(nodes) = nodes_from_ffi(raw, len, viewport) else {
            return RC_INVALID;
        };
        let mut scene = Scene::new(nodes);
        let renderer = &mut *renderer;
        let Ok((root, height)) = scene.compute(renderer, viewport, opts.scale) else {
            return RC_INVALID;
        };
        if !content_height.is_null() {
            *content_height = height;
        }
        if opts.flags & RENDER_MEASURE_ONLY != 0 {
            return RC_OK;
        }
        let out_h = if opts.height == 0 {
            height
        } else {
            opts.height
        };
        let reach = if opts.clip_w > 0.0 {
            (opts.clip_y + opts.clip_h)
                .ceil()
                .max(0.0)
                .min(height as f32) as u32
        } else {
            0
        };
        let pw = ((opts.width as f64 * opts.scale as f64).ceil() as u64).clamp(1, MAX_RASTER_DIM);
        let ph = ((out_h.max(reach) as f64 * opts.scale as f64).ceil() as u64)
            .clamp(1, MAX_RASTER_DIM)
            .min((MAX_RASTER_PIXELS / pw).max(1));
        let Some(mut pixmap) = Pixmap::new(pw as u32, ph as u32) else {
            return RC_NO_RASTER;
        };
        pixmap.fill(Color::WHITE);
        scene.paint_scrolled(renderer, root, &mut pixmap, opts.scale, scroll_x, scroll_y);
        let cropped = if opts.clip_w > 0.0 {
            let x = ((opts.clip_x * opts.scale).floor().max(0.0) as u32).min(pixmap.width() - 1);
            let y = ((opts.clip_y * opts.scale).floor().max(0.0) as u32).min(pixmap.height() - 1);
            let w = ((opts.clip_w * opts.scale).ceil().max(1.0) as u32).min(pixmap.width() - x);
            let h = ((opts.clip_h * opts.scale).ceil().max(1.0) as u32).min(pixmap.height() - y);
            IntRect::from_xywh(x as i32, y as i32, w, h).and_then(|r| pixmap.clone_rect(r))
        } else {
            None
        };
        let view = cropped.as_ref().unwrap_or(&pixmap);
        let mut sink = Sink {
            ctx,
            write,
            failed: false,
        };
        let encoded = (|| -> Result<(), png::EncodingError> {
            let mut enc = png::Encoder::new(&mut sink, view.width(), view.height());
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_deflate_compression(png::DeflateCompression::Level(2));
            enc.set_filter(png::Filter::Adaptive);
            let mut w = enc.write_header()?;
            w.write_image_data(view.data())?;
            w.finish()
        })();
        if sink.failed {
            RC_WRITE_REFUSED
        } else if encoded.is_err() {
            RC_ENCODE_FAILED
        } else {
            RC_OK
        }
    }))
    .unwrap_or(RC_PANIC)
}

// ABI metadata is checked by the Zig test runner before any capture buffers
// cross the FFI boundary.
#[no_mangle]
pub unsafe extern "C" fn lp_scene_abi(out: *mut u32) {
    use std::mem::{align_of, offset_of, size_of};
    let values = [
        size_of::<BoxNode>(),
        align_of::<BoxNode>(),
        offset_of!(BoxNode, parent),
        offset_of!(BoxNode, kind),
        offset_of!(BoxNode, tag),
        offset_of!(BoxNode, tag_len),
        offset_of!(BoxNode, text),
        offset_of!(BoxNode, text_len),
        offset_of!(BoxNode, declarations),
        offset_of!(BoxNode, declarations_len),
        offset_of!(BoxNode, scroll_x),
        offset_of!(BoxNode, scroll_y),
        size_of::<Declaration>(),
        align_of::<Declaration>(),
        offset_of!(Declaration, name),
        offset_of!(Declaration, name_len),
        offset_of!(Declaration, value),
        offset_of!(Declaration, value_len),
        offset_of!(BoxNode, translate_x),
    ]
    .map(|n| n as u32);
    std::ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
}

#[no_mangle]
pub unsafe extern "C" fn lp_scene_rect_abi(out: *mut u32) {
    use std::mem::{align_of, offset_of, size_of};
    let values = [
        size_of::<SceneRect>(),
        align_of::<SceneRect>(),
        offset_of!(SceneRect, x),
        offset_of!(SceneRect, y),
        offset_of!(SceneRect, width),
        offset_of!(SceneRect, height),
        offset_of!(SceneRect, client_width),
        offset_of!(SceneRect, client_height),
        offset_of!(SceneRect, scroll_width),
        offset_of!(SceneRect, scroll_height),
        offset_of!(SceneRect, client_left),
        offset_of!(SceneRect, client_top),
        offset_of!(SceneRect, css_width),
        offset_of!(SceneRect, css_height),
        offset_of!(SceneRect, flags),
        offset_of!(SceneRect, order),
    ]
    .map(|n| n as u32);
    std::ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn studio_alpha_tokens_mix_in_srgb() {
        assert_eq!(
            color("color-mix(in srgb, rgb(0, 0, 0) 25%, transparent)", [0; 4]),
            Some([0, 0, 0, 64])
        );
        assert_eq!(
            color(
                "color-mix(in srgb, currentColor 10%, white)",
                [255, 0, 0, 255]
            ),
            Some([255, 230, 230, 255])
        );
    }

    fn decls(pairs: &[(&'static str, &'static str)]) -> Vec<Declaration> {
        pairs
            .iter()
            .map(|(name, value)| Declaration {
                name: name.as_ptr(),
                name_len: name.len(),
                value: value.as_ptr(),
                value_len: value.len(),
            })
            .collect()
    }
    fn raw(parent: u32, kind: u32, tag: &str, text: &str, d: &[Declaration]) -> BoxNode {
        BoxNode {
            parent,
            kind,
            tag: tag.as_ptr(),
            tag_len: tag.len(),
            text: text.as_ptr(),
            text_len: text.len(),
            declarations: d.as_ptr(),
            declarations_len: d.len(),
            scroll_x: 0.0,
            scroll_y: 0.0,
            translate_x: 0.0,
        }
    }
    fn scene<'a>(raw: &[BoxNode]) -> (Scene<'a>, Renderer, usize) {
        let viewport = Size {
            width: 600.0,
            height: 400.0,
        };
        let nodes = unsafe { nodes_from_ffi(raw.as_ptr(), raw.len(), viewport) }.unwrap();
        let mut scene = Scene::new(nodes);
        let mut renderer = Renderer::new(&[]);
        let (root, _) = scene.compute(&mut renderer, viewport, 1.0).unwrap();
        (scene, renderer, root)
    }
    #[test]
    fn studio_flex_grid_and_border_pixels() {
        let flex = decls(&[
            ("display", "flex"),
            ("padding-left", "20px"),
            ("padding-top", "10px"),
            ("column-gap", "12px"),
            ("align-items", "center"),
            ("height", "120px"),
            ("box-sizing", "border-box"),
        ]);
        let a = decls(&[
            ("width", "100px"),
            ("height", "40px"),
            ("background-color", "rgb(255, 0, 0)"),
            ("border-top-width", "2px"),
            ("border-right-width", "2px"),
            ("border-bottom-width", "2px"),
            ("border-left-width", "2px"),
            ("border-top-style", "solid"),
            ("border-right-style", "solid"),
            ("border-bottom-style", "solid"),
            ("border-left-style", "solid"),
            ("border-top-color", "blue"),
            ("border-right-color", "blue"),
            ("border-bottom-color", "blue"),
            ("border-left-color", "blue"),
            ("box-sizing", "border-box"),
        ]);
        let b = decls(&[
            ("width", "80px"),
            ("height", "60px"),
            ("background-color", "#00ff00"),
        ]);
        let grid = decls(&[
            ("display", "grid"),
            ("grid-template-columns", "repeat(2, 1fr)"),
            ("column-gap", "20px"),
            ("row-gap", "10px"),
        ]);
        let cell = decls(&[("height", "30px"), ("background-color", "#ffaa00")]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &flex),
            raw(1, 0, "div", "", &a),
            raw(1, 0, "div", "", &b),
            raw(0, 0, "div", "", &grid),
            raw(4, 0, "div", "", &cell),
            raw(4, 0, "div", "", &cell),
            raw(4, 0, "div", "", &cell),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let get = |source| {
            s.items
                .iter()
                .find(|i| i.source == source)
                .map(|i| *s.tree.layout(i.id).unwrap())
                .unwrap()
        };
        assert_eq!(get(2).location.x, 20.0);
        assert_eq!(get(3).location.x, 132.0);
        assert_eq!(get(2).location.y, 45.0);
        assert_eq!(get(3).location.y, 35.0);
        assert_eq!(get(5).size.width, 290.0);
        assert_eq!(get(6).location.x, 310.0);
        assert_eq!(get(7).location.y, 40.0);
        let mut p = Pixmap::new(600, 200).unwrap();
        p.fill(Color::WHITE);
        s.paint(&mut r, root, &mut p, 1.0);
        assert_eq!(p.pixel(20, 45).unwrap().red(), 0);
        assert_eq!(p.pixel(20, 45).unwrap().blue(), 255);
        assert_eq!(p.pixel(24, 49).unwrap().red(), 255);
        assert_eq!(p.pixel(135, 40).unwrap().green(), 255);
    }
    #[test]
    fn intrinsic_text_does_not_wrap_after_measurement() {
        let flex = decls(&[("display", "flex"), ("justify-content", "space-between")]);
        let heading = decls(&[("font-size", "24px"), ("font-weight", "700")]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &flex),
            raw(1, 0, "span", "", &heading),
            raw(2, 1, "", "Studio Components", &[]),
            raw(1, 0, "span", "", &[]),
            raw(4, 1, "", "Ready", &[]),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let t = s.items.iter().find(|i| i.source == 2).unwrap();
        let h = s.tree.layout(t.id).unwrap().size.height;
        let text_index = t.text.unwrap();
        let mut p = Pixmap::new(600, 100).unwrap();
        s.paint(&mut r, root, &mut p, 1.0);
        let lines: Vec<_> = s.texts[text_index].layout.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(h < 40.0);
    }
    #[test]
    fn pre_line_preserves_breaks_and_collapses_spaces_across_nodes() {
        for (mode, expected_lines) in [("normal", 1), ("pre-line", 3), ("pre", 3)] {
            let style = decls(&[("white-space", mode)]);
            let nodes = vec![
                raw(0, 0, "document", "", &[]),
                raw(0, 0, "div", "", &style),
                raw(1, 1, "", "  first \t", &[]),
                raw(1, 0, "span", "", &[]),
                raw(3, 1, "", " \n  second  \n", &[]),
                raw(1, 1, "", "\tthird   word  ", &[]),
            ];
            let (s, _, _) = scene(&nodes);
            assert_eq!(s.texts[0].layout.lines().count(), expected_lines, "{mode}");
            if mode == "pre-line" {
                let reference_style = decls(&[("white-space", "pre")]);
                let reference = vec![
                    raw(0, 0, "document", "", &[]),
                    raw(0, 0, "div", "", &reference_style),
                    raw(1, 1, "", "first\nsecond\nthird word", &[]),
                ];
                let (reference, _, _) = scene(&reference);
                let widths = |s: &Scene| {
                    s.texts[0]
                        .layout
                        .lines()
                        .map(|l| l.metrics().advance)
                        .collect::<Vec<_>>()
                };
                assert_eq!(widths(&s), widths(&reference));
            }
        }
    }
    #[test]
    fn explicit_line_breaks_and_inline_visibility() {
        let hidden = decls(&[("visibility", "hidden")]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &[]),
            raw(1, 1, "", "first", &[]),
            raw(1, 0, "br", "", &[]),
            raw(1, 0, "span", "", &hidden),
            raw(4, 1, "", "hidden", &[]),
            raw(1, 1, "", " second", &[]),
        ];
        let (s, _, _) = scene(&raw);
        assert_eq!(s.texts[0].layout.lines().count(), 2);
        let brushes: Vec<_> = s.texts[0]
            .layout
            .lines()
            .flat_map(|l| l.items())
            .filter_map(|item| match item {
                PositionedLayoutItem::GlyphRun(gr) => Some(gr.style().brush),
                _ => None,
            })
            .collect();
        assert!(brushes.iter().any(|b| b.3 == 0));
    }
    #[test]
    fn fixed_position_uses_viewport_on_a_long_page() {
        let tall = decls(&[("height", "1200px")]);
        let fixed = decls(&[
            ("position", "fixed"),
            ("right", "10px"),
            ("bottom", "20px"),
            ("width", "100px"),
            ("height", "40px"),
            ("background-color", "red"),
        ]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &tall),
            raw(1, 0, "div", "", &fixed),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let mut p = Pixmap::new(600, 400).unwrap();
        p.fill(Color::WHITE);
        s.paint(&mut r, root, &mut p, 1.0);
        assert_eq!(p.pixel(500, 350).unwrap().green(), 0);
        assert_eq!(p.pixel(500, 390).unwrap().green(), 255);
    }
    #[test]
    fn empty_text_controls_keep_intrinsic_rows_when_filled() {
        let style = decls(&[("font-size", "20px"), ("line-height", "1.5")]);
        let explicit = decls(&[("width", "100px"), ("height", "10px")]);
        let mut initial = None;
        for value in ["", "native input"] {
            let raw = vec![
                raw(0, 0, "document", "", &[]),
                raw(0, 0, "input", value, &style),
                raw(0, 0, "textarea", value, &style),
                raw(0, 0, "input", value, &explicit),
            ];
            let (s, _, root) = scene(&raw);
            let mut rects = vec![SceneRect::default(); raw.len()];
            s.rects(root, &mut rects);
            assert_eq!(rects[1].width, 185.0);
            assert_eq!(rects[1].height, 30.0);
            assert_eq!(rects[1].client_height, 30.0);
            assert_eq!(rects[2].height, 60.0);
            assert_eq!(rects[3].width, 100.0);
            assert_eq!(rects[3].height, 10.0);
            let current = (rects[1].width, rects[1].height, rects[2].height);
            if let Some(initial) = initial {
                assert_eq!(current, initial);
            }
            initial = Some(current);
        }
    }

    #[test]
    fn mixed_inline_runs_preserve_block_button_geometry() {
        let button = decls(&[
            ("display", "block"),
            ("width", "80px"),
            ("height", "30px"),
            ("background-color", "red"),
        ]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &[]),
            raw(1, 0, "span", "", &[]),
            raw(2, 1, "", "intro", &[]),
            raw(1, 0, "button", "", &button),
            raw(1, 0, "span", "", &[]),
            raw(5, 1, "", "tail", &[]),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let mut rects = vec![SceneRect::default(); raw.len()];
        s.rects(root, &mut rects);
        assert_eq!(rects[4].width, 80.0);
        assert_eq!(rects[4].height, 30.0);
        assert!(rects[4].y > rects[2].y);
        assert!(rects[5].y >= rects[4].y + rects[4].height);
        assert!(rects[2].order < rects[4].order);
        assert!(rects[4].order < rects[5].order);
        let mut p = Pixmap::new(600, 400).unwrap();
        p.fill(Color::WHITE);
        s.paint(&mut r, root, &mut p, 1.0);
        let pixel = p
            .pixel((rects[4].x + 40.0) as u32, (rects[4].y + 15.0) as u32)
            .unwrap();
        assert_eq!(pixel.red(), 255);
        assert_eq!(pixel.green(), 0);
    }

    #[test]
    fn fixed_parent_keeps_inline_runs_at_its_origin() {
        let fixed = decls(&[
            ("position", "fixed"),
            ("left", "50px"),
            ("top", "100px"),
            ("width", "200px"),
        ]);
        let button = decls(&[
            ("display", "block"),
            ("width", "80px"),
            ("height", "30px"),
            ("background-color", "red"),
        ]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &fixed),
            raw(1, 0, "span", "", &[]),
            raw(2, 1, "", "intro", &[]),
            raw(1, 0, "button", "", &button),
            raw(1, 0, "span", "", &[]),
            raw(5, 1, "", "tail", &[]),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let mut rects = vec![SceneRect::default(); raw.len()];
        s.rects(root, &mut rects);
        assert_eq!(rects[2].x, 50.0);
        assert_eq!(rects[2].y, 100.0);
        assert_eq!(rects[5].x, 50.0);
        assert!(rects[5].y >= rects[4].y + rects[4].height);
        let mut p = Pixmap::new(600, 400).unwrap();
        p.fill(Color::WHITE);
        s.paint_scrolled(&mut r, root, &mut p, 1.0, 0.0, 60.0);
        let pixel = p.pixel(90, (rects[4].y + 15.0) as u32).unwrap();
        assert_eq!(pixel.red(), 255);
        assert_eq!(pixel.green(), 0);
    }

    #[test]
    fn geometry_and_paint_share_scroll_offsets_and_fixed_boxes() {
        let container = decls(&[
            ("width", "200px"),
            ("height", "80px"),
            ("overflow-y", "scroll"),
        ]);
        let spacer = decls(&[("height", "100px")]);
        let button = decls(&[
            ("width", "80px"),
            ("height", "20px"),
            ("background-color", "red"),
        ]);
        let fixed = decls(&[
            ("position", "fixed"),
            ("left", "300px"),
            ("top", "10px"),
            ("width", "20px"),
            ("height", "20px"),
            ("background-color", "blue"),
        ]);
        let mut raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &container),
            raw(1, 0, "div", "", &spacer),
            raw(1, 0, "button", "", &button),
            raw(0, 0, "div", "", &fixed),
        ];
        raw[1].scroll_y = 50.0;
        let (mut s, mut r, root) = scene(&raw);
        let mut rects = vec![SceneRect::default(); raw.len()];
        s.rects(root, &mut rects);
        assert_eq!(rects[3].y, 100.0);
        assert_eq!(rects[3].width, 80.0);
        assert!(rects[1].scroll_height >= 120.0);
        assert_eq!(rects[4].flags & 18, 18);
        let mut p = Pixmap::new(600, 400).unwrap();
        p.fill(Color::WHITE);
        s.paint_scrolled(&mut r, root, &mut p, 1.0, 0.0, 10.0);
        assert_eq!(p.pixel(10, 45).unwrap().green(), 0);
        assert_eq!(p.pixel(10, 65).unwrap().green(), 255);
        assert_eq!(p.pixel(305, 15).unwrap().blue(), 255);
        assert_eq!(p.pixel(305, 15).unwrap().red(), 0);
    }

    #[test]
    fn unavailable_named_font_keeps_generic_fallback() {
        let style = decls(&[("font-family", "Arial")]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &style),
            raw(1, 1, "", "Visible text", &[]),
        ];
        let (s, _, _) = scene(&raw);
        assert_eq!(s.nodes[1].visual.text.family, "Arial, sans-serif");
        assert!(s.texts[0].layout.width() > 0.0);
    }

    #[test]
    fn viewport_units_clipping_svg_and_invisible_space() {
        let container = decls(&[
            ("position", "relative"),
            ("width", "50vw"),
            ("height", "80px"),
            ("overflow-x", "hidden"),
            ("overflow-y", "hidden"),
        ]);
        let child = decls(&[
            ("position", "absolute"),
            ("left", "250px"),
            ("top", "10px"),
            ("width", "100px"),
            ("height", "30px"),
            ("background-color", "red"),
        ]);
        let hidden = decls(&[("height", "50px"), ("visibility", "hidden")]);
        let svg = decls(&[
            ("width", "24px"),
            ("height", "24px"),
            ("color", "rgb(0 128 255)"),
        ]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &container),
            raw(1, 0, "div", "", &child),
            raw(0, 0, "div", "", &hidden),
            raw(
                0,
                2,
                "svg",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect width="24" height="24" fill="currentColor"/></svg>"#,
                &svg,
            ),
        ];
        let (mut s, mut r, root) = scene(&raw);
        let mut p = Pixmap::new(600, 180).unwrap();
        p.fill(Color::WHITE);
        s.paint(&mut r, root, &mut p, 1.0);
        assert_eq!(p.pixel(270, 20).unwrap().red(), 255);
        assert_eq!(p.pixel(310, 20).unwrap().green(), 255);
        assert_eq!(p.pixel(10, 135).unwrap().blue(), 255);
        assert_eq!(p.pixel(10, 135).unwrap().green(), 128);
    }
}
