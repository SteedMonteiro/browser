//! On-demand CSS boxes for PNG captures. Taffy handles block/flex/grid layout;
//! Parley shapes text once per anonymous inline box, then reuses the layout
//! during intrinsic measurement. No window system, GPU or animation clock.
use super::{
    LayoutHandle, LpBlock, LpLayout, LpLayoutBlock, LpLayoutPaint, LpRenderOpts, LpSpan, LpWriteFn,
    Renderer, Rgb, Sink, LAYOUT_NONE, MAX_RASTER_DIM, MAX_RASTER_PIXELS, RC_ENCODE_FAILED,
    RC_INVALID, RC_NO_RASTER, RC_OK, RC_PANIC, RC_WRITE_REFUSED, RENDER_MEASURE_ONLY,
};
use fontique::{Attributes, QueryFamily, QueryStatus};
use parley::style::FontFamilyName;
use parley::{
    Alignment, AlignmentOptions, FontFamily, FontStyle, FontWeight, LineHeight, OverflowWrap,
    PositionedLayoutItem, StyleProperty, TextStyle, WhiteSpaceCollapse, WordBreak,
};
use skrifa::instance::Size as FontSize;
use skrifa::{FontRef, MetadataProvider};
use std::{borrow::Cow, collections::HashMap, os::raw::c_void};
use taffy::compute::detailed_info::DetailedGridInfo;
use taffy::geometry::Point;
use taffy::prelude::*;
use taffy::style::{BoxSizing, GridAutoTracks, GridTemplateTracks, Overflow};
use taffy::tree::Cache;
use taffy::util::{MaybeResolve, ResolveOrZero};
use tiny_skia::{
    Color, FillRule, GradientStop, IntRect, LinearGradient, Mask, Paint, PathBuilder, Pixmap,
    PixmapPaint, Rect, Shader, SpreadMode, Transform,
};

mod layout;
mod svg;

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
    text_wrap_nowrap: bool,
    transform: String,
    overflow_wrap: OverflowWrap,
    word_break: WordBreak,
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
            line_height: LineHeight::MetricsRelative(1.0),
            spacing: 0.0,
            align: Alignment::Start,
            whitespace: "normal".into(),
            text_wrap_nowrap: false,
            transform: String::new(),
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
        }
    }
}
impl Typography {
    fn font_style(&self) -> FontStyle {
        if self.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }
    }

    fn resolve_normal_line_height(&self, renderer: &mut Renderer) -> LineHeight {
        let families: Vec<_> = FontFamilyName::parse_css_list(&self.family)
            .map_while(Result::ok)
            .collect();
        let mut query = renderer.fcx.collection.query(&mut renderer.fcx.source_cache);
        query.set_families(families.iter().map(|name| match name {
            FontFamilyName::Named(name) => QueryFamily::Named(name),
            FontFamilyName::Generic(generic) => QueryFamily::Generic(*generic),
        }));
        query.set_attributes(Attributes {
            style: self.font_style(),
            weight: FontWeight::new(self.weight),
            ..Default::default()
        });
        let mut height = self.line_height;
        query.matches_with(|matched| {
            let Ok(font) = FontRef::from_index(matched.blob.as_ref(), matched.index) else {
                return QueryStatus::Continue;
            };
            let variations = matched.synthesis.variation_settings().iter().copied();
            let location = font.axes().location(variations);
            let metrics = font.metrics(FontSize::new(self.size), &location);
            // Blink rounds the three vertical font metrics separately in CSS
            // pixels. Shape using that spacing before applying capture scale.
            let spacing = metrics.ascent.round() + (-metrics.descent).round() + metrics.leading.round();
            height = LineHeight::Absolute(spacing.max(0.0));
            QueryStatus::Stop
        });
        height
    }
}

#[derive(Clone)]
struct Visual {
    text: Typography,
    background: [u8; 4],
    gradient: Option<Gradient>,
    clip_text: bool,
    border_colors: [[u8; 4]; 4],
    outline_color: [u8; 4],
    outline_width: f32,
    outline_offset: f32,
    outline_visible: bool,
    radius: [f32; 4],
    opacity: f32,
    visible: bool,
    z: Option<i32>,
}
impl Default for Visual {
    fn default() -> Self {
        Self {
            text: Typography::default(),
            background: [0; 4],
            gradient: None,
            clip_text: false,
            border_colors: [[0; 4]; 4],
            outline_color: [0, 0, 0, 255],
            outline_width: 3.0,
            outline_offset: 0.0,
            outline_visible: false,
            radius: [0.0; 4],
            opacity: 1.0,
            visible: true,
            z: None,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum FloatSide {
    #[default]
    None,
    Left,
    Right,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ClearSide {
    #[default]
    None,
    Left,
    Right,
    Both,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum TableRole {
    #[default]
    None,
    Table,
    RowGroup,
    Row,
    Cell,
}
struct Node<'a> {
    parent: Option<usize>,
    style: Style,
    visual: Visual,
    inline: bool,
    contents: bool,
    atomic_inline: bool,
    float_side: FloatSide,
    clear_side: ClearSide,
    table_role: TableRole,
    control_width: f32,
    text_background: Option<usize>,
    fixed: bool,
    icb_absolute: bool,
    positioned: bool,
    frame_fixed: bool,
    foreign: bool,
    contain_block: bool,
    scroll_x: f32,
    scroll_y: f32,
    translate_x: f32,
    kind: u32,
    tag: &'a str,
    text: &'a str,
    image: &'a [u8],
    svg_sprites: Vec<(&'a str, &'a str)>,
    menu_select: bool,
    select_labels: &'a str,
    select_indicator: bool,
    href: &'a str,
    viewport: Size<f32>,
    root_font: f32,
    frame_root: Option<usize>,
    children: Vec<usize>,
}

#[derive(Clone)]
struct Gradient {
    angle: f32,
    stops: Vec<(f32, [u8; 4])>,
}
fn css_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}')
}

// The SVG parser's CSS subset does not support :root. Seed the detached
// document with a presentation attribute, whose priority stays below its own
// CSS and inline styles, and leave an explicit root color untouched.
fn svg_with_inherited_color(xml: &str, color: [u8; 4]) -> Cow<'_, str> {
    let Ok(document) = resvg::usvg::roxmltree::Document::parse(xml) else { return Cow::Borrowed(xml) };
    let root = document.root_element();
    if root.attribute("color").is_some() { return Cow::Borrowed(xml); }
    let start = root.range().start;
    let Some(end) = xml[start + 1..].find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>') else {
        return Cow::Borrowed(xml);
    };
    let offset = start + 1 + end;
    let mut result = String::with_capacity(xml.len() + 20);
    result.push_str(&xml[..offset]);
    result.push_str(&format!(" color=\"#{:02x}{:02x}{:02x}\"", color[0], color[1], color[2]));
    result.push_str(&xml[offset..]);
    Cow::Owned(result)
}

fn gradient_stop(part: &str) -> Option<(&str, Option<f32>)> {
    let mut depth = 0usize;
    for (i, c) in part.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            _ if css_space(c) && depth == 0 => {
                let position = part[i..].trim_matches(css_space);
                return Some((
                    &part[..i],
                    Some(number(position.strip_suffix('%')?)? / 100.0),
                ));
            }
            _ => {}
        }
    }
    (depth == 0).then_some((part, None))
}

impl Gradient {
    fn parse(value: &str, current: [u8; 4]) -> Option<Self> {
        if value.len() > 65536 {
            return None;
        }
        let prefix = "linear-gradient(";
        if !value.get(..prefix.len())?.eq_ignore_ascii_case(prefix) {
            return None;
        }
        let body = value.get(prefix.len()..)?.strip_suffix(')')?;
        let mut parts = Vec::new();
        let (mut depth, mut start) = (0usize, 0);
        for (i, c) in body.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.checked_sub(1)?,
                ',' if depth == 0 => {
                    if parts.len() == 16 {
                        return None;
                    }
                    parts.push(body[start..i].trim_matches(css_space));
                    start = i + 1;
                }
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        parts.push(body[start..].trim_matches(css_space));
        let angle = [
            ("deg", std::f32::consts::PI / 180.0),
            ("rad", 1.0),
            ("turn", std::f32::consts::TAU),
        ]
        .into_iter()
        .find_map(|(unit, scale)| {
            let value = parts.first()?;
            let start = value.len().checked_sub(unit.len())?;
            value
                .get(start..)?
                .eq_ignore_ascii_case(unit)
                .then_some(())?;
            number(&value[..start])
                .map(|n| n * scale)
                .filter(|n| n.is_finite())
        });
        if angle.is_some() {
            parts.remove(0);
        }
        if !(2..=16).contains(&parts.len()) {
            return None;
        }
        let mut stops = Vec::with_capacity(parts.len());
        for part in parts {
            let (c, offset) = gradient_stop(part)?;
            stops.push((offset, color(c, current)?));
        }
        let last = stops.len() - 1;
        stops[0].0.get_or_insert(0.0);
        stops[last].0.get_or_insert(1.0);
        let mut previous = 0;
        for next in 1..stops.len() {
            if let Some(value) = stops[next].0 {
                let from = stops[previous].0?;
                let to = value.max(from);
                for i in previous + 1..=next {
                    stops[i].0 =
                        Some(from + (to - from) * (i - previous) as f32 / (next - previous) as f32);
                }
                previous = next;
            }
        }
        Some(Self {
            angle: angle.unwrap_or(std::f32::consts::PI),
            stops: stops
                .into_iter()
                .map(|(p, c)| Some((p?, c)))
                .collect::<Option<_>>()?,
        })
    }

    fn shader(&self, area: Rect, opacity: f32, under: [u8; 4]) -> Option<Shader<'static>> {
        debug_assert!(
            self.stops.len() >= 2 && self.stops.windows(2).all(|pair| pair[0].0 <= pair[1].0)
        );
        let composite = |c: [u8; 4]| {
            let (a, b) = (c[3] as f32 / 255.0, under[3] as f32 / 255.0);
            let alpha = a + b * (1.0 - a);
            let mut result = [0; 4];
            if alpha > 0.0 {
                for i in 0..3 {
                    result[i] =
                        ((c[i] as f32 * a + under[i] as f32 * b * (1.0 - a)) / alpha).round() as u8;
                }
                result[3] = (alpha * 255.0 * opacity).round() as u8;
            }
            result
        };
        let (dx, dy) = (self.angle.sin(), -self.angle.cos());
        let length = area.width() * dx.abs() + area.height() * dy.abs();
        let first = self.stops.first()?.0;
        let last = self.stops.last()?.0;
        // Coincident stops still have a hard edge along a nonzero CSS axis.
        let (first, last) = if first == last {
            (first.min(0.0), last.max(1.0))
        } else {
            (first, last)
        };
        let center = (
            area.left() + area.width() / 2.0,
            area.top() + area.height() / 2.0,
        );
        let point = |p: f32| {
            tiny_skia::Point::from_xy(
                center.0 + dx * length * (p - 0.5),
                center.1 + dy * length * (p - 0.5),
            )
        };
        LinearGradient::new(
            point(first),
            point(last),
            self.stops
                .iter()
                .map(|(p, c)| {
                    let c = composite(*c);
                    GradientStop::new(
                        ((*p - first) / (last - first)).clamp(0.0, 1.0),
                        Color::from_rgba8(c[0], c[1], c[2], c[3]),
                    )
                })
                .collect(),
            SpreadMode::Pad,
            Transform::identity(),
        )
    }
}

fn length(v: &str, font: f32, root: f32, viewport: Size<f32>) -> Option<String> {
    let v = v.trim();
    if let Some(arguments) = v.strip_prefix("min(").and_then(|s| s.strip_suffix(')')) {
        let mut minimum = f32::INFINITY;
        for argument in split_math_arguments(arguments)? {
            let argument = argument.trim();
            if number(argument.trim()).is_some() {
                return None;
            }
            minimum = minimum.min(px(argument, font, root, viewport)?);
        }
        return Some(format!("{minimum}px"));
    }
    if let Some(expression) = calc_expression(v) {
        let value = calc_sum(expression, font, root, viewport, 0)?;
        return (value.fraction == 0.0).then(|| format!("{}px", value.pixels));
    }
    let numeric = v.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    // Headless viewports have no collapsible browser chrome, so all four
    // viewport sizes refer to the current document viewport.
    let factor = match &v[numeric.len()..] {
        "rem" => Some(f64::from(root)),
        "em" => Some(f64::from(font)),
        "vw" | "svw" | "lvw" | "dvw" => Some(f64::from(viewport.width) / 100.0),
        "vh" | "svh" | "lvh" | "dvh" => Some(f64::from(viewport.height) / 100.0),
        "vmin" | "svmin" | "lvmin" | "dvmin" => {
            Some(f64::from(viewport.width.min(viewport.height)) / 100.0)
        }
        "vmax" | "svmax" | "lvmax" | "dvmax" => {
            Some(f64::from(viewport.width.max(viewport.height)) / 100.0)
        }
        "pt" => Some(96.0 / 72.0),
        "in" => Some(96.0),
        "cm" => Some(96.0 / 2.54),
        "mm" => Some(96.0 / 25.4),
        _ => None,
    };
    if let Some(value) = factor
        .zip(number(numeric))
        .map(|(factor, n)| (f64::from(n) * factor) as f32)
    {
        return value.is_finite().then(|| format!("{value}px"));
    }
    if let Ok(n) = v.parse::<f32>() {
        return n.is_finite().then(|| format!("{n}px"));
    }
    Some(v.into())
}

fn split_math_arguments(value: &str) -> Option<Vec<&str>> {
    let mut arguments = Vec::new();
    let mut depth = 0_u32;
    let mut start = 0;
    for (index, byte) in value.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => {
                arguments.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    arguments.push(&value[start..]);
    (!arguments.iter().any(|argument| argument.trim().is_empty())).then_some(arguments)
}

#[derive(Clone, Copy)]
struct CalcLength {
    pixels: f32,
    fraction: f32,
}

struct LayoutCalculation {
    length: CalcLength,
    allow_negative: bool,
}

#[derive(Default)]
struct LayoutCalculations(Vec<LayoutCalculation>);

impl LayoutCalculations {
    fn insert(&mut self, length: CalcLength, allow_negative: bool) -> *const () {
        self.0.push(LayoutCalculation {
            length,
            allow_negative,
        });
        // Taffy reserves three low bits of each opaque, nonzero calc handle.
        // Store a one-based index so moving the vector cannot invalidate it.
        std::ptr::without_provenance(self.0.len() << 3)
    }

    fn resolve(&self, handle: *const (), basis: f32) -> f32 {
        let value = &self.0[(handle.addr() >> 3) - 1];
        let pixels =
            (basis * value.length.fraction + value.length.pixels).clamp(-1_000_000.0, 1_000_000.0);
        if value.allow_negative {
            pixels
        } else {
            pixels.max(0.0)
        }
    }
}

fn calc_expression(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.len() >= 6 && value[..5].eq_ignore_ascii_case("calc(") {
        value[5..].strip_suffix(')')
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum CalcValue {
    Number(f32),
    Length(CalcLength),
}

fn calc_atom(
    value: &str,
    font: f32,
    root: f32,
    viewport: Size<f32>,
    depth: u8,
) -> Option<CalcValue> {
    let value = value.trim();
    if let Some(nested) = calc_expression(value)
        .or_else(|| value.strip_prefix('(').and_then(|v| v.strip_suffix(')')))
    {
        return calc_value(nested, font, root, viewport, depth + 1);
    }
    if let Some(percent) = value.strip_suffix('%').and_then(number) {
        return Some(CalcValue::Length(CalcLength {
            pixels: 0.0,
            fraction: percent / 100.0,
        }));
    }
    if let Some(n) = number(value) {
        return Some(CalcValue::Number(n));
    }
    Some(CalcValue::Length(CalcLength {
        pixels: px(value, font, root, viewport)?,
        fraction: 0.0,
    }))
}

fn calc_product(
    value: &str,
    font: f32,
    root: f32,
    viewport: Size<f32>,
    depth: u8,
) -> Option<CalcValue> {
    if depth >= 32 {
        return None;
    }
    let bytes = value.as_bytes();
    let mut nesting = 0_u32;
    let mut start = 0;
    let mut op: Option<u8> = None;
    let mut acc: Option<CalcValue> = None;
    for (index, byte) in value.bytes().chain([b' ']).enumerate() {
        match byte {
            b'(' => nesting += 1,
            b')' => nesting = nesting.checked_sub(1)?,
            _ => {}
        }
        let operator = matches!(byte, b'*' | b'/') && nesting == 0;
        if nesting == 0 && (operator || index == bytes.len()) {
            let rhs = calc_atom(&value[start..index], font, root, viewport, depth)?;
            acc = Some(match (acc, op) {
                (None, None) => rhs,
                (Some(lhs), Some(b'*')) => match (lhs, rhs) {
                    (CalcValue::Number(a), CalcValue::Number(b)) => CalcValue::Number(a * b),
                    (CalcValue::Length(l), CalcValue::Number(n))
                    | (CalcValue::Number(n), CalcValue::Length(l)) => CalcValue::Length(CalcLength {
                        pixels: l.pixels * n,
                        fraction: l.fraction * n,
                    }),
                    (CalcValue::Length(_), CalcValue::Length(_)) => return None,
                },
                (Some(lhs), Some(b'/')) => {
                    let CalcValue::Number(n) = rhs else {
                        return None;
                    };
                    if n == 0.0 || !n.is_finite() {
                        return None;
                    }
                    match lhs {
                        CalcValue::Number(a) => CalcValue::Number(a / n),
                        CalcValue::Length(l) => CalcValue::Length(CalcLength {
                            pixels: l.pixels / n,
                            fraction: l.fraction / n,
                        }),
                    }
                }
                _ => return None,
            });
            start = index + 1;
            op = operator.then_some(byte);
        }
    }
    let result = acc?;
    match result {
        CalcValue::Number(n) => n.is_finite().then_some(result),
        CalcValue::Length(l) => {
            (l.pixels.is_finite() && l.pixels.abs() <= 1_000_000.0 && l.fraction.is_finite())
                .then_some(result)
        }
    }
}

fn calc_value(
    value: &str,
    font: f32,
    root: f32,
    viewport: Size<f32>,
    depth: u8,
) -> Option<CalcValue> {
    if depth >= 32 {
        return None;
    }
    let mut acc: Option<CalcValue> = None;
    let mut nesting = 0_u32;
    let mut start = 0;
    let mut sign = 1.0_f32;
    let bytes = value.as_bytes();
    for (index, byte) in value.bytes().chain([b' ']).enumerate() {
        match byte {
            b'(' => nesting += 1,
            b')' => nesting = nesting.checked_sub(1)?,
            _ => {}
        }
        // A CSS sum operator requires surrounding whitespace. This also
        // leaves signed values and exponents intact.
        let operator = matches!(byte, b'+' | b'-')
            && index > 0
            && bytes[index - 1].is_ascii_whitespace()
            && bytes.get(index + 1).is_some_and(u8::is_ascii_whitespace);
        if nesting == 0 && (operator || index == bytes.len()) {
            let next = calc_product(&value[start..index], font, root, viewport, depth)?;
            acc = Some(match (acc, next) {
                (None, CalcValue::Number(n)) => CalcValue::Number(sign * n),
                (None, CalcValue::Length(l)) => CalcValue::Length(CalcLength {
                    pixels: sign * l.pixels,
                    fraction: sign * l.fraction,
                }),
                (Some(CalcValue::Number(a)), CalcValue::Number(b)) => {
                    CalcValue::Number(a + sign * b)
                }
                (Some(CalcValue::Length(a)), CalcValue::Length(b)) => {
                    CalcValue::Length(CalcLength {
                        pixels: a.pixels + sign * b.pixels,
                        fraction: a.fraction + sign * b.fraction,
                    })
                }
                _ => return None,
            });
            start = index + 1;
            sign = if byte == b'-' { -1.0 } else { 1.0 };
        }
    }
    if nesting != 0 {
        return None;
    }
    let result = acc?;
    match result {
        CalcValue::Number(n) => n.is_finite().then_some(result),
        CalcValue::Length(l) => {
            (l.pixels.is_finite() && l.pixels.abs() <= 1_000_000.0 && l.fraction.is_finite())
                .then_some(result)
        }
    }
}

fn calc_sum(
    value: &str,
    font: f32,
    root: f32,
    viewport: Size<f32>,
    depth: u8,
) -> Option<CalcLength> {
    match calc_value(value, font, root, viewport, depth)? {
        CalcValue::Length(l) => Some(l),
        CalcValue::Number(_) => None,
    }
}
// Taffy's track parser requires length units even for CSS's unitless zero.
fn track_lengths(v: &str, font: f32, root: f32, viewport: Size<f32>) -> String {
    let delimiter = |c: char| c.is_ascii_whitespace() || matches!(c, '(' | ')' | ',' | '[' | ']');
    let mut out = String::with_capacity(v.len());
    let mut repeat_count = false;
    for chunk in v.split_inclusive(delimiter) {
        let word = chunk.trim_end_matches(delimiter);
        if !word.is_empty() {
            if !repeat_count && (number(word) == Some(0.0) || number(word).is_none()) {
                out.push_str(&length(word, font, root, viewport).unwrap_or_else(|| word.into()));
            } else {
                out.push_str(word);
            }
            repeat_count = word.eq_ignore_ascii_case("repeat");
        }
        out.push_str(&chunk[word.len()..]);
    }
    out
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

fn line_height_length(value: &str, font: f32, root: f32, viewport: Size<f32>) -> Option<f32> {
    if let Some(expression) = calc_expression(value) {
        let length = calc_sum(expression, font, root, viewport, 0)?;
        return Some((length.pixels + font * length.fraction).clamp(0.0, 1_000_000.0));
    }
    value.strip_suffix('%').and_then(number).map(|ratio| font * (ratio / 100.0))
        .or_else(|| px(value, font, root, viewport))
        .filter(|height| height.is_finite() && *height >= 0.0)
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
        let (a, aw) = gradient_stop(parts[1])?;
        let (b, bw) = gradient_stop(parts[2])?;
        let mut aw = aw.unwrap_or_else(|| bw.map(|w| 1.0 - w).unwrap_or(0.5));
        let mut bw = bw.unwrap_or(1.0 - aw);
        if aw < 0.0 || bw < 0.0 || aw > 1.0 || bw > 1.0 || aw + bw <= 0.0 {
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

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "document"
            | "html"
            | "body"
            | "div"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "address"
            | "article"
            | "aside"
            | "details"
            | "dialog"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "nav"
            | "search"
            | "section"
            | "summary"
            | "fieldset"
            | "legend"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "caption"
            | "colgroup"
            | "col"
            | "center"
            | "dir"
            | "menu"
            | "listing"
            | "plaintext"
            | "xmp"
            | "iframe"
            | "video"
            | "canvas"
            | "select"
    )
}

fn is_inline(tag: &str) -> bool {
    !tag.is_empty() && !is_block_tag(tag)
}

unsafe fn nodes_from_ffi<'a>(
    raw: *const BoxNode,
    len: usize,
    viewport: Size<f32>,
) -> Option<(Vec<Node<'a>>, LayoutCalculations)> {
    if len == 0 || len > 65536 || raw.is_null() {
        return None;
    }
    let mut nodes: Vec<Node> = Vec::with_capacity(len);
    let mut calculations = LayoutCalculations::default();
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
        let mut viewport = parent.map(|p| p.viewport).unwrap_or(viewport);
        let mut root_font = parent.map(|p| p.root_font).unwrap_or(16.0);
        if r.kind == 4 {
            root_font = 16.0;
            for d in std::slice::from_raw_parts(r.declarations, r.declarations_len) {
                let name = string(d.name, d.name_len)?;
                let value = string(d.value, d.value_len)?;
                if let Some(size) = value
                    .strip_suffix("px")
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|n| n.is_finite() && *n >= 0.0)
                {
                    if name == "-lp-viewport-width" {
                        viewport.width = size;
                    }
                    if name == "-lp-viewport-height" {
                        viewport.height = size;
                    }
                }
            }
        }
        let image = if r.kind == 3 {
            if r.text.is_null() || r.text_len > 16 * 1024 * 1024 {
                return None;
            }
            std::slice::from_raw_parts(r.text, r.text_len)
        } else {
            &[]
        };
        let mut node = Node {
            parent: (i > 0).then_some(r.parent as usize),
            style: Style {
                display: Display::Block,
                box_sizing: BoxSizing::ContentBox,
                ..Default::default()
            },
            visual: Visual {
                text: if r.kind == 4 {
                    Typography::default()
                } else {
                    inherited
                },
                visible: parent.is_none_or(|p| p.visual.visible),
                opacity: parent.map(|p| p.visual.opacity).unwrap_or(1.0),
                ..Default::default()
            },
            inline: r.kind == 1 || is_inline(tag),
            contents: false,
            atomic_inline: false,
            float_side: FloatSide::None,
            clear_side: ClearSide::None,
            table_role: TableRole::None,
            control_width: 0.0,
            text_background: if r.kind == 4 {
                None
            } else {
                parent.and_then(|p| p.text_background)
            },
            fixed: false,
            icb_absolute: false,
            positioned: false,
            frame_fixed: false,
            foreign: false,
            contain_block: false,
            scroll_x: r.scroll_x,
            scroll_y: r.scroll_y,
            translate_x: r.translate_x,
            kind: r.kind,
            tag,
            text: if r.kind == 3 {
                ""
            } else {
                string(r.text, r.text_len)?
            },
            image,
            svg_sprites: Vec::new(),
            menu_select: false,
            select_labels: "",
            select_indicator: false,
            href: parent.map(|p| p.href).unwrap_or(""),
            viewport,
            root_font,
            frame_root: if r.kind == 4 {
                Some(i)
            } else {
                parent.and_then(|p| p.frame_root)
            },
            children: Vec::new(),
        };
        let declarations = if r.declarations_len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(r.declarations, r.declarations_len)
        };
        let mut props = Vec::with_capacity(declarations.len());
        for d in declarations {
            props.push((string(d.name, d.name_len)?, string(d.value, d.value_len)?));
        }
        let foreign = props.iter().any(|(name, _)| *name == "-lp-foreign");
        node.foreign = foreign;
        if foreign {
            node.inline = false;
            node.style.size.width = Dimension::fit_content();
        }
        // Small UA defaults; author declarations below override each property.
        let is_root_body = !foreign
            && tag == "body"
            && parent.is_some_and(|p| {
                p.tag == "html"
                    && p.parent
                        .is_some_and(|gp| gp == 0 || nodes[gp].kind == 4)
            });
        if is_root_body {
            node.style.margin = taffy::geometry::Rect::length(8.0);
        }
        if r.kind == 4 {
            node.style.position = Position::Absolute;
            node.style.inset = taffy::geometry::Rect::length(0.0);
            node.style.size = Size::percent(1.0);
            node.style.overflow = Point {
                x: Overflow::Clip,
                y: Overflow::Clip,
            };
            node.visual.background = [255, 255, 255, 255];
            node.href = "";
        }
        if !foreign
            && matches!(
                tag,
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" | "ul" | "ol" | "blockquote"
            )
        {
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
        if !foreign && matches!(tag, "b" | "strong" | "th") {
            node.visual.text.weight = 700.0;
        }
        if !foreign && matches!(tag, "i" | "em") {
            node.visual.text.italic = true;
        }
        if !foreign && matches!(tag, "code" | "pre") {
            node.visual.text.family = "monospace".into();
        }
        if !foreign && tag == "pre" {
            node.visual.text.whitespace = "pre".into();
        }
        if !foreign && matches!(tag, "u" | "ins") {
            node.visual.text.underline = true;
        }
        if !foreign && matches!(tag, "s" | "del") {
            node.visual.text.strike = true;
        }
        if !foreign && tag == "small" {
            node.visual.text.size *= 0.8333;
        }
        if !foreign && tag == "button" {
            node.inline = false;
            node.style.display = Display::Flex;
            node.style.align_items = Some("center".parse().unwrap());
            node.style.justify_content = Some("center".parse().unwrap());
        }
        if !foreign && matches!(tag, "iframe" | "video") {
            node.inline = false;
            node.style.item_is_replaced = true;
            node.style.size.width = Dimension::length(300.0);
            node.style.size.height = Dimension::length(150.0);
        }
        if !foreign && matches!(tag, "img" | "progress") {
            node.inline = false;
            node.style.item_is_replaced = true;
        }
        if !foreign && tag == "table" {
            node.table_role = TableRole::Table;
            node.style.display = Display::Flex;
            node.style.flex_direction = FlexDirection::Column;
            node.style.align_items = Some("stretch".parse().unwrap());
        } else if !foreign && matches!(tag, "tbody" | "thead" | "tfoot") {
            node.table_role = TableRole::RowGroup;
            node.style.display = Display::Flex;
            node.style.flex_direction = FlexDirection::Column;
            node.style.align_items = Some("stretch".parse().unwrap());
        } else if !foreign && tag == "tr" {
            node.table_role = TableRole::Row;
            node.style.display = Display::Flex;
            node.style.flex_direction = FlexDirection::Row;
            node.style.align_items = Some("stretch".parse().unwrap());
        } else if !foreign && matches!(tag, "td" | "th") {
            node.table_role = TableRole::Cell;
            node.style.display = Display::Block;
            node.style.flex_shrink = 0.0;
        }
        if !foreign && matches!(tag, "input" | "textarea") {
            node.inline = false;
            node.style.size.width = Dimension::length(185.0);
            node.control_width = 185.0;
            node.style.item_is_replaced = true;
            node.visual.text.whitespace = if tag == "input" { "pre" } else { "pre-wrap" }.into();
            if props.iter().any(|(name, _)| *name == "-lp-textarea") {
                node.style.overflow = Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                };
            }
        }
        for (name, v) in &props {
            if *name == "-lp-control-width" {
                if let Some(w) = px(v, 16.0, root_font, viewport) {
                    node.style.size.width = Dimension::length(w.max(0.0));
                    node.control_width = w.max(0.0);
                }
            } else if *name == "-lp-control-height" {
                if let Some(h) = px(v, 16.0, root_font, viewport) {
                    node.style.size.height = Dimension::length(h.max(0.0));
                }
            }
        }
        let menu = props.iter().find(|(name, _)| *name == "-lp-select-menu");
        let native_menu = menu.is_some() && !props.contains(&("appearance", "none"));
        if let Some((_, state)) = menu {
            node.menu_select = true;
            node.inline = false;
            node.style.item_is_replaced = true;
            node.visual.text.size = 13.3333;
            node.visual.text.color = if *state == "disabled" { [109, 109, 109, 255] } else { [0, 0, 0, 255] };
            node.visual.text.whitespace = "nowrap".into();
            node.visual.text.line_height = LineHeight::MetricsRelative(1.0);
            node.style.overflow.x = Overflow::Hidden;
            if native_menu {
                node.select_indicator = true;
                node.visual.background = if *state == "disabled" { [244, 244, 244, 255] } else { [255; 4] };
                node.visual.radius = [2.0; 4];
                node.style.padding.left = LengthPercentage::length(3.0);
                node.style.padding.right = LengthPercentage::length(17.0);
            }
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
        node.visual.outline_color = node.visual.text.color;
        let mut border_styles = [if native_menu { "solid" } else { "none" }; 4];
        let mut border_width = [if native_menu { 1.0 } else { 0.0 }; 4];
        if native_menu {
            node.visual.border_colors = [[118, 118, 118, 255]; 4];
        }
        let is_doc_root = !foreign && tag == "html" && parent.is_some_and(|p| p.tag == "document");
        let mut inline_container = false;
        let mut contain_inline = false;
        let mut has_percent_size = false;
        let mut author_height = false;
        for (name, v) in props {
            if let Some(path) = name.strip_prefix("-lp-svg-sprite:") {
                node.svg_sprites.push((path, v));
                continue;
            }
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
                        | "text-wrap-mode"
                        | "overflow-wrap"
                        | "word-break"
                )
            {
                continue;
            }
            macro_rules! set {
                ($type:ident, $field:expr) => {
                    set!($type, $field, false)
                };
                ($type:ident, $field:expr, $allow_negative:expr) => {
                    if let Some(expression) = calc_expression(v.trim()) {
                        if let Some(value) = calc_sum(expression, font, root_font, viewport, 0) {
                            $field = if value.fraction != 0.0 {
                                $type::calc(calculations.insert(value, $allow_negative))
                            } else if $allow_negative {
                                $type::length(value.pixels)
                            } else {
                                $type::length(value.pixels.max(0.0))
                            };
                        }
                    } else if let Some(value) =
                        length(v, font, root_font, viewport).and_then(|v| v.parse().ok())
                    {
                        $field = value;
                    }
                };
            }
            match name {
                "display" => {
                    inline_container =
                        matches!(v, "inline-block" | "inline-flex" | "inline-grid" | "inline-table");
                    node.inline = v == "inline";
                    node.contents = v == "contents" && !is_doc_root;
                    node.atomic_inline = inline_container;
                    node.table_role = match v {
                        "table" | "inline-table" => TableRole::Table,
                        "table-row-group" | "table-header-group" | "table-footer-group" => {
                            TableRole::RowGroup
                        }
                        "table-row" => TableRole::Row,
                        "table-cell" => TableRole::Cell,
                        _ => TableRole::None,
                    };
                    node.style.display = match v {
                        "flex" | "inline-flex" => Display::Flex,
                        "grid" | "inline-grid" => Display::Grid,
                        "none" => Display::None,
                        "table"
                        | "inline-table"
                        | "table-row-group"
                        | "table-header-group"
                        | "table-footer-group" => {
                            node.style.flex_direction = FlexDirection::Column;
                            node.style.align_items = Some("stretch".parse().unwrap());
                            Display::Flex
                        }
                        "table-row" => {
                            node.style.flex_direction = FlexDirection::Row;
                            node.style.align_items = Some("stretch".parse().unwrap());
                            Display::Flex
                        }
                        "table-cell" => {
                            node.style.flex_shrink = 0.0;
                            Display::Block
                        }
                        _ => Display::Block,
                    };
                }
                "-lp-href" => node.href = v,
                "-lp-select-labels" => node.select_labels = v,
                "-lp-contain-size" => {
                    contain_inline = matches!(v, "inline" | "size");
                    node.contain_block = v == "size";
                }
                "position" => {
                    node.fixed = v == "fixed";
                    node.positioned = matches!(v, "relative" | "absolute" | "fixed" | "sticky");
                    if matches!(v, "absolute" | "fixed") {
                        node.inline = false;
                    }
                    node.style.position = if matches!(v, "absolute" | "fixed") {
                        Position::Absolute
                    } else {
                        Position::Relative
                    };
                }
                "float" | "-lp-float" => {
                    node.float_side = match v.trim() {
                        "left" | "inline-start" => FloatSide::Left,
                        "right" | "inline-end" => FloatSide::Right,
                        _ => FloatSide::None,
                    };
                }
                "clear" | "-lp-clear" => {
                    node.clear_side = match v.trim() {
                        "left" | "inline-start" => ClearSide::Left,
                        "right" | "inline-end" => ClearSide::Right,
                        "both" => ClearSide::Both,
                        _ => ClearSide::None,
                    };
                }
                "top" => set!(LengthPercentageAuto, node.style.inset.top, true),
                "right" => set!(LengthPercentageAuto, node.style.inset.right, true),
                "bottom" => set!(LengthPercentageAuto, node.style.inset.bottom, true),
                "left" => set!(LengthPercentageAuto, node.style.inset.left, true),
                "width" => {
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    set!(Dimension, node.style.size.width);
                }
                "height" => {
                    author_height = true;
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    if is_doc_root {
                        if let Some(pct) = v.trim().strip_suffix('%').and_then(number) {
                            node.style.size.height =
                                Dimension::length((viewport.height * pct / 100.0).max(0.0));
                            continue;
                        }
                    }
                    set!(Dimension, node.style.size.height);
                }
                "min-width" => {
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    set!(LengthPercentageAuto, node.style.min_size.width);
                }
                "min-height" => {
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    set!(LengthPercentageAuto, node.style.min_size.height);
                }
                "max-width" => {
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    set!(LengthPercentageAuto, node.style.max_size.width);
                }
                "max-height" => {
                    if v.contains('%') {
                        has_percent_size = true;
                    }
                    set!(LengthPercentageAuto, node.style.max_size.height);
                }
                "box-sizing" => {
                    if let Ok(b) = v.parse() {
                        node.style.box_sizing = b;
                    }
                }
                "margin-top" => set!(LengthPercentageAuto, node.style.margin.top, true),
                "margin-right" => set!(LengthPercentageAuto, node.style.margin.right, true),
                "margin-bottom" => set!(LengthPercentageAuto, node.style.margin.bottom, true),
                "margin-left" => set!(LengthPercentageAuto, node.style.margin.left, true),
                "padding-top" => set!(LengthPercentage, node.style.padding.top),
                "padding-right" => set!(LengthPercentage, node.style.padding.right),
                "padding-bottom" => set!(LengthPercentage, node.style.padding.bottom),
                "padding-left" => set!(LengthPercentage, node.style.padding.left),
                "row-gap" => set!(LengthPercentage, node.style.gap.height),
                "column-gap" => set!(LengthPercentage, node.style.gap.width),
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
                "flex-basis" => set!(Dimension, node.style.flex_basis),
                "justify-content" => {
                    if let Ok(a) = v.parse() {
                        node.style.justify_content = Some(a);
                    }
                }
                "align-items" => {
                    if v == "normal" {
                        node.style.align_items = Some("stretch".parse().unwrap());
                    } else if v == "auto" {
                        node.style.align_items = None;
                    } else if let Ok(a) = v.parse() {
                        node.style.align_items = Some(a);
                    }
                }
                "align-content" => {
                    if let Ok(a) = v.parse() {
                        node.style.align_content = Some(a);
                    }
                }
                "align-self" => {
                    if v == "normal" {
                        node.style.align_self = Some("stretch".parse().unwrap());
                    } else if v == "auto" {
                        node.style.align_self = None;
                    } else if let Ok(a) = v.parse() {
                        node.style.align_self = Some(a);
                    }
                }
                "justify-items" => {
                    if matches!(v, "normal" | "legacy") {
                        node.style.justify_items = Some("stretch".parse().unwrap());
                    } else if v == "auto" {
                        node.style.justify_items = None;
                    } else if let Ok(a) = v.parse() {
                        node.style.justify_items = Some(a);
                    }
                }
                "justify-self" => {
                    if v == "normal" {
                        node.style.justify_self = Some("stretch".parse().unwrap());
                    } else if v == "auto" {
                        node.style.justify_self = None;
                    } else if let Ok(a) = v.parse() {
                        node.style.justify_self = Some(a);
                    }
                }
                "grid-template-columns" => {
                    if let Ok(a) = track_lengths(v, font, root_font, viewport)
                        .parse::<GridTemplateTracks<String, GridTemplateComponent<String>>>()
                    {
                        node.style.grid_template_columns = a.tracks;
                        node.style.grid_template_column_names = a.line_names;
                    }
                }
                "grid-template-rows" => {
                    if let Ok(a) = track_lengths(v, font, root_font, viewport)
                        .parse::<GridTemplateTracks<String, GridTemplateComponent<String>>>()
                    {
                        node.style.grid_template_rows = a.tracks;
                        node.style.grid_template_row_names = a.line_names;
                    }
                }
                "grid-auto-columns" => {
                    if let Ok(a) =
                        track_lengths(v, font, root_font, viewport).parse::<GridAutoTracks>()
                    {
                        node.style.grid_auto_columns = a.0;
                    }
                }
                "grid-auto-rows" => {
                    if let Ok(a) =
                        track_lengths(v, font, root_font, viewport).parse::<GridAutoTracks>()
                    {
                        node.style.grid_auto_rows = a.0;
                    }
                }
                "grid-auto-flow" => {
                    if let Ok(a) = v.parse() {
                        node.style.grid_auto_flow = a;
                    }
                }
                "grid-column-start" => {
                    if let Ok(p) = v.trim().parse() {
                        node.style.grid_column.start = p;
                    }
                }
                "grid-column-end" => {
                    if let Ok(p) = v.trim().parse() {
                        node.style.grid_column.end = p;
                    }
                }
                "grid-row-start" => {
                    if let Ok(p) = v.trim().parse() {
                        node.style.grid_row.start = p;
                    }
                }
                "grid-row-end" => {
                    if let Ok(p) = v.trim().parse() {
                        node.style.grid_row.end = p;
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
                    let trimmed = v.trim();
                    if trimmed.eq_ignore_ascii_case("auto") {
                        node.style.aspect_ratio = None;
                    } else {
                        let rest = trimmed
                            .strip_prefix("auto")
                            .filter(|s| s.starts_with(char::is_whitespace))
                            .or_else(|| {
                                trimmed
                                    .strip_suffix("auto")
                                    .filter(|s| s.ends_with(char::is_whitespace))
                            })
                            .unwrap_or(trimmed)
                            .trim();
                        let parts: Vec<&str> = rest.split('/').collect();
                        if parts.len() == 1 {
                            if let Some(a) = number(parts[0].trim()).filter(|a| *a > 0.0) {
                                node.style.aspect_ratio = Some(a);
                            }
                        } else if parts.len() == 2 {
                            if let (Some(a), Some(b)) = (
                                number(parts[0].trim()).filter(|a| *a > 0.0),
                                number(parts[1].trim()).filter(|b| *b > 0.0),
                            ) {
                                node.style.aspect_ratio = Some(a / b);
                            }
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
                "outline-width" => {
                    node.visual.outline_width = match v {
                        "thin" => 1.0,
                        "medium" => 3.0,
                        "thick" => 5.0,
                        _ => px(v, font, root_font, viewport).unwrap_or(0.0).max(0.0),
                    }
                }
                "outline-offset" => {
                    node.visual.outline_offset = px(v, font, root_font, viewport).unwrap_or(0.0)
                }
                "outline-style" => node.visual.outline_visible = v != "none" && v != "hidden",
                "outline-color" => {
                    if let Some(c) = color(v, node.visual.text.color) {
                        node.visual.outline_color = c;
                    }
                }
                "background-color" => {
                    if let Some(c) = color(v, node.visual.text.color) {
                        node.visual.background = c;
                    }
                }
                "background-image" => {
                    node.visual.gradient = Gradient::parse(v, node.visual.text.color)
                }
                "background-clip" => node.visual.clip_text = v == "text",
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
                    if v.eq_ignore_ascii_case("normal") || v == "initial" {
                        node.visual.text.line_height = LineHeight::MetricsRelative(1.0);
                    } else if let Some(n) = number(v).filter(|n| *n >= 0.0) {
                        node.visual.text.line_height = LineHeight::FontSizeRelative(n);
                    } else if let Some(n) = line_height_length(v, font, root_font, viewport) {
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
                "white-space" => {
                    node.visual.text.whitespace = v.into();
                    node.visual.text.text_wrap_nowrap = matches!(v, "nowrap" | "pre");
                }
                "text-wrap-mode" => {
                    node.visual.text.text_wrap_nowrap = v == "nowrap";
                }
                "overflow-wrap" => {
                    node.visual.text.overflow_wrap = match v {
                        "anywhere" => OverflowWrap::Anywhere,
                        "break-word" => OverflowWrap::BreakWord,
                        _ => OverflowWrap::Normal,
                    }
                }
                "word-break" => {
                    node.visual.text.word_break = match v {
                        "break-all" => WordBreak::BreakAll,
                        "keep-all" => WordBreak::KeepAll,
                        _ => WordBreak::Normal,
                    };
                    // Legacy value: breaks like overflow-wrap: anywhere. Stored in
                    // the inherited overflow_wrap, so a descendant resetting
                    // word-break/overflow-wrap to normal keeps it (deprecated, rare).
                    if v == "break-word" {
                        node.visual.text.overflow_wrap = OverflowWrap::Anywhere;
                    }
                }
                "text-transform" => node.visual.text.transform = v.into(),
                "opacity" => {
                    if let Some(n) = number(v) {
                        node.visual.opacity *= n.clamp(0.0, 1.0);
                    }
                }
                "visibility" => node.visual.visible = !matches!(v, "hidden" | "collapse"),
                "z-index" => {
                    node.visual.z = v.trim().parse::<i32>().ok().or_else(|| {
                        let expr = calc_expression(v.trim())?;
                        match calc_value(expr, font, root_font, viewport, 0)? {
                            CalcValue::Number(n) => Some(
                                (n + 0.5)
                                    .floor()
                                    .clamp(i32::MIN as f32, i32::MAX as f32)
                                    as i32,
                            ),
                            CalcValue::Length(_) => None,
                        }
                    });
                }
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
        if !foreign && tag == "br" && node.style.display != Display::None {
            node.inline = true;
            node.atomic_inline = false;
            inline_container = false;
            node.style.size.width = Dimension::length(0.0);
        }
        // CSS Overflow 3: hidden/scroll on one axis turns visible on the other into auto (Scroll).
        // clip leaves visible untouched.
        if matches!(node.style.overflow.x, Overflow::Hidden | Overflow::Scroll)
            && node.style.overflow.y == Overflow::Visible
        {
            node.style.overflow.y = Overflow::Scroll;
        }
        if matches!(node.style.overflow.y, Overflow::Hidden | Overflow::Scroll)
            && node.style.overflow.x == Overflow::Visible
        {
            node.style.overflow.x = Overflow::Scroll;
        }
        let floated = node.float_side != FloatSide::None;
        // Auto widths of inline containers, tables and floats shrink to their content.
        if (inline_container || floated || node.table_role == TableRole::Table)
            && node.style.size.width.is_auto()
        {
            node.style.size.width = if contain_inline {
                Dimension::length(0.0)
            } else {
                Dimension::fit_content()
            };
        }
        if matches!(
            node.table_role,
            TableRole::RowGroup | TableRole::Row | TableRole::Cell
        ) {
            node.style.margin = taffy::geometry::Rect::length(0.0);
        }
        if floated {
            node.inline = false;
            if node.style.margin.left.is_auto() {
                node.style.margin.left = LengthPercentageAuto::length(0.0);
            }
            if node.style.margin.right.is_auto() {
                node.style.margin.right = LengthPercentageAuto::length(0.0);
            }
            if node.style.margin.top.is_auto() {
                node.style.margin.top = LengthPercentageAuto::length(0.0);
            }
            if node.style.margin.bottom.is_auto() {
                node.style.margin.bottom = LengthPercentageAuto::length(0.0);
            }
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
        node.root_font = root_font;
        if node.menu_select && matches!(node.visual.text.line_height, LineHeight::MetricsRelative(_)) {
            node.visual.text.line_height = LineHeight::Absolute((font * 1.1875).round());
        }
        if r.kind == 2 || r.kind == 3 {
            node.inline = false;
            node.style.item_is_replaced = true;
            if r.kind == 2 && node.style.size.width.is_auto() {
                node.style.size.width = Dimension::length(24.0);
            }
            if r.kind == 2 && node.style.size.height.is_auto() {
                node.style.size.height = Dimension::length(24.0);
            }
        }
        let mut natural = Size::ZERO;
        for d in std::slice::from_raw_parts(r.declarations, r.declarations_len) {
            let name = string(d.name, d.name_len)?;
            let value = string(d.value, d.value_len)?;
            if name == "-lp-natural-width" {
                natural.width = px(value, 16.0, root_font, viewport).unwrap_or(0.0);
            } else if name == "-lp-natural-height" {
                natural.height = px(value, 16.0, root_font, viewport).unwrap_or(0.0);
            }
        }
        let mut natural_ratio = false;
        if natural.width > 0.0 && natural.height > 0.0 {
            node.inline = false;
            node.style.item_is_replaced = true;
            if node.style.aspect_ratio.is_none()
                && (node.style.size.width.is_auto() || node.style.size.height.is_auto())
            {
                node.style.aspect_ratio = Some(natural.width / natural.height);
                natural_ratio = true;
            }
            if node.style.size.width.is_auto() && node.style.size.height.is_auto() {
                node.style.size.width = Dimension::length(natural.width);
            }
        }
        // A replaced element's natural aspect ratio applies to its content box,
        // even under box-sizing: border-box.
        if natural_ratio && node.style.box_sizing == BoxSizing::BorderBox {
            if let Some(ratio) = node.style.aspect_ratio {
                let h_pb = node
                    .style
                    .padding
                    .left
                    .resolve_or_zero(None, |h, b| calculations.resolve(h, b))
                    + node
                        .style
                        .padding
                        .right
                        .resolve_or_zero(None, |h, b| calculations.resolve(h, b))
                    + border_width[1]
                    + border_width[3];
                let v_pb = node
                    .style
                    .padding
                    .top
                    .resolve_or_zero(None, |h, b| calculations.resolve(h, b))
                    + node
                        .style
                        .padding
                        .bottom
                        .resolve_or_zero(None, |h, b| calculations.resolve(h, b))
                    + border_width[0]
                    + border_width[2];
                if h_pb > 0.0 || v_pb > 0.0 {
                    if let Some(w) = node
                        .style
                        .size
                        .width
                        .maybe_resolve(None, |h, b| calculations.resolve(h, b))
                    {
                        if node.style.size.height.is_auto() {
                            node.style.size.height =
                                Dimension::length(((w - h_pb).max(0.0) / ratio) + v_pb);
                        }
                    } else if let Some(h) = node
                        .style
                        .size
                        .height
                        .maybe_resolve(None, |h, b| calculations.resolve(h, b))
                    {
                        if node.style.size.width.is_auto() {
                            node.style.size.width =
                                Dimension::length(((h - v_pb).max(0.0) * ratio) + h_pb);
                        }
                    }
                }
            }
        }
        // Form controls with no author height still stretch vertically between
        // explicit top and bottom insets when absolutely positioned.
        if !author_height
            && !foreign
            && matches!(tag, "input" | "textarea" | "select" | "button")
            && node.style.position == Position::Absolute
            && !node.style.inset.top.is_auto()
            && !node.style.inset.bottom.is_auto()
        {
            node.style.size.height = Dimension::AUTO;
        }
        // Non-form replaced boxes and tables keep their intrinsic height when
        // pinned on both vertical insets with auto height (CSS 2.1 §10.6.5).
        let keeps_intrinsic_height = node.table_role == TableRole::Table
            || (node.style.item_is_replaced
                && !matches!(tag, "input" | "textarea" | "select" | "button"));
        if keeps_intrinsic_height
            && node.style.position == Position::Absolute
            && node.style.size.height.is_auto()
            && !node.style.inset.top.is_auto()
            && !node.style.inset.bottom.is_auto()
        {
            node.style.inset.bottom = LengthPercentageAuto::AUTO;
        }
        let parent_index = if node.fixed {
            node.frame_root.unwrap_or(r.parent as usize)
        } else if node.style.position == Position::Absolute
            && r.kind != 4
            && (!node.style.inset.left.is_auto()
                || !node.style.inset.right.is_auto()
                || !node.style.inset.top.is_auto()
                || !node.style.inset.bottom.is_auto()
                || has_percent_size)
        {
            let mut cb = r.parent as usize;
            while cb != 0 && !nodes[cb].positioned && nodes[cb].kind != 4 {
                cb = nodes[cb].parent.unwrap_or(0);
            }
            if cb == 0 {
                node.icb_absolute = true;
            }
            cb
        } else {
            r.parent as usize
        };
        if node.frame_root.is_some() {
            node.frame_fixed = node.fixed;
            node.fixed = false;
        }
        if node.visual.clip_text
            && (node.visual.gradient.is_some() || node.visual.background[3] > 0)
        {
            node.text_background = Some(i);
        }
        nodes.push(node);
        if i > 0 {
            nodes[parent_index].children.push(i);
        }
    }
    // Only actual documents propagate their root/background to the canvas;
    // a selected subtree keeps its own box background and dimensions.
    for i in 0..nodes.len() {
        if nodes[i].tag != "document" || (i != 0 && nodes[i].kind != 4) {
            continue;
        }
        let Some(root) = nodes[i]
            .children
            .iter()
            .copied()
            .find(|c| !nodes[*c].tag.is_empty())
        else {
            continue;
        };
        let source = if nodes[root].tag == "html" && nodes[root].visual.background[3] == 0 {
            nodes[root]
                .children
                .iter()
                .copied()
                .find(|c| nodes[*c].tag == "body")
                .unwrap_or(root)
        } else {
            root
        };
        let mut background = nodes[source].visual.background;
        let opacity = if nodes[source].visual.visible && nodes[i].visual.opacity > 0.0 {
            (nodes[source].visual.opacity / nodes[i].visual.opacity).clamp(0.0, 1.0)
        } else {
            0.0
        };
        background[3] = (background[3] as f32 * opacity).round() as u8;
        if nodes[i].kind == 4 {
            // A frame has its own white canvas beneath its propagated color.
            let alpha = background[3] as f32 / 255.0;
            for channel in &mut background[..3] {
                *channel = (*channel as f32 * alpha + 255.0 * (1.0 - alpha)).round() as u8;
            }
            background[3] = 255;
        }
        nodes[i].visual.background = background;
        nodes[source].visual.background = [0; 4];
    }
    Some((nodes, calculations))
}

struct TextBox {
    layout: parley::Layout<Rgb>,
    nowrap: bool,
    intrinsic_width: f32,
    intrinsic_height: f32,
    align: Alignment,
    scale: f32,
    source_parts: Vec<(String, String)>,
}
#[derive(Clone, Copy)]
struct Placement {
    item: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    clip: Rect,
}
#[derive(Default)]
struct Item {
    style: Style,
    layout: Layout,
    cache: Cache,
    grid_info: Option<Box<DetailedGridInfo>>,
    source: usize,
    text: Option<usize>,
    text_sources: Vec<usize>,
    anonymous: bool,
    contain_block: bool,
    clear_side: ClearSide,
    children: Vec<usize>,
}
struct Scene<'a> {
    nodes: Vec<Node<'a>>,
    calculations: LayoutCalculations,
    line_heights: Vec<LineHeight>,
    texts: Vec<TextBox>,
    items: Vec<Item>,
    fixed: Vec<usize>,
    icb: Vec<usize>,
    split_inline: Vec<bool>,
    paint_areas: Vec<Option<Rect>>,
}
impl<'a> Scene<'a> {
    fn new((nodes, calculations): (Vec<Node<'a>>, LayoutCalculations)) -> Self {
        let len = nodes.len();
        Self {
            nodes,
            calculations,
            line_heights: Vec::new(),
            texts: Vec::new(),
            items: Vec::new(),
            fixed: Vec::new(),
            icb: Vec::new(),
            split_inline: vec![false; len],
            paint_areas: vec![None; len],
        }
    }
    fn text_box(
        &mut self,
        renderer: &mut Renderer,
        source: usize,
        indices: &[usize],
        scale: f32,
    ) -> usize {
        debug_assert!(indices.iter().all(|i| !self.has_flow_block(*i)));
        let base = &self.nodes[source].visual.text;
        let root = TextStyle {
            font_family: FontFamily::Source(Cow::Borrowed(&base.family)),
            font_size: base.size,
            font_weight: FontWeight::new(base.weight),
            font_style: base.font_style(),
            brush: Rgb(
                base.color[0],
                base.color[1],
                base.color[2],
                base.color[3],
                if self.nodes[source].text_background.is_some() {
                    source as u32 + 1
                } else {
                    0
                },
            ),
            line_height: self.line_heights[source],
            overflow_wrap: base.overflow_wrap,
            word_break: base.word_break,

            ..Default::default()
        };
        let mut builder = renderer
            .lcx
            .tree_builder(&mut renderer.fcx, scale, true, &root);
        // Collapse normal whitespace while walking, so explicit <br> and
        // preformatted newlines survive Parley's whitespace processing.
        builder.set_white_space_mode(WhiteSpaceCollapse::Preserve);
        enum Piece {
            Space { node: usize },
            Text { node: usize, content: String },
            Br { node: usize },
        }
        let mut pieces: Vec<Piece> = Vec::new();
        let mut pending_space: Option<usize> = None;
        let mut line_start = true;
        let mut stack: Vec<usize> = indices.iter().rev().copied().collect();
        if indices.is_empty() {
            stack.push(source);
        }
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            let t = &n.visual.text;
            if n.tag == "br" && !n.foreign {
                pieces.push(Piece::Br { node: i });
                pending_space = None;
                line_start = true;
                continue;
            }
            if !n.text.is_empty() && n.kind != 2 {
                let mut content = String::new();
                if matches!(t.whitespace.as_str(), "pre" | "pre-wrap" | "break-spaces") {
                    content.push_str(n.text);
                    pending_space = None;
                    line_start = n.text.ends_with('\n');
                } else {
                    for c in n.text.chars() {
                        if c == '\n' && t.whitespace == "pre-line" {
                            content.push('\n');
                            pending_space = None;
                            line_start = true;
                        } else if matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000c}') {
                            if pending_space.is_none() {
                                pending_space = Some(i);
                            }
                        } else {
                            if let Some(space_node) = pending_space.take() {
                                if !line_start {
                                    if content.is_empty() && space_node != i {
                                        pieces.push(Piece::Space { node: space_node });
                                    } else {
                                        content.push(' ');
                                    }
                                }
                            }
                            content.push(c);
                            line_start = false;
                        }
                    }
                }
                if !content.is_empty() {
                    let content = match t.transform.as_str() {
                        "uppercase" => content.to_uppercase(),
                        "lowercase" => content.to_lowercase(),
                        _ => content,
                    };
                    pieces.push(Piece::Text { node: i, content });
                }
            }
            if i != source || !indices.is_empty() {
                stack.extend(n.children.iter().rev());
            }
        }
        let mut source_parts = Vec::new();
        for (idx, piece) in pieces.iter().enumerate() {
            match piece {
                Piece::Space { node } => {
                    let n = &self.nodes[*node];
                    let t = &n.visual.text;
                    let props = [
                        StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(&t.family))),
                        StyleProperty::FontSize(t.size),
                        StyleProperty::FontWeight(FontWeight::new(t.weight)),
                        StyleProperty::FontStyle(t.font_style()),
                        StyleProperty::Brush(Rgb(t.color[0], t.color[1], t.color[2], 0, 0)),
                        StyleProperty::LineHeight(self.line_heights[*node]),
                        StyleProperty::LetterSpacing(t.spacing),
                        StyleProperty::OverflowWrap(t.overflow_wrap),
                        StyleProperty::WordBreak(t.word_break),
                    ];
                    builder.push_style_modification_span(&props);
                    builder.push_text(" ");
                    source_parts.push((" ".into(), n.href.to_string()));
                    builder.pop_style_span();
                }
                Piece::Br { node } => {
                    let n = &self.nodes[*node];
                    let t = &n.visual.text;
                    let props = [
                        StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(&t.family))),
                        StyleProperty::FontSize(t.size),
                        StyleProperty::FontWeight(FontWeight::new(t.weight)),
                        StyleProperty::FontStyle(t.font_style()),
                        StyleProperty::Brush(Rgb(0, 0, 0, 0, *node as u32 + 1)),
                        StyleProperty::LineHeight(self.line_heights[*node]),
                    ];
                    builder.push_style_modification_span(&props);
                    builder.push_text("\u{200B}");
                    builder.pop_style_span();
                    if idx + 1 < pieces.len() {
                        builder.push_text("\n");
                        source_parts.push(("\n".into(), String::new()));
                    }
                }
                Piece::Text { node, content } => {
                    let n = &self.nodes[*node];
                    let t = &n.visual.text;
                    let props = [
                        StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(&t.family))),
                        StyleProperty::FontSize(t.size),
                        StyleProperty::FontWeight(FontWeight::new(t.weight)),
                        StyleProperty::FontStyle(t.font_style()),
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
                            *node as u32 + 1,
                        )),
                        StyleProperty::LineHeight(self.line_heights[*node]),
                        StyleProperty::LetterSpacing(t.spacing),
                        StyleProperty::Underline(t.underline),
                        StyleProperty::Strikethrough(t.strike),
                        StyleProperty::OverflowWrap(t.overflow_wrap),
                        StyleProperty::WordBreak(t.word_break),
                    ];
                    builder.push_style_modification_span(&props);
                    builder.push_text(content);
                    source_parts.push((content.clone(), n.href.to_string()));
                    builder.pop_style_span();
                }
            }
        }
        let (layout, _) = builder.build();
        // A menulist keeps the width of its longest option when selection changes.
        let labels = self.nodes[source].select_labels;
        let intrinsic_width = if labels.is_empty() {
            0.0
        } else {
            let mut measure = renderer.lcx.tree_builder(&mut renderer.fcx, scale, true, &root);
            measure.set_white_space_mode(WhiteSpaceCollapse::Preserve);
            measure.push_text(labels);
            let (mut measured, _) = measure.build();
            measured.break_all_lines(None);
            measured.width() / scale
        }
        .max(self.nodes[source].control_width);
        let index = self.texts.len();
        let control_rows = if self.nodes[source].foreign {
            0.0
        } else {
            match self.nodes[source].tag {
                "input" => 1.0,
                "textarea" => 2.0,
                "select" if self.nodes[source].menu_select => 1.0,
                _ => 0.0,
            }
        };
        let line_height = match self.line_heights[source] {
            LineHeight::Absolute(value) => value,
            LineHeight::FontSizeRelative(value) | LineHeight::MetricsRelative(value) => {
                value * base.size
            }
        };
        self.texts.push(TextBox {
            source_parts,
            layout,
            nowrap: self.nodes[source].tag == "input"
                || self.nodes[source].menu_select
                || base.text_wrap_nowrap
                || matches!(base.whitespace.as_str(), "nowrap" | "pre"),
            intrinsic_width,
            intrinsic_height: control_rows * line_height,
            align: base.align,
            scale,
        });
        index
    }
    fn anonymous(
        &mut self,
        renderer: &mut Renderer,
        source: usize,
        indices: &[usize],
        scale: f32,
    ) -> usize {
        let text = self.text_box(renderer, source, indices, scale);
        let index = self.items.len();
        self.items.push(Item {
            style: Style {
                display: Display::Block,
                ..Default::default()
            },
            source,
            text: Some(text),
            text_sources: indices.to_vec(),
            anonymous: true,
            ..Default::default()
        });
        index
    }
    // Only the box tree is flattened: original DOM Nodes still own their
    // computed inheritance, source indices and frame boundaries. Snapshot
    // limits (65536nodes/depth256) also bound this traversal.
    fn box_children(&self, source: usize) -> Vec<usize> {
        let mut children = Vec::new();
        let mut pending: Vec<_> = self.nodes[source].children.iter().rev().copied().collect();
        while let Some(child) = pending.pop() {
            if self.nodes[child].contents && self.nodes[child].kind == 0 {
                pending.extend(self.nodes[child].children.iter().rev().copied());
            } else {
                children.push(child);
            }
        }
        children
    }
    fn has_flow_block(&self, source: usize) -> bool {
        let mut pending = vec![source];
        while let Some(i) = pending.pop() {
            let n = &self.nodes[i];
            if n.style.display == Display::None
                || n.kind != 0
                || n.atomic_inline
                || n.style.position == Position::Absolute
            {
                continue;
            }
            if !n.inline && !n.contents {
                return true;
            }
            pending.extend_from_slice(&n.children);
        }
        false
    }
    fn flow_children(&mut self, source: usize) -> Vec<usize> {
        if self.nodes[source].style.display != Display::Block {
            return self.box_children(source);
        }
        let mut children = Vec::new();
        let mut pending: Vec<_> = self.box_children(source).into_iter().rev().collect();
        while let Some(i) = pending.pop() {
            if self.nodes[i].inline && !self.nodes[i].atomic_inline && self.has_flow_block(i) {
                self.split_inline[i] = true;
                pending.extend(self.box_children(i).into_iter().rev());
            } else {
                children.push(i);
            }
        }
        children
    }
    fn flow_translate(&self, source: usize, ancestor: usize) -> f32 {
        if source == ancestor {
            return 0.0;
        }
        let mut x = 0.0;
        let mut parent = self.nodes[source].parent;
        while let Some(i) = parent.filter(|i| *i != ancestor) {
            if self.split_inline[i] {
                x += self.nodes[i].translate_x;
            }
            parent = self.nodes[i].parent;
        }
        x
    }
    fn flow_relative_inset(&self, source: usize, ancestor: usize, basis_w: f32, basis_h: f32) -> (f32, f32) {
        if source == ancestor {
            return (0.0, 0.0);
        }
        let mut dx = 0.0;
        let mut dy = 0.0;
        let mut parent = self.nodes[source].parent;
        while let Some(i) = parent.filter(|i| *i != ancestor) {
            if self.split_inline[i]
                && self.nodes[i].positioned
                && self.nodes[i].style.position == Position::Relative
            {
                let inset = &self.nodes[i].style.inset;
                if !inset.left.is_auto() {
                    dx += inset.left.resolve_or_zero(Some(basis_w), |h, b| self.calculations.resolve(h, b));
                } else if !inset.right.is_auto() {
                    dx -= inset.right.resolve_or_zero(Some(basis_w), |h, b| self.calculations.resolve(h, b));
                }
                if !inset.top.is_auto() {
                    dy += inset.top.resolve_or_zero(Some(basis_h), |h, b| self.calculations.resolve(h, b));
                } else if !inset.bottom.is_auto() {
                    dy -= inset.bottom.resolve_or_zero(Some(basis_h), |h, b| self.calculations.resolve(h, b));
                }
            }
            parent = self.nodes[i].parent;
        }
        (dx, dy)
    }
    fn is_whitespace_only_inline(&self, indices: &[usize]) -> bool {
        let mut stack: Vec<usize> = indices.to_vec();
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if !n.foreign && n.tag == "br" {
                return false;
            }
            if n.kind == 1 && !n.text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000c}')) {
                return false;
            }
            if n.kind == 0 && !n.text.is_empty() {
                return false;
            }
            stack.extend_from_slice(&n.children);
        }
        true
    }
    fn flush_inline_run(
        &mut self,
        renderer: &mut Renderer,
        parent: usize,
        run: &[usize],
        mut clear_side: ClearSide,
        scale: f32,
        depth: usize,
        out_children: &mut Vec<usize>,
    ) {
        if run.is_empty() {
            return;
        }
        if !run.iter().any(|c| self.nodes[*c].atomic_inline) {
            let anon = self.anonymous(renderer, parent, run, scale);
            self.items[anon].clear_side = clear_side;
            out_children.push(anon);
            return;
        }
        // Split into lines at top-level <br> so lines containing atomic inline
        // boxes (inline-block/inline-flex/inline-grid) lay out horizontally while
        // surrounding pure-inline lines stay combined in Parley text boxes.
        let mut segments: Vec<(Vec<usize>, Option<usize>)> = Vec::new();
        let mut cur = Vec::new();
        for &c in run {
            if !self.nodes[c].foreign && self.nodes[c].tag == "br" {
                segments.push((std::mem::take(&mut cur), Some(c)));
            } else {
                cur.push(c);
            }
        }
        if !cur.is_empty() {
            segments.push((cur, None));
        }
        let mut pure_buf: Vec<usize> = Vec::new();
        let emit_pure = |this: &mut Self,
                         renderer: &mut Renderer,
                         buf: &mut Vec<usize>,
                         clr: &mut ClearSide,
                         out: &mut Vec<usize>| {
            if !buf.is_empty() {
                let anon = this.anonymous(renderer, parent, buf, scale);
                this.items[anon].clear_side = *clr;
                *clr = ClearSide::None;
                out.push(anon);
                buf.clear();
            }
        };
        for (seg, br) in segments {
            if seg.iter().any(|c| self.nodes[*c].atomic_inline) {
                emit_pure(self, renderer, &mut pure_buf, &mut clear_side, out_children);
                let mut row_children = Vec::new();
                let mut text_run = Vec::new();
                for c in seg {
                    if self.nodes[c].atomic_inline {
                        if !text_run.is_empty() {
                            if !(row_children.is_empty() && self.is_whitespace_only_inline(&text_run)) {
                                row_children.push(self.anonymous(renderer, parent, &text_run, scale));
                            }
                            text_run.clear();
                        }
                        let child = self.build(renderer, c, scale, depth + 1);
                        // Inline-level auto horizontal margins compute to 0 (CSS 2.1 §10.3.9).
                        if self.items[child].style.margin.left.is_auto() {
                            self.items[child].style.margin.left = LengthPercentageAuto::length(0.0);
                        }
                        if self.items[child].style.margin.right.is_auto() {
                            self.items[child].style.margin.right = LengthPercentageAuto::length(0.0);
                        }
                        row_children.push(child);
                    } else {
                        text_run.push(c);
                    }
                }
                if !text_run.is_empty() && !self.is_whitespace_only_inline(&text_run) {
                    row_children.push(self.anonymous(renderer, parent, &text_run, scale));
                }
                let row_idx = self.items.len();
                self.items.push(Item {
                    style: Style {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: Some("flex-start".parse().unwrap()),
                        ..Default::default()
                    },
                    source: parent,
                    anonymous: true,
                    clear_side,
                    children: row_children,
                    ..Default::default()
                });
                clear_side = ClearSide::None;
                out_children.push(row_idx);
                if let Some(br_node) = br {
                    // The <br> ends the inline-block row; if it also clears floats,
                    // carry clearance to the following line.
                    if self.nodes[br_node].clear_side != ClearSide::None {
                        clear_side = self.nodes[br_node].clear_side;
                    }
                }
            } else {
                pure_buf.extend(seg);
                if let Some(br_node) = br {
                    pure_buf.push(br_node);
                    if self.nodes[br_node].clear_side != ClearSide::None {
                        emit_pure(self, renderer, &mut pure_buf, &mut clear_side, out_children);
                        clear_side = self.nodes[br_node].clear_side;
                    }
                }
            }
        }
        emit_pure(self, renderer, &mut pure_buf, &mut clear_side, out_children);
    }
    fn build(&mut self, renderer: &mut Renderer, i: usize, scale: f32, depth: usize) -> usize {
        // DOM snapshot already enforces depth <=256.
        assert!(depth <= 256);
        let children = self.flow_children(i);
        let n = &self.nodes[i];
        let mut item = Item {
            source: i,
            style: n.style.clone(),
            contain_block: n.contain_block,
            ..Default::default()
        };
        let inline_context = item.style.display == Display::Block;
        let only_inline = children.iter().all(|c| {
            self.nodes[*c].inline
                && self.nodes[*c].style.position != Position::Absolute
                && !self.nodes[*c].fixed
                && self.nodes[*c].float_side == FloatSide::None
        }) && !children.is_empty();
        if matches!(n.kind, 2 | 3) {
            // SVG and raster images are replaced boxes with no layout children.
        } else if n.kind == 1
            || only_inline && inline_context
            || !n.text.is_empty()
            || (!n.foreign && matches!(n.tag, "input" | "textarea")) || n.menu_select
        {
            item.text = Some(self.text_box(renderer, i, &children, scale));
            item.text_sources = children;
        } else {
            let mut run: Vec<usize> = Vec::new();
            let mut text_item_run: Vec<usize> = Vec::new();
            let mut pending_clear = ClearSide::None;
            for c in children {
                let (is_inline_level, c_atomic, c_is_text, br_clear) = {
                    let cn = &self.nodes[c];
                    let inline_level = inline_context
                        && (cn.inline || cn.atomic_inline)
                        && cn.style.position != Position::Absolute
                        && !cn.fixed
                        && cn.float_side == FloatSide::None;
                    let clr = if !cn.foreign && cn.tag == "br" {
                        cn.clear_side
                    } else {
                        ClearSide::None
                    };
                    (inline_level, cn.atomic_inline, cn.kind == 1, clr)
                };
                if !inline_context && c_is_text {
                    text_item_run.push(c);
                    continue;
                }
                if !text_item_run.is_empty() {
                    item.children
                        .push(self.anonymous(renderer, i, &text_item_run, scale));
                    text_item_run.clear();
                }
                if is_inline_level {
                    if run.first().is_some_and(|first| {
                        !c_atomic
                            && !self.nodes[*first].atomic_inline
                            && self.flow_translate(*first, i) != self.flow_translate(c, i)
                    }) {
                        self.flush_inline_run(
                            renderer,
                            i,
                            &run,
                            pending_clear,
                            scale,
                            depth,
                            &mut item.children,
                        );
                        run.clear();
                        pending_clear = ClearSide::None;
                    }
                    run.push(c);
                    if br_clear != ClearSide::None {
                        self.flush_inline_run(
                            renderer,
                            i,
                            &run,
                            pending_clear,
                            scale,
                            depth,
                            &mut item.children,
                        );
                        run.clear();
                        pending_clear = br_clear;
                    }
                    continue;
                }
                if !text_item_run.is_empty() {
                item.children
                    .push(self.anonymous(renderer, i, &text_item_run, scale));
            }
            if !run.is_empty() {
                    self.flush_inline_run(
                        renderer,
                        i,
                        &run,
                        pending_clear,
                        scale,
                        depth,
                        &mut item.children,
                    );
                    run.clear();
                    pending_clear = ClearSide::None;
                }
                let child = self.build(renderer, c, scale, depth + 1);
                if self.nodes[c].fixed {
                    self.fixed.push(child);
                } else if self.nodes[c].icb_absolute {
                    self.icb.push(child);
                } else {
                    item.children.push(child);
                }
            }
            if !text_item_run.is_empty() {
                item.children
                    .push(self.anonymous(renderer, i, &text_item_run, scale));
            }
            if !run.is_empty() {
                self.flush_inline_run(
                    renderer,
                    i,
                    &run,
                    pending_clear,
                    scale,
                    depth,
                    &mut item.children,
                );
            }
            // A synthetic root stretches to the viewport but keeps content
            // height automatic, so full-page captures include overflowing flow.
            if i == 0 {
                item.style.size.width = Dimension::percent(1.0);
            }
        }
        let index = self.items.len();
        self.items.push(item);
        index
    }
    fn layout_floats(&mut self, item_idx: usize, parent_is_flex_or_grid: bool) -> f32 {
        let old_height = self.items[item_idx].layout.size.height;
        let is_flex_or_grid = matches!(
            self.items[item_idx].style.display,
            Display::Flex | Display::Grid
        );
        let child_ids: Vec<usize> = self.items[item_idx].children.clone();
        let mut child_deltas = Vec::with_capacity(child_ids.len());
        let mut any_child_delta = false;
        for &c in &child_ids {
            let d = self.layout_floats(c, is_flex_or_grid);
            if d.abs() > 0.001 {
                any_child_delta = true;
            }
            child_deltas.push(d);
        }
        let is_block = matches!(
            self.items[item_idx].style.display,
            Display::Block | Display::FlowRoot
        );
        let has_float = is_block
            && child_ids.iter().any(|&c| {
                let it = &self.items[c];
                !it.anonymous
                    && it.style.display != Display::None
                    && it.style.position != Position::Absolute
                    && self.nodes[it.source].float_side != FloatSide::None
            });
        if has_float {
            #[derive(Clone, Copy)]
            struct PlacedFloat {
                side: FloatSide,
                left: f32,
                right: f32,
                top: f32,
                bottom: f32,
            }
            let l = self.items[item_idx].layout;
            let source = self.items[item_idx].source;
            let node = &self.nodes[source];
            let pad_left = l.border.left + l.padding.left;
            let pad_top = l.border.top + l.padding.top;
            let pad_right = l.border.right + l.padding.right;
            let pad_bottom = l.border.bottom + l.padding.bottom;
            let content_w = (l.size.width - pad_left - pad_right).max(0.0);
            let content_h_est = (l.size.height - pad_top - pad_bottom).max(0.0);
            let style = self.items[item_idx].style.clone();
            let is_bfc = style.overflow.x != Overflow::Visible
                || style.overflow.y != Overflow::Visible
                || style.display == Display::FlowRoot
                || node.atomic_inline
                || node.float_side != FloatSide::None
                || style.position == Position::Absolute
                || parent_is_flex_or_grid
                || node.tag == "html";

            let mut floats: Vec<PlacedFloat> = Vec::new();
            let mut flow_y: f32 = 0.0;
            let mut float_base_y: f32 = 0.0;
            let mut prev_margin_bottom: f32 = 0.0;
            let mut has_prev_block = false;
            let mut last_float_top: f32 = 0.0;

            let clear_bottom = |clear: ClearSide, floats: &[PlacedFloat]| -> f32 {
                floats
                    .iter()
                    .filter(|f| {
                        (clear == ClearSide::Both)
                            || (clear == ClearSide::Left && f.side == FloatSide::Left)
                            || (clear == ClearSide::Right && f.side == FloatSide::Right)
                    })
                    .map(|f| f.bottom)
                    .fold(0.0_f32, f32::max)
            };

            for &c in &child_ids {
                let c_style = self.items[c].style.clone();
                if c_style.display == Display::None || c_style.position == Position::Absolute {
                    continue;
                }
                let c_anon = self.items[c].anonymous;
                let c_src = self.items[c].source;
                let float_side = if c_anon {
                    FloatSide::None
                } else {
                    self.nodes[c_src].float_side
                };
                let clear_side = if c_anon {
                    self.items[c].clear_side
                } else {
                    self.nodes[c_src].clear_side
                };
                let mt = c_style
                    .margin
                    .top
                    .resolve_or_zero(Some(content_w), |h, b| self.calculations.resolve(h, b));
                let mr = c_style
                    .margin
                    .right
                    .resolve_or_zero(Some(content_w), |h, b| self.calculations.resolve(h, b));
                let mb = c_style
                    .margin
                    .bottom
                    .resolve_or_zero(Some(content_w), |h, b| self.calculations.resolve(h, b));
                let ml = c_style
                    .margin
                    .left
                    .resolve_or_zero(Some(content_w), |h, b| self.calculations.resolve(h, b));
                let bw = self.items[c].layout.size.width;
                let bh = self.items[c].layout.size.height;
                if c_anon
                    && self.items[c].text.is_some()
                    && bh == 0.0
                    && clear_side == ClearSide::None
                {
                    continue;
                }

                if float_side != FloatSide::None {
                    let mw = bw + ml + mr;
                    let mh = bh + mt + mb;
                    let mut y = float_base_y
                        .max(last_float_top)
                        .max(clear_bottom(clear_side, &floats));
                    let x_margin = loop {
                        let mut left_edge = 0.0_f32;
                        let mut right_edge = content_w;
                        let mut any_overlap = false;
                        let mut next_y = f32::INFINITY;
                        for f in &floats {
                            let overlaps = f.bottom > y
                                && if mh > 0.0 {
                                    f.top < y + mh
                                } else {
                                    f.top <= y
                                };
                            if overlaps {
                                any_overlap = true;
                                if f.side == FloatSide::Left {
                                    left_edge = left_edge.max(f.right);
                                } else {
                                    right_edge = right_edge.min(f.left);
                                }
                                if f.bottom > y {
                                    next_y = next_y.min(f.bottom);
                                }
                            }
                        }
                        if !any_overlap || (right_edge - left_edge + 0.01 >= mw) {
                            break if float_side == FloatSide::Left {
                                left_edge
                            } else {
                                right_edge - mw
                            };
                        }
                        if !next_y.is_finite() {
                            break if float_side == FloatSide::Left {
                                0.0
                            } else {
                                content_w - mw
                            };
                        }
                        y = next_y;
                    };
                    let (rel_x, rel_y) =
                        self.flow_relative_inset(c_src, source, content_w, content_h_est);
                    self.items[c].layout.location.x = pad_left + x_margin + ml + rel_x;
                    self.items[c].layout.location.y = pad_top + y + mt + rel_y;
                    last_float_top = last_float_top.max(y);
                    floats.push(PlacedFloat {
                        side: float_side,
                        left: x_margin,
                        right: x_margin + mw,
                        top: y,
                        bottom: y + mh,
                    });
                } else {
                    let collapsed = if has_prev_block {
                        if prev_margin_bottom >= 0.0 && mt >= 0.0 {
                            prev_margin_bottom.max(mt)
                        } else if prev_margin_bottom <= 0.0 && mt <= 0.0 {
                            prev_margin_bottom.min(mt)
                        } else {
                            prev_margin_bottom + mt
                        }
                    } else {
                        mt
                    };
                    let mut y = flow_y + collapsed;
                    if clear_side != ClearSide::None {
                        let cy = clear_bottom(clear_side, &floats);
                        if cy > y {
                            y = cy;
                        }
                    }
                    self.items[c].layout.location.y = pad_top + y;
                    flow_y = y + bh;
                    prev_margin_bottom = mb;
                    has_prev_block = true;
                    // Floats appearing right after inline text share its line;
                    // floats after a block start below the block's margin box.
                    if c_anon && self.items[c].text.is_some() {
                        float_base_y = y;
                    } else {
                        float_base_y = flow_y + prev_margin_bottom;
                    }
                }
            }

            let normal_bottom = flow_y
                + if is_bfc || pad_bottom > 0.0 {
                    prev_margin_bottom
                } else {
                    0.0
                };
            let float_bottom = if is_bfc {
                floats.iter().map(|f| f.bottom).fold(0.0_f32, f32::max)
            } else {
                0.0
            };
            let new_content_h = normal_bottom.max(float_bottom);
            if style.size.height.is_auto() {
                let mut new_h = pad_top + new_content_h + pad_bottom;
                if let Some(min_h) = style
                    .min_size
                    .height
                    .maybe_resolve(None, |h, b| self.calculations.resolve(h, b))
                {
                    let min_outer = if style.box_sizing == BoxSizing::BorderBox {
                        min_h
                    } else {
                        min_h + pad_top + pad_bottom
                    };
                    new_h = new_h.max(min_outer);
                }
                if let Some(max_h) = style
                    .max_size
                    .height
                    .maybe_resolve(None, |h, b| self.calculations.resolve(h, b))
                {
                    let max_outer = if style.box_sizing == BoxSizing::BorderBox {
                        max_h
                    } else {
                        max_h + pad_top + pad_bottom
                    };
                    new_h = new_h.min(max_outer);
                }
                self.items[item_idx].layout.size.height = new_h;
                self.items[item_idx].layout.scrollable_overflow_rect.bottom =
                    new_content_h + l.padding.top + l.padding.bottom;
            }
        } else if any_child_delta {
            if is_block {
                let mut cum_dy = 0.0_f32;
                for (&c, &d) in child_ids.iter().zip(&child_deltas) {
                    if self.items[c].style.display == Display::None
                        || self.items[c].style.position == Position::Absolute
                    {
                        continue;
                    }
                    self.items[c].layout.location.y += cum_dy;
                    cum_dy += d;
                }
                if self.items[item_idx].style.size.height.is_auto() {
                    self.items[item_idx].layout.size.height =
                        (self.items[item_idx].layout.size.height + cum_dy).max(0.0);
                    self.items[item_idx].layout.scrollable_overflow_rect.bottom =
                        (self.items[item_idx].layout.scrollable_overflow_rect.bottom + cum_dy)
                            .max(0.0);
                }
            } else if self.items[item_idx].style.display == Display::Flex
                && matches!(
                    self.items[item_idx].style.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                )
                && self.items[item_idx].style.size.height.is_auto()
            {
                let l = self.items[item_idx].layout;
                let pad_bottom = l.border.bottom + l.padding.bottom;
                let mut max_bottom = l.border.top + l.padding.top;
                for &c in &child_ids {
                    if self.items[c].style.display == Display::None
                        || self.items[c].style.position == Position::Absolute
                    {
                        continue;
                    }
                    let cl = self.items[c].layout;
                    max_bottom = max_bottom.max(cl.location.y + cl.size.height + cl.margin.bottom);
                }
                self.items[item_idx].layout.size.height = max_bottom + pad_bottom;
            }
        }
        self.items[item_idx].layout.size.height - old_height
    }
    fn compute(
        &mut self,
        renderer: &mut Renderer,
        viewport: Size<f32>,
        scale: f32,
    ) -> (usize, u32) {
        let mut normal_heights = HashMap::new();
        self.line_heights = self.nodes.iter().map(|node| {
            let text = &node.visual.text;
            match text.line_height {
                LineHeight::MetricsRelative(_) => {
                    let key = (text.family.as_str(), text.size.to_bits(), text.weight.to_bits(), text.italic);
                    *normal_heights.entry(key).or_insert_with(|| text.resolve_normal_line_height(renderer))
                }
                explicit => explicit,
            }
        }).collect();
        let root = self.build(renderer, 0, scale, 0);
        if !self.icb.is_empty() {
            // Absolutely positioned boxes with no positioned ancestor resolve
            // insets and percentages against the initial containing block (viewport)
            // while still scrolling with the document.
            let index = self.items.len();
            self.items.push(Item {
                style: Style {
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
                anonymous: true,
                children: std::mem::take(&mut self.icb),
                ..Default::default()
            });
            self.items[root].children.push(index);
        }
        if !self.fixed.is_empty() {
            // Fixed descendants use the viewport as their containing block,
            // even when the document is taller than the viewport.
            let index = self.items.len();
            self.items.push(Item {
                style: Style {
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
                    overflow: Point {
                        x: Overflow::Hidden,
                        y: Overflow::Hidden,
                    },
                    ..Default::default()
                },
                anonymous: true,
                children: std::mem::take(&mut self.fixed),
                ..Default::default()
            });
            self.items[root].children.push(index);
        }
        layout::compute(
            &mut self.items,
            &mut self.texts,
            &self.calculations,
            root,
            viewport,
            scale,
        );
        if self.nodes.iter().any(|n| n.float_side != FloatSide::None) {
            self.layout_floats(root, false);
        }
        let mut max_bottom = self.items[root].layout.size.height;
        let mut stack = vec![(root, 0.0, 0.0)];
        while let Some((i, px, py)) = stack.pop() {
            let item = &self.items[i];
            let x = px + item.layout.location.x;
            let y = py + item.layout.location.y;
            if !(item.anonymous && item.source == 0) {
                max_bottom = max_bottom.max(y + item.layout.size.height);
            }
            // A child document scrolls inside its owner; its overflowing flow
            // cannot enlarge the outer document's full-page capture.
            if self.nodes[item.source].kind == 4 {
                continue;
            }
            for c in &item.children {
                stack.push((*c, x, y));
            }
        }
        (root, max_bottom.ceil().max(1.0) as u32)
    }
    fn paint(&mut self, renderer: &mut Renderer, root: usize, pixmap: &mut Pixmap, scale: f32) {
        self.paint_scrolled(renderer, root, pixmap, scale, 0.0, 0.0);
    }
    fn placements(
        &self,
        root: usize,
        scale: f32,
        scroll_x: f32,
        scroll_y: f32,
        bounds: Rect,
    ) -> Vec<Placement> {
        let mut out = Vec::new();
        let mut stack = vec![(root, -scroll_x * scale, -scroll_y * scale, bounds)];
        while let Some((i, px, py, clip)) = stack.pop() {
            let item = &self.items[i];
            let l = &item.layout;
            let node = &self.nodes[item.source];
            if node.style.display == Display::None || (node.kind == 4 && !node.visual.visible) {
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
            out.push(Placement {
                item: i,
                x,
                y,
                w,
                h,
                clip,
            });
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
                for child in item.children.iter().copied().rev() {
                    let child_item = &self.items[child];
                    let source = if child_item.anonymous {
                        child_item
                            .text_sources
                            .first()
                            .copied()
                            .unwrap_or(child_item.source)
                    } else {
                        child_item.source
                    };
                    let inline_x = self.flow_translate(source, item.source) * scale;
                    let child_node = &self.nodes[child_item.source];
                    let frame_fixed =
                        child_node.frame_fixed && child_node.frame_root == Some(item.source);
                    stack.push((
                        child,
                        x - if frame_fixed {
                            0.0
                        } else {
                            node.scroll_x * scale
                        } + inline_x,
                        y - if frame_fixed {
                            0.0
                        } else {
                            node.scroll_y * scale
                        },
                        child_clip,
                    ));
                }
            }
        }
        // Positioned z-index contexts participate in their nearest ancestor
        // context, even through ordinary wrappers. Preserve document order for
        // ties and keep each nested context atomic.
        let mut source_order = vec![usize::MAX; self.nodes.len()];
        for (order, p) in out.iter().enumerate() {
            let item = &self.items[p.item];
            if !item.anonymous { source_order[item.source] = source_order[item.source].min(order); }
        }
        let is_context = |source: usize| {
            let n = &self.nodes[source];
            n.fixed || (n.visual.z.is_some() && (n.positioned || n.parent.is_some_and(|p|
                matches!(self.nodes[p].style.display, Display::Flex | Display::Grid))))
        };
        let mut keyed: Vec<_> = out.into_iter().enumerate().map(|(order, p)| {
            let item = &self.items[p.item];
            let mut ancestors = Vec::new();
            let self_ctx = !item.anonymous && is_context(item.source);
            let self_pos = !item.anonymous && self.nodes[item.source].positioned;
            // CSS 2.1 Appendix E: a positioned box with z-index:auto acts as a
            // pseudo-stacking-context for its in-flow descendants, while positioned
            // and stacking-context descendants escape it to the nearest real context.
            let mut need_pseudo = !self_ctx && !self_pos;
            let mut parent = if item.anonymous {
                Some(item.source)
            } else {
                self.nodes[item.source].parent
            };
            while let Some(source) = parent {
                if is_context(source) && source_order[source] != usize::MAX {
                    let z = self.nodes[source].visual.z.unwrap_or(0);
                    let layer: u8 = if z < 0 { 0 } else { 1 };
                    ancestors.push((z, layer, source, source_order[source]));
                    need_pseudo = false;
                } else if need_pseudo
                    && self.nodes[source].positioned
                    && source_order[source] != usize::MAX
                {
                    ancestors.push((0, 1, source, source_order[source]));
                    need_pseudo = false;
                }
                parent = self.nodes[source].parent;
            }
            ancestors.reverse();
            let (z, layer): (i32, u8) = if self_ctx {
                let z = self.nodes[item.source].visual.z.unwrap_or(0);
                (z, if z < 0 { 0 } else { 1 })
            } else if self_pos {
                (0, 1)
            } else {
                (0, 0)
            };
            let dom_source = if item.anonymous {
                item.text_sources.first().copied().unwrap_or(item.source)
            } else {
                item.source
            };
            ancestors.push((z, layer, dom_source, order));
            (ancestors, p)
        }).collect();
        keyed.sort_by(|a, b| match (a.1.item == root, b.1.item == root) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.0.cmp(&b.0),
        });
        keyed.into_iter().map(|(_, p)| p).collect()
    }
    fn canvas_placement(&self, p: Placement, bounds: Rect) -> Placement {
        let item = &self.items[p.item];
        if item.source == 0 && !item.anonymous && self.nodes[0].tag == "document" {
            Placement {
                x: bounds.left(),
                y: bounds.top(),
                w: bounds.width(),
                h: bounds.height(),
                clip: bounds,
                ..p
            }
        } else {
            p
        }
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
        let placements = self.placements(root, scale, scroll_x, scroll_y, bounds);
        self.prepare_paint_areas(&placements, scale);
        for p in placements {
            let p = self.canvas_placement(p, bounds);
            self.paint_placement(renderer, p, pixmap, bounds, scale, true, true, false);
        }
    }
    fn prepare_paint_areas(&mut self, placements: &[Placement], scale: f32) {
        if !self.nodes.iter().any(|n| n.text_background.is_some()) {
            return;
        }
        self.paint_areas.fill(None);
        for p in placements {
            let item = &self.items[p.item];
            if !item.anonymous {
                self.paint_areas[item.source] = Rect::from_xywh(p.x, p.y, p.w, p.h);
            }
        }
        // An inline background owns the union of its shaped fragments, not
        // its siblings' text box. Atomic inline boxes use their real CSS box.
        let mut fragments = vec![None; self.nodes.len()];
        for p in placements {
            let item = &self.items[p.item];
            let Some(t) = item.text else { continue };
            let l = &item.layout;
            let text = &mut self.texts[t];
            let cw = (p.w
                - (l.padding.left + l.padding.right + l.border.left + l.border.right) * scale)
                .max(0.0);
            text.layout
                .break_all_lines(if text.nowrap { None } else { Some(cw + 0.01) });
            text.layout.align(text.align, AlignmentOptions::default());
            for line in text.layout.lines() {
                for run in line.items() {
                    let PositionedLayoutItem::GlyphRun(gr) = run else {
                        continue;
                    };
                    let Some(source) = gr.style().brush.4.checked_sub(1) else {
                        continue;
                    };
                    let Some(owner) = self.nodes[source as usize].text_background else {
                        continue;
                    };
                    if self.paint_areas[owner].is_some() {
                        continue;
                    }
                    let m = gr.run().metrics();
                    if let Some(area) = Rect::from_xywh(
                        p.x + (l.padding.left + l.border.left) * scale + gr.offset(),
                        p.y + (l.padding.top + l.border.top) * scale + gr.baseline() - m.ascent,
                        gr.advance(),
                        m.ascent + m.descent,
                    ) {
                        fragments[owner] = Some(union_rect(fragments[owner], area));
                    }
                }
            }
        }
        for (area, fragment) in self.paint_areas.iter_mut().zip(fragments) {
            if area.is_none() {
                *area = fragment;
            }
        }
    }
    fn paint_placement(
        &mut self,
        renderer: &mut Renderer,
        p: Placement,
        pixmap: &mut Pixmap,
        bounds: Rect,
        scale: f32,
        draw_text: bool,
        print_background: bool,
        content_only: bool,
    ) {
        let item = &self.items[p.item];
        let l = &item.layout;
        let node = &self.nodes[item.source];
        let Placement {
            x, y, w, h, clip, ..
        } = p;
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
            if !content_only
                && !item.anonymous
                && Rect::from_xywh(x, y, w, h)
                    .and_then(|r| r.intersect(&clip))
                    .is_some()
            {
                let mut visual = node.visual.clone();
                if !print_background {
                    visual.background = [0; 4];
                    visual.gradient = None;
                }
                paint_box(pixmap, x, y, w, h, l.border, scale, &visual, mask.as_ref());
            }
            if node.select_indicator && w >= 18.0 * scale && h >= 10.0 * scale {
                let center = x + w - 9.0 * scale;
                let middle = y + h / 2.0;
                let mut arrow = PathBuilder::new();
                arrow.move_to(center - 3.0 * scale, middle - scale);
                arrow.line_to(center + 3.0 * scale, middle - scale);
                arrow.line_to(center, middle + 2.0 * scale);
                arrow.close();
                if let Some(arrow) = arrow.finish() {
                    let [r, g, b, a] = node.visual.text.color;
                    let mut paint = Paint::default();
                    paint.set_color_rgba8(r, g, b, (f32::from(a) * node.visual.opacity).round() as u8);
                    pixmap.fill_path(&arrow, &paint, FillRule::Winding, Transform::identity(), mask.as_ref());
                }
            }
            let text_clip = if node.menu_select {
                Rect::from_ltrb(
                    x + (l.border.left + l.padding.left) * scale,
                    y + l.border.top * scale,
                    x + w - (l.border.right + l.padding.right) * scale,
                    y + h - l.border.bottom * scale,
                ).and_then(|rect| rect.intersect(&clip))
            } else {
                Some(clip)
            };
            if let (Some(t), Some(text_clip)) = (item.text.filter(|_| draw_text), text_clip) {
                let menu_mask = (text_clip != clip)
                    .then(|| clip_mask(pixmap.width(), pixmap.height(), text_clip, bounds))
                    .flatten();
                let text = &mut self.texts[t];
                let cw = (w
                    - (l.padding.left + l.padding.right + l.border.left + l.border.right) * scale)
                    .max(0.0);
                text.layout
                    .break_all_lines(if text.nowrap { None } else { Some(cw + 0.01) });
                text.layout.align(text.align, AlignmentOptions::default());
                let ox = x + (l.padding.left + l.border.left) * scale;
                let oy = y + (l.padding.top + l.border.top) * scale;
                for line in text.layout.lines() {
                    for run in line.items() {
                        if let PositionedLayoutItem::GlyphRun(gr) = run {
                            let background = gr.style().brush.4.checked_sub(1).and_then(|source| {
                                let source = &self.nodes[source as usize];
                                if !source.visual.visible {
                                    return None;
                                }
                                if source.visual.opacity <= 0.0 {
                                    return None;
                                }
                                let owner = source.text_background?;
                                let area = self.paint_areas[owner]?;
                                let clip = area.intersect(&clip)?;
                                let visual = &self.nodes[owner].visual;
                                let paint = background_paint(visual, area, source.visual.opacity)?;
                                Some((paint, clip))
                            });
                            let background_mask = background.as_ref().and_then(|(_, clip)| {
                                clip_mask(pixmap.width(), pixmap.height(), *clip, bounds)
                            });
                            let background = background
                                .as_ref()
                                .filter(|(_, clip)| *clip == bounds || background_mask.is_some());
                            renderer.draw_glyph_run(
                                pixmap,
                                &gr,
                                ox,
                                oy,
                                menu_mask.as_ref().or(mask.as_ref()),
                                node.visual.opacity,
                                background.map(|(paint, _)| (paint, background_mask.as_ref())),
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
                let xml = svg::with_external_symbols(node.text, &node.svg_sprites);
                let xml = svg_with_inherited_color(&xml, node.visual.text.color);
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
            if node.kind == 3 && w > 0.0 && h > 0.0 {
                if let Some(image) = decode_bitmap(node.image) {
                    pixmap.draw_pixmap(
                        0,
                        0,
                        image.as_ref(),
                        &PixmapPaint {
                            opacity: node.visual.opacity,
                            ..Default::default()
                        },
                        Transform::from_row(
                            w / image.width() as f32,
                            0.0,
                            0.0,
                            h / image.height() as f32,
                            x,
                            y,
                        ),
                        mask.as_ref(),
                    );
                }
            }
        }
    }
}

// Decode only supported bitmap formats within the existing raster budget.
fn decode_bitmap(data: &[u8]) -> Option<Pixmap> {
    if data.len() >= 24 && data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes(data[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(data[20..24].try_into().ok()?);
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_RASTER_PIXELS {
            return None;
        }
        return Pixmap::decode_png(data).ok();
    }
    if !data.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut decoder = jpeg_decoder::Decoder::new(data);
    decoder.set_max_decoding_buffer_size((MAX_RASTER_PIXELS * 4) as usize);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let pixels = u64::from(info.width) * u64::from(info.height);
    if pixels == 0 || pixels > MAX_RASTER_PIXELS {
        return None;
    }
    if matches!(info.pixel_format, jpeg_decoder::PixelFormat::L16) {
        return None;
    }
    let bytes = decoder.decode().ok()?;
    let mut image = Pixmap::new(u32::from(info.width), u32::from(info.height))?;
    for (pixel, source) in image
        .data_mut()
        .chunks_exact_mut(4)
        .zip(bytes.chunks_exact(info.pixel_format.pixel_bytes()))
    {
        let rgb = match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => [source[0], source[1], source[2]],
            jpeg_decoder::PixelFormat::L8 => [source[0]; 3],
            jpeg_decoder::PixelFormat::L16 => return None,
            jpeg_decoder::PixelFormat::CMYK32 => {
                let c = source[0] as u16;
                let m = source[1] as u16;
                let y = source[2] as u16;
                let k = source[3] as u16;
                [
                    ((255 - c) * (255 - k) / 255) as u8,
                    ((255 - m) * (255 - k) / 255) as u8,
                    ((255 - y) * (255 - k) / 255) as u8,
                ]
            }
        };
        pixel.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    Some(image)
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
    content_x: f32,
    content_y: f32,
    content_width: f32,
    content_height: f32,
    css_line_height: f32,
}

impl Scene<'_> {
    fn rects(&mut self, root: usize, out: &mut [SceneRect]) {
        let mut stack = vec![(
            root,
            0.0_f32,
            0.0_f32,
            false,
            None::<(f32, f32)>,
            None::<(f32, f32)>,
            None::<usize>,
        )];
        let mut doc_scroll_w = self.items[root].layout.size.width;
        let mut doc_scroll_h = self.items[root].layout.size.height;
        let mut scroll_edges: Vec<(usize, usize)> = Vec::new();
        let mut order = 0;
        while let Some((i, px, py, fixed, clip_x, clip_y, parent_src)) = stack.pop() {
            let item_source = self.items[i].source;
            let item_anon = self.items[i].anonymous;
            let item_text = self.items[i].text;
            let l = self.items[i].layout;
            if self.nodes[item_source].style.display == Display::None {
                continue;
            }
            let node_fixed = self.nodes[item_source].fixed;
            let node_box_sizing = self.nodes[item_source].style.box_sizing;
            let node_overflow = self.nodes[item_source].style.overflow;
            let (px, py) = if node_fixed && !item_anon {
                (0.0, 0.0)
            } else {
                (px, py)
            };
            let fixed = fixed || node_fixed;
            let x = px + l.location.x;
            let y = py + l.location.y;
            if !item_anon {
                if let Some(ps) = parent_src {
                    scroll_edges.push((item_source, ps));
                }
                let client_width = (l.size.width - l.border.left - l.border.right).max(0.0);
                let client_height = (l.size.height - l.border.top - l.border.bottom).max(0.0);
                if !fixed && item_source != 0 {
                    let mut right = x + l.size.width;
                    let mut bottom = y + l.size.height;
                    if let Some((cl, cr)) = clip_x {
                        right = right.clamp(cl, cr);
                    }
                    if let Some((ct, cb)) = clip_y {
                        bottom = bottom.clamp(ct, cb);
                    }
                    if right > 0.0 && bottom > 0.0 {
                        doc_scroll_w = doc_scroll_w.max(right);
                        doc_scroll_h = doc_scroll_h.max(bottom);
                    }
                }
                out[item_source] = SceneRect {
                    x,
                    y,
                    width: l.size.width,
                    height: l.size.height,
                    client_width,
                    client_height,
                    // Taffy's reachable overflow already starts at the padding-box origin.
                    scroll_width: l.scrollable_overflow_rect.right.max(client_width),
                    scroll_height: l.scrollable_overflow_rect.bottom.max(client_height),
                    client_left: l.border.left,
                    client_top: l.border.top,
                    css_width: if node_box_sizing == BoxSizing::BorderBox {
                        l.size.width
                    } else {
                        (l.size.width
                            - l.border.left
                            - l.border.right
                            - l.padding.left
                            - l.padding.right)
                            .max(0.0)
                    },
                    css_height: if node_box_sizing == BoxSizing::BorderBox {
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
                        | if node_fixed { 16 } else { 0 }
                        | if node_overflow.x != Overflow::Visible {
                            4
                        } else {
                            0
                        }
                        | if node_overflow.y != Overflow::Visible {
                            8
                        } else {
                            0
                        },
                    order,
                    // ResizeObserver content coordinates start at the padding edge.
                    content_x: l.padding.left,
                    content_y: l.padding.top,
                    content_width: (client_width - l.padding.left - l.padding.right).max(0.0),
                    content_height: (client_height - l.padding.top - l.padding.bottom).max(0.0),
                    css_line_height: -1.0,
                };
                order += 1;
            }
            if let Some(t) = item_text {
                let cw = (l.size.width
                    - l.padding.left
                    - l.padding.right
                    - l.border.left
                    - l.border.right)
                    .max(0.0);
                let ox = x + l.padding.left + l.border.left;
                let oy = y + l.padding.top + l.border.top;
                let scale = self.texts[t].scale;
                let text = &mut self.texts[t];
                text.layout
                    .break_all_lines(if text.nowrap { None } else { Some((cw + 0.01) * scale) });
                text.layout.align(text.align, AlignmentOptions::default());
                let text_w = text.layout.width() / scale;
                let text_h = text.layout.height() / scale;
                if !item_anon {
                    out[item_source].scroll_width = out[item_source]
                        .scroll_width
                        .max(l.padding.left + text_w + l.padding.right);
                    out[item_source].scroll_height = out[item_source]
                        .scroll_height
                        .max(l.padding.top + text_h + l.padding.bottom);
                } else if let Some(ps) = parent_src {
                    if out[ps].flags & 1 != 0 {
                        let px0 = out[ps].x + out[ps].client_left;
                        let py0 = out[ps].y + out[ps].client_top;
                        out[ps].scroll_width = out[ps].scroll_width.max(ox + text_w - px0);
                        out[ps].scroll_height = out[ps].scroll_height.max(oy + text_h - py0);
                    }
                }
                if !self.items[i].text_sources.is_empty() {
                    let mut bounds: HashMap<usize, (f32, f32, f32, f32)> = HashMap::new();
                    for line in self.texts[t].layout.lines() {
                        let lm = line.metrics();
                        let line_top = oy + lm.block_min_coord / scale;
                        let line_bottom = oy + lm.block_max_coord / scale;
                        for run in line.items() {
                            let PositionedLayoutItem::GlyphRun(gr) = run else {
                                continue;
                            };
                            let Some(src) = gr.style().brush.4.checked_sub(1) else {
                                continue;
                            };
                            let src = src as usize;
                            let gx = ox + gr.offset() / scale;
                            let gw = if self.nodes[src].tag == "br" && !self.nodes[src].foreign {
                                0.0
                            } else {
                                gr.advance() / scale
                            };
                            let (fl, ft, fr, fb) = (gx, line_top, gx + gw, line_bottom);
                            let mut cur = Some(src);
                            while let Some(id) = cur {
                                if id == item_source {
                                    break;
                                }
                                if !self.nodes[id].contents || self.nodes[id].kind != 0 {
                                    bounds
                                        .entry(id)
                                        .and_modify(|b| {
                                            b.0 = b.0.min(fl);
                                            b.1 = b.1.min(ft);
                                            b.2 = b.2.max(fr);
                                            b.3 = b.3.max(fb);
                                        })
                                        .or_insert((fl, ft, fr, fb));
                                }
                                cur = self.nodes[id].parent;
                            }
                        }
                    }
                    let mut inline = self.items[i].text_sources.clone();
                    while let Some(source) = inline.pop() {
                        if !self.nodes[source].contents || self.nodes[source].kind != 0 {
                            if let Some(&(bl, bt, br, bb)) = bounds.get(&source) {
                                let w = if self.nodes[source].tag == "br" && !self.nodes[source].foreign {
                                    0.0
                                } else {
                                    (br - bl).max(0.0)
                                };
                                out[source] = SceneRect {
                                    x: bl,
                                    y: bt,
                                    width: w,
                                    height: (bb - bt).max(0.0),
                                    flags: 1 | if fixed { 2 } else { 0 },
                                    order,
                                    ..Default::default()
                                };
                            } else {
                                out[source] = SceneRect {
                                    x: ox,
                                    y: oy,
                                    width: 0.0,
                                    height: 0.0,
                                    flags: 1 | if fixed { 2 } else { 0 },
                                    order,
                                    ..Default::default()
                                };
                            }
                        }
                        inline.extend_from_slice(&self.nodes[source].children);
                    }
                }
                order += 1;
            }
            let child_clip_x = if item_source != 0 && node_overflow.x != Overflow::Visible {
                let pl = x + l.border.left;
                let pr = (x + l.size.width - l.border.right).max(pl);
                Some(match clip_x {
                    Some((cl, cr)) => {
                        let lo = cl.max(pl);
                        (lo, cr.min(pr).max(lo))
                    }
                    None => (pl, pr),
                })
            } else {
                clip_x
            };
            let child_clip_y = if item_source != 0 && node_overflow.y != Overflow::Visible {
                let pt = y + l.border.top;
                let pb = (y + l.size.height - l.border.bottom).max(pt);
                Some(match clip_y {
                    Some((ct, cb)) => {
                        let lo = ct.max(pt);
                        (lo, cb.min(pb).max(lo))
                    }
                    None => (pt, pb),
                })
            } else {
                clip_y
            };
            let next_parent_src = if !item_anon {
                Some(item_source)
            } else {
                parent_src
            };
            let children_rev: Vec<usize> = self.items[i].children.iter().copied().rev().collect();
            for child in children_rev {
                stack.push((
                    child,
                    x,
                    y,
                    fixed,
                    child_clip_x,
                    child_clip_y,
                    next_parent_src,
                ));
            }
        }
        // Propagate overflowing extents bottom-up into ancestors whenever a child
        // does not clip that axis (e.g. a visible flex track inside an overflow:hidden shell).
        for &(child, parent) in scroll_edges.iter().rev() {
            if parent == 0 || self.nodes[child].fixed {
                continue;
            }
            let pr = out[parent];
            let cr = out[child];
            if pr.flags & 1 == 0 || cr.flags & 1 == 0 {
                continue;
            }
            let px0 = pr.x + pr.client_left;
            let py0 = pr.y + pr.client_top;
            let mut child_right = (cr.x + cr.width) - px0;
            let mut child_bottom = (cr.y + cr.height) - py0;
            if cr.flags & 4 == 0 {
                child_right = child_right.max((cr.x + cr.client_left + cr.scroll_width) - px0);
            }
            if cr.flags & 8 == 0 {
                child_bottom = child_bottom.max((cr.y + cr.client_top + cr.scroll_height) - py0);
            }
            if child_right > out[parent].scroll_width {
                out[parent].scroll_width = child_right;
            }
            if child_bottom > out[parent].scroll_height {
                out[parent].scroll_height = child_bottom;
            }
        }
        if !out.is_empty() {
            out[0].scroll_width = doc_scroll_w.max(out[0].client_width);
            out[0].scroll_height = doc_scroll_h.max(out[0].client_height);
        }
        let viewport = self.nodes[self.items[root].source].viewport;
        if let Some(bounds) = Rect::from_xywh(0.0, 0.0, viewport.width.max(1.0), viewport.height.max(1.0)) {
            for (order, placement) in self.placements(root, 1.0, 0.0, 0.0, bounds).iter().enumerate() {
                let item = &self.items[placement.item];
                if !item.anonymous { out[item.source].order = order as u32; }
                let mut inline = item.text_sources.clone();
                while let Some(source) = inline.pop() {
                    if !self.nodes[source].contents || self.nodes[source].kind != 0 {
                        out[source].order = order as u32;
                    }
                    inline.extend_from_slice(&self.nodes[source].children);
                }
            }
        }
        // Split inline ancestors own fragments, not the boxes of their
        // promoted blocks. Contents remains boxless and children keep layout.
        for source in (0..self.nodes.len()).rev() {
            let rect = out[source];
            if rect.flags & 1 == 0 || self.nodes[source].style.position == Position::Absolute {
                continue;
            }
            let mut parent = self.nodes[source].parent;
            while let Some(i) = parent {
                let node = &self.nodes[i];
                if !node.inline && !node.contents {
                    break;
                }
                if self.split_inline[i] {
                    let previous = out[i];
                    let (left, top, right, bottom) = if previous.flags & 1 == 0 {
                        (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)
                    } else {
                        (
                            previous.x.min(rect.x),
                            previous.y.min(rect.y),
                            (previous.x + previous.width).max(rect.x + rect.width),
                            (previous.y + previous.height).max(rect.y + rect.height),
                        )
                    };
                    out[i] = SceneRect {
                        x: left,
                        y: top,
                        width: right - left,
                        height: bottom - top,
                        flags: rect.flags & 3,
                        order: if previous.flags & 1 == 0 {
                            rect.order
                        } else {
                            previous.order.min(rect.order)
                        },
                        ..Default::default()
                    };
                }
                parent = node.parent;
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
    lp_scene_layout_grid(
        renderer,
        raw,
        len,
        width,
        height,
        out,
        std::ptr::null_mut(),
        None,
    )
}

// The sink copies resolved CSS text while this same geometry scene is alive.
#[no_mangle]
pub unsafe extern "C" fn lp_scene_layout_grid(
    renderer: *mut Renderer,
    raw: *const BoxNode,
    len: usize,
    width: u32,
    height: u32,
    out: *mut SceneRect,
    context: *mut c_void,
    sink: Option<unsafe extern "C" fn(*mut c_void, usize, bool, *const u8, usize) -> bool>,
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
        let (root, _) = scene.compute(&mut *renderer, viewport, 1.0);
        let out = std::slice::from_raw_parts_mut(out, len);
        out.fill(SceneRect::default());
        scene.rects(root, out);
        for (rect, node) in out.iter_mut().zip(&scene.nodes) {
            rect.css_line_height = match node.visual.text.line_height {
                LineHeight::Absolute(height) => height,
                LineHeight::FontSizeRelative(ratio) => ratio * node.visual.text.size,
                LineHeight::MetricsRelative(_) => -1.0,
            };
        }
        if let Some(sink) = sink {
            for item in &scene.items {
                if item.anonymous {
                    continue;
                }
                if let Some(grid) = &item.grid_info {
                    for (rows, text) in [
                        (false, grid.grid_template_columns()),
                        (true, grid.grid_template_rows()),
                    ] {
                        if !sink(context, item.source, rows, text.as_ptr(), text.len()) {
                            return RC_INVALID;
                        }
                    }
                }
            }
        }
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
    if v.outline_visible && v.outline_width > 0.0 {
        let offset = v.outline_offset * scale;
        let width = v.outline_width * scale;
        let radius = v
            .radius
            .map(|r| (if r < 0.0 { -r * w.min(h) } else { r * scale }) + offset + width);
        if let Some(outer) = rounded(
            x - offset - width,
            y - offset - width,
            w + 2.0 * (offset + width),
            h + 2.0 * (offset + width),
            radius,
        ) {
            let mut pb = PathBuilder::new();
            pb.push_path(&outer);
            if let Some(inner) = rounded(
                x - offset,
                y - offset,
                w + 2.0 * offset,
                h + 2.0 * offset,
                radius.map(|r| (r - width).max(0.0)),
            ) {
                pb.push_path(&inner);
            }
            paint.set_color_rgba8(
                v.outline_color[0],
                v.outline_color[1],
                v.outline_color[2],
                (v.outline_color[3] as f32 * v.opacity).round() as u8,
            );
            pixmap.fill_path(
                &pb.finish().unwrap(),
                &paint,
                FillRule::EvenOdd,
                Transform::identity(),
                mask,
            );
        }
    }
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
            paint_background(
                pixmap,
                &inner,
                Rect::from_xywh(x, y, w, h).unwrap(),
                v,
                mask,
            );
        }
    } else {
        paint_background(pixmap, &path, Rect::from_xywh(x, y, w, h).unwrap(), v, mask);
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
                paint_color(
                    pixmap,
                    &pb.finish().unwrap(),
                    v.border_colors[j],
                    v.opacity,
                    mask,
                );
            }
        }
    }
}

fn union_rect(current: Option<Rect>, next: Rect) -> Rect {
    let Some(current) = current else { return next };
    Rect::from_ltrb(
        current.left().min(next.left()),
        current.top().min(next.top()),
        current.right().max(next.right()),
        current.bottom().max(next.bottom()),
    )
    .unwrap()
}

fn clip_mask(width: u32, height: u32, clip: Rect, bounds: Rect) -> Option<Mask> {
    if clip == bounds {
        return None;
    }
    let mut mask = Mask::new(width, height)?;
    let mut path = PathBuilder::new();
    path.push_rect(clip);
    mask.fill_path(
        &path.finish()?,
        FillRule::Winding,
        false,
        Transform::identity(),
    );
    Some(mask)
}

fn background_paint(visual: &Visual, area: Rect, opacity: f32) -> Option<Paint<'static>> {
    let c = visual.background;
    let shader = if let Some(gradient) = &visual.gradient {
        gradient.shader(area, opacity, visual.background)?
    } else {
        Shader::SolidColor(Color::from_rgba8(
            c[0],
            c[1],
            c[2],
            (c[3] as f32 * opacity).round() as u8,
        ))
    };
    Some(Paint {
        shader,
        anti_alias: true,
        ..Default::default()
    })
}

fn paint_background(
    pixmap: &mut Pixmap,
    path: &tiny_skia::Path,
    area: Rect,
    visual: &Visual,
    mask: Option<&Mask>,
) {
    if visual.clip_text {
        return;
    }
    if let Some(paint) = background_paint(visual, area, visual.opacity) {
        pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), mask);
    }
}

fn paint_color(
    pixmap: &mut Pixmap,
    path: &tiny_skia::Path,
    c: [u8; 4],
    opacity: f32,
    mask: Option<&Mask>,
) {
    let mut paint = Paint::default();
    paint.anti_alias = true;
    paint.set_color_rgba8(c[0], c[1], c[2], (c[3] as f32 * opacity).round() as u8);
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), mask);
}

// Returns 1 only after actual content pixels were painted in the viewport.
#[no_mangle]
pub unsafe extern "C" fn lp_scene_contentful_paint(
    renderer: *mut Renderer,
    raw: *const BoxNode,
    len: usize,
    width: u32,
    height: u32,
    scroll_x: f32,
    scroll_y: f32,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if renderer.is_null()
            || width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > MAX_RASTER_PIXELS
            || u64::from(width) > MAX_RASTER_DIM
            || u64::from(height) > MAX_RASTER_DIM
        {
            return RC_INVALID;
        }
        let viewport = Size {
            width: width as f32,
            height: height as f32,
        };
        let Some(nodes) = nodes_from_ffi(raw, len, viewport) else {
            return RC_INVALID;
        };
        let mut scene = Scene::new(nodes);
        let renderer = &mut *renderer;
        let (root, _) = scene.compute(renderer, viewport, 1.0);
        let Some(mut pixmap) = Pixmap::new(width, height) else {
            return RC_NO_RASTER;
        };
        let bounds = Rect::from_xywh(0.0, 0.0, width as f32, height as f32).unwrap();
        let placements = scene.placements(root, 1.0, scroll_x, scroll_y, bounds);
        scene.prepare_paint_areas(&placements, 1.0);
        for p in placements {
            scene.paint_placement(renderer, p, &mut pixmap, bounds, 1.0, true, false, true);
        }
        i32::from(pixmap.pixels().iter().any(|pixel| pixel.alpha() > 0))
    }))
    .unwrap_or(RC_PANIC)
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
        let (root, height) = scene.compute(renderer, viewport, opts.scale);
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
            ((opts.clip_y + opts.clip_h).ceil().max(0.0) as u32).min(height)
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
        if opts.flags & (1 << 1) != 0 {
            // WebP VP8L is lossless and preserves alpha; its dimensions are 14-bit.
            if view.width() > 16384 || view.height() > 16384 {
                return RC_INVALID;
            }
            let mut rgba = Vec::with_capacity(view.data().len());
            for pixel in view.pixels() {
                let p = pixel.demultiply();
                rgba.extend_from_slice(&[p.red(), p.green(), p.blue(), p.alpha()]);
            }
            let encoded = image_webp::WebPEncoder::new(&mut sink).encode(
                &rgba,
                view.width(),
                view.height(),
                image_webp::ColorType::Rgba8,
            );
            return if sink.failed {
                RC_WRITE_REFUSED
            } else if encoded.is_err() {
                RC_ENCODE_FAILED
            } else {
                RC_OK
            };
        }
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

/// Export the same scene as PNG, in paint order, with selectable positioned
/// glyphs and bounded raster layers for boxes, SVG and decoded images.
#[no_mangle]
pub unsafe extern "C" fn lp_scene_pdf_layout(
    renderer: *mut Renderer,
    raw: *const BoxNode,
    len: usize,
    width: f32,
    height: f32,
    print_background: bool,
    out: *mut LpLayout,
) -> *mut LayoutHandle {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if renderer.is_null()
            || out.is_null()
            || !width.is_finite()
            || !height.is_finite()
            || width < 1.0
            || height < 1.0
        {
            return std::ptr::null_mut();
        }
        let viewport = Size { width, height };
        let Some(nodes) = nodes_from_ffi(raw, len, viewport) else {
            eprintln!("pdf scene: invalid capture buffers ({} boxes)", len);
            return std::ptr::null_mut();
        };
        let renderer = &mut *renderer;
        let mut scene = Scene::new(nodes);
        let (root, content_height) = scene.compute(renderer, viewport, 1.0);
        let bounds = Rect::from_xywh(
            0.0,
            0.0,
            width,
            content_height.max(height.ceil() as u32) as f32,
        )
        .unwrap();
        let placements = scene.placements(root, 1.0, 0.0, 0.0, bounds);
        let mut h = LayoutHandle::export(&[], content_height as f32, &renderer.fallbacks);
        let mut total_pixels = 0u64;
        for p in placements {
            let p = scene.canvas_placement(p, bounds);
            let item = &scene.items[p.item];
            let node = &scene.nodes[item.source];
            if !node.visual.visible || node.visual.opacity <= 0.0 {
                continue;
            }
            let text = item.text;
            let opacity = node.visual.opacity;
            let mut paint = LAYOUT_NONE;
            if !item.anonymous
                && (node.kind == 2
                    || node.kind == 3
                    || (print_background && node.visual.background[3] > 0)
                    || (print_background
                        && node.visual.gradient.is_some()
                        && !node.visual.clip_text)
                    || node.visual.border_colors.iter().any(|c| c[3] > 0))
            {
                if let Some(rect) = Rect::from_xywh(p.x, p.y, p.w, p.h)
                    .and_then(|r| r.intersect(&p.clip))
                    .filter(|r| r.width() > 0.0 && r.height() > 0.0)
                {
                    let x = rect.left().floor();
                    let y = rect.top().floor();
                    let w = (rect.right().ceil() - x) as u32;
                    let ph = (rect.bottom().ceil() - y) as u32;
                    total_pixels += u64::from(w) * u64::from(ph);
                    if w as u64 > MAX_RASTER_DIM
                        || ph as u64 > MAX_RASTER_DIM
                        || total_pixels > MAX_RASTER_PIXELS
                    {
                        eprintln!(
                            "pdf scene: raster limit {}x{}, aggregate {} pixels",
                            w, ph, total_pixels
                        );
                        return std::ptr::null_mut();
                    }
                    let Some(mut pixmap) = Pixmap::new(w, ph) else {
                        eprintln!("pdf scene: cannot allocate {}x{} layer", w, ph);
                        return std::ptr::null_mut();
                    };
                    let local_bounds = Rect::from_xywh(0.0, 0.0, w as f32, ph as f32).unwrap();
                    let local = Placement {
                        x: p.x - x,
                        y: p.y - y,
                        clip: Rect::from_ltrb(
                            p.clip.left() - x,
                            p.clip.top() - y,
                            p.clip.right() - x,
                            p.clip.bottom() - y,
                        )
                        .unwrap(),
                        ..p
                    };
                    scene.paint_placement(
                        renderer,
                        local,
                        &mut pixmap,
                        local_bounds,
                        1.0,
                        false,
                        print_background,
                        false,
                    );
                    let mut rgb = Vec::with_capacity(w as usize * ph as usize * 3);
                    let mut alpha = Vec::with_capacity(w as usize * ph as usize);
                    for pixel in pixmap.pixels() {
                        let c = pixel.demultiply();
                        rgb.extend_from_slice(&[c.red(), c.green(), c.blue()]);
                        alpha.push(c.alpha());
                    }
                    paint = h.paints.len() as u32;
                    h.paints.push(LpLayoutPaint {
                        x,
                        y,
                        width: w,
                        height: ph,
                        rgb: rgb.as_ptr(),
                        alpha: alpha.as_ptr(),
                    });
                    h.pixels.push((rgb, alpha));
                }
            }
            let lines = h.lines.len() as u32;
            let mut parts = Vec::new();
            if let Some(t) = text {
                let l = &scene.items[p.item].layout;
                let text = &mut scene.texts[t];
                let cw = (p.w - l.padding.left - l.padding.right - l.border.left - l.border.right)
                    .max(0.0);
                text.layout
                    .break_all_lines(if text.nowrap { None } else { Some(cw + 0.01) });
                text.layout.align(text.align, AlignmentOptions::default());
                let runs_start = h.runs.len();
                h.export_layout(
                    &text.layout,
                    p.x + l.padding.left + l.border.left,
                    p.y + l.padding.top + l.border.top,
                );
                for r in &mut h.runs[runs_start..] {
                    r.alpha = (r.alpha as f32 * opacity).round().clamp(0.0, 255.0) as u8;
                }
                parts = text.source_parts.clone();
            }
            if paint == LAYOUT_NONE && h.lines.len() == lines as usize {
                continue;
            }
            let spans: Vec<LpSpan> = parts
                .iter()
                .map(|(text, href)| LpSpan {
                    text: text.as_ptr(),
                    len: text.len(),
                    href: href.as_ptr(),
                    href_len: href.len(),
                    flags: 0,
                    color: 0,
                    font_size: -1.0,
                    font_weight: 0,
                })
                .collect();
            h.source_blocks.push(LpBlock {
                spans: spans.as_ptr(),
                spans_len: spans.len(),
                marker: b"".as_ptr(),
                marker_len: 0,
                kind: 0,
                level: 0,
                list_depth: 0,
                quote_depth: 0,
                flags: 0,
                background: 0,
                text_align: 0,
            });
            h.source_spans.push(spans);
            h.source_text.push(parts);
            h.blocks.push(LpLayoutBlock {
                x: p.x,
                y: p.y,
                quote_x: 0.0,
                lines,
                lines_len: h.lines.len() as u32 - lines,
                marker_line: LAYOUT_NONE,
                kind: 0,
                quote_bars: 0,
                paint,
                clip_x: p.clip.left(),
                clip_y: p.clip.top(),
                clip_w: p.clip.width(),
                clip_h: p.clip.height(),
            });
        }
        // Font buffers and fallback names have renderer lifetime, as in lp_layout_new.
        for f in &mut h.fonts {
            if let Some(fb) = renderer
                .fallbacks
                .iter()
                .find(|fb| fb.data == f.data && fb.index == f.index)
            {
                f.name = fb.name.as_ptr();
                f.name_len = fb.name.len();
                f.mono = fb.mono as u8;
            }
        }
        let h = std::boxed::Box::new(h);
        *out = h.view();
        std::boxed::Box::into_raw(h)
    }))
    .unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic");
        eprintln!("pdf scene: panic: {}", message);
        std::ptr::null_mut()
    })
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
        offset_of!(SceneRect, content_x),
        offset_of!(SceneRect, content_y),
        offset_of!(SceneRect, content_width),
        offset_of!(SceneRect, content_height),
        offset_of!(SceneRect, css_line_height),
    ]
    .map(|n| n as u32);
    std::ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewport_calc_works_inside_min_lengths() {
        let viewport = Size {
            width: 1280.0,
            height: 900.0,
        };
        assert_eq!(
            length("min(370px, calc(100vw - 32px))", 16.0, 16.0, viewport).as_deref(),
            Some("370px")
        );
        assert_eq!(
            length("min(600px, calc(100vh - 110px))", 16.0, 16.0, viewport).as_deref(),
            Some("600px")
        );
        assert_eq!(
            length("min(370px, calc(100vw - 1200px))", 16.0, 16.0, viewport).as_deref(),
            Some("80px")
        );
    }

    #[test]
    fn line_height_inherits_lengths_and_recomputes_unitless_values() {
        let percent = decls(&[("font-size", "20px"), ("line-height", "150%")]);
        let unitless = decls(&[("font-size", "20px"), ("line-height", "1.5")]);
        let small = decls(&[("font-size", "10px")]);
        let reset = decls(&[("font-size", "10px"), ("line-height", "normal")]);
        let mixed = decls(&[("font-size", "20px"), ("line-height", "calc(120% + 6px)")]);
        let boxes = [
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &percent),
            raw(1, 0, "div", "First line", &small),
            raw(1, 0, "div", "Second line", &reset),
            raw(0, 0, "div", "", &unitless),
            raw(4, 0, "div", "Third line", &small),
            raw(0, 0, "div", "Fourth line", &mixed),
        ];
        let (mut scene, _, root) = scene(&boxes);
        let mut rects = [SceneRect::default(); 7];
        scene.rects(root, &mut rects);
        assert_eq!(rects[2].height, 30.0);
        assert!((10.0..14.0).contains(&rects[3].height));
        assert_eq!(rects[5].height, 15.0);
        assert_eq!(rects[6].height, 30.0);
    }

    #[test]
    fn normal_lines_use_rounded_font_metrics_at_each_capture_scale() {
        let small_arial = decls(&[("font-family", "Arial"), ("font-size", "10px")]);
        let arial = decls(&[("font-family", "Arial"), ("font-size", "20px")]);
        let dejavu = decls(&[("font-family", "DejaVu Sans"), ("font-size", "20px")]);
        let boxes = [
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "First line", &small_arial),
            raw(0, 0, "div", "Second line", &arial),
            raw(0, 0, "div", "Third line", &dejavu),
        ];
        let viewport = Size { width: 390.0, height: 844.0 };
        let mut renderer = Renderer::new(&[]);
        for scale in [1.0, 2.0] {
            let nodes = unsafe { nodes_from_ffi(boxes.as_ptr(), boxes.len(), viewport) }.unwrap();
            let mut scene = Scene::new(nodes);
            let (root, _) = scene.compute(&mut renderer, viewport, scale);
            let mut rects = [SceneRect::default(); 4];
            scene.rects(root, &mut rects);
            assert_eq!(rects[1].height, 11.0);
            assert_eq!(rects[2].height, 23.0);
            assert_eq!(rects[3].height, 24.0);
        }
    }

    #[test]
    fn viewport_lengths_and_mixed_calc_use_their_own_reference_boxes() {
        let editor = decls(&[("height", "100dvh"), ("width", "100dvw")]);
        let calendar = decls(&[
            ("position", "relative"),
            ("height", "280px"),
            ("width", "200px"),
        ]);
        let first = decls(&[
            ("position", "absolute"),
            ("top", "calc(14.2857% - 8px)"),
            ("left", "calc(25% - 60px)"),
            ("height", "calc(50% - 10px)"),
            ("width", "calc(50% - 10px)"),
        ]);
        let second = decls(&[
            ("position", "absolute"),
            ("top", "calc(28.5714% + 4px)"),
            ("height", "calc(10% - 50px)"),
            ("width", "calc((20% + 5px) - 2px - 3px)"),
        ]);
        let boxes = [
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &editor),
            raw(0, 0, "div", "", &calendar),
            raw(2, 0, "div", "", &first),
            raw(2, 0, "div", "", &second),
        ];
        for (width, height) in [(390.0, 844.0), (768.0, 1024.0)] {
            let viewport = Size { width, height };
            let nodes = unsafe { nodes_from_ffi(boxes.as_ptr(), boxes.len(), viewport) }.unwrap();
            let mut scene = Scene::new(nodes);
            let (root, _) = scene.compute(&mut Renderer::new(&[]), viewport, 1.0);
            let mut rects = [SceneRect::default(); 5];
            scene.rects(root, &mut rects);
            assert_eq!(rects[1].height, height);
            assert_eq!(rects[1].width, width);
            assert!((rects[3].y - rects[2].y - 32.0).abs() < 0.001);
            assert!((rects[4].y - rects[2].y - 84.0).abs() < 0.001);
            assert_eq!(rects[3].x - rects[2].x, -10.0);
            assert_eq!(rects[3].height, 130.0);
            assert_eq!(rects[3].width, 90.0);
            assert_eq!(rects[4].height, 0.0);
            assert_eq!(rects[4].width, 40.0);
        }
    }

    #[test]
    fn coincident_gradient_stops_keep_their_hard_edge() {
        let gradient = Gradient::parse("linear-gradient(90deg,red 50%,blue 50%)", [0; 4]).unwrap();
        let area = Rect::from_xywh(0.0, 0.0, 100.0, 10.0).unwrap();
        let mut pixels = Pixmap::new(100, 10).unwrap();
        let paint = Paint {
            shader: gradient.shader(area, 1.0, [0; 4]).unwrap(),
            ..Default::default()
        };
        pixels.fill_rect(area, &paint, Transform::identity(), None);
        assert_eq!(
            (pixels.pixels()[510].red(), pixels.pixels()[510].blue()),
            (255, 0)
        );
        assert_eq!(
            (pixels.pixels()[590].red(), pixels.pixels()[590].blue()),
            (0, 255)
        );
    }

    #[test]
    fn gradient_positions_split_only_at_css_top_level_whitespace() {
        let expected =
            Gradient::parse("linear-gradient(rgb(1, 2, 3) 0%,blue 100%)", [0; 4]).unwrap();
        for space in [" ", "\t", "\n", "\r", "\u{000c}"] {
            let value = format!("linear-gradient(rgb(1, 2, 3){space}0%,blue{space}100%)");
            assert_eq!(
                Gradient::parse(&value, [0; 4]).unwrap().stops,
                expected.stops
            );
        }
        assert_eq!(
            color("color-mix(in srgb,red\t25%,blue)", [0; 4]),
            color("color-mix(in srgb,red 25%,blue)", [0; 4])
        );
    }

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
        let (root, _) = scene.compute(&mut renderer, viewport, 1.0);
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
                .map(|i| i.layout)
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
    fn min_max_height_bounds_scrollable_group() {
        let group = decls(&[
            ("display", "grid"),
            ("max-height", "min(42vh, 360px)"),
            ("overflow-y", "auto"),
        ]);
        let content = decls(&[("height", "600px")]);
        let boxes = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &group),
            raw(1, 0, "div", "", &content),
        ];
        for (height, expected) in [(1000.0, 360.0), (400.0, 168.0)] {
            let viewport = Size {
                width: 600.0,
                height,
            };
            let nodes = unsafe { nodes_from_ffi(boxes.as_ptr(), boxes.len(), viewport) }.unwrap();
            let mut scene = Scene::new(nodes);
            let mut renderer = Renderer::new(&[]);
            let (root, _) = scene.compute(&mut renderer, viewport, 1.0);
            let mut rects = vec![SceneRect::default(); boxes.len()];
            scene.rects(root, &mut rects);
            assert_eq!(rects[1].height, expected, "viewport height {height}");
            assert_eq!(rects[1].client_height, expected);
            assert_eq!(rects[1].scroll_height, 600.0);
        }
        for value in ["min()", "min(42vh,)", "min(42vh, nope)", "min(42vh, NaNpx)", "min(42vh,360)", "min(1.2,1.5)"] {
            let invalid = decls(&[("max-height", value)]);
            let raw = vec![
                raw(0, 0, "document", "", &[]),
                raw(0, 0, "div", "", &invalid),
            ];
            let (scene, _, _) = scene(&raw);
            assert_eq!(scene.nodes[1].style.max_size.height, LengthPercentageAuto::AUTO, "{value}");
        }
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
        let h = t.layout.size.height;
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
    fn z_index_escapes_plain_wrappers_but_not_stacking_contexts() {
        let wrapper = decls(&[("position", "relative")]);
        let context = decls(&[("position", "relative"), ("z-index", "1")]);
        let menu = decls(&[("position", "absolute"), ("left", "0px"), ("top", "0px"),
            ("width", "40px"), ("height", "40px"), ("background-color", "red"), ("z-index", "10")]);
        let cover = decls(&[("position", "absolute"), ("left", "0px"), ("top", "0px"),
            ("width", "40px"), ("height", "40px"), ("background-color", "blue"), ("z-index", "2")]);
        for (parent, expected) in [(&wrapper, [255, 0, 0]), (&context, [0, 0, 255])] {
            let raw = vec![raw(0, 0, "document", "", &[]), raw(0, 0, "div", "", parent),
                raw(1, 0, "div", "", &menu), raw(0, 0, "div", "", &cover)];
            let (mut scene, mut renderer, root) = scene(&raw);
            let mut pixmap = Pixmap::new(600, 400).unwrap();
            scene.paint(&mut renderer, root, &mut pixmap, 1.0);
            let pixel = pixmap.pixel(10, 10).unwrap();
            assert_eq!([pixel.red(), pixel.green(), pixel.blue()], expected);
            let mut rects = vec![SceneRect::default(); raw.len()];
            scene.rects(root, &mut rects);
            assert_eq!(rects[2].order > rects[3].order, expected[0] == 255);
        }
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
            let (mut s, _, root) = scene(&raw);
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
    fn external_svg_symbols_are_painted_from_capture_declarations() {
        let host = r##"<svg viewBox="0 0 24 24" style="color:#124fce!important"><use href="/symbols.svg#mark"/></svg>"##;
        let sprite = r#"<svg xmlns="http://www.w3.org/2000/svg"><symbol id="mark" viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" fill="currentColor"/></symbol></svg>"#;
        let style = decls(&[("-lp-svg-sprite:/symbols.svg", sprite)]);
        let boxes = [raw(0, 0, "document", "", &[]), raw(0, 2, "svg", host, &style)];
        let (mut scene, mut renderer, root) = scene(&boxes);
        let mut pixels = Pixmap::new(24, 24).unwrap();
        scene.paint(&mut renderer, root, &mut pixels, 1.0);
        assert_eq!(pixels.pixel(12, 12).unwrap().blue(), 206);
    }

    #[test]
    fn svg_inherited_color_preserves_nested_and_explicit_colors() {
        let style = decls(&[("width", "60px"), ("height", "20px"), ("color", "blue")]);
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="20"><rect width="20" height="20" fill="currentColor"/><g color="red"><rect x="20" width="20" height="20" fill="currentColor"/></g><rect x="40" width="20" height="20" style="fill:#00ff00"/></svg>"##;
        let raw = vec![raw(0, 0, "document", "", &[]), raw(0, 2, "svg", svg, &style)];
        let (mut scene, mut renderer, root) = scene(&raw);
        let mut pixmap = Pixmap::new(600, 400).unwrap();
        scene.paint(&mut renderer, root, &mut pixmap, 1.0);
        for (x, expected) in [(10, [0, 0, 255]), (30, [255, 0, 0]), (50, [0, 255, 0])] {
            let pixel = pixmap.pixel(x, 10).unwrap();
            assert_eq!([pixel.red(), pixel.green(), pixel.blue()], expected);
        }
        let explicit = r##"<svg xmlns="http://www.w3.org/2000/svg" color="red"/>"##;
        assert_eq!(svg_with_inherited_color(explicit, [0, 0, 255, 255]), explicit);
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

    #[test]
    fn iframe_fixed_pixels_skip_only_own_document_scroll() {
        let ancestor = decls(&[("position", "absolute"), ("left", "20px"), ("top", "30px"),
            ("width", "220px"), ("height", "100px"), ("overflow-x", "hidden"), ("overflow-y", "hidden")]);
        let frame = decls(&[("position", "absolute"), ("left", "10px"), ("top", "40px"),
            ("width", "200px"), ("height", "120px"), ("overflow-x", "hidden"), ("overflow-y", "hidden")]);
        let fixed = decls(&[("position", "fixed"), ("left", "10px"), ("top", "10px"),
            ("width", "30px"), ("height", "20px"), ("background-color", "red")]);
        let normal = decls(&[("position", "absolute"), ("left", "70px"), ("top", "80px"),
            ("width", "30px"), ("height", "20px"), ("background-color", "blue")]);
        let nested = decls(&[("position", "absolute"), ("left", "100px"), ("top", "60px"),
            ("width", "60px"), ("height", "50px"), ("overflow-x", "hidden"), ("overflow-y", "hidden")]);
        let nested_fixed = decls(&[("position", "fixed"), ("left", "5px"), ("top", "5px"),
            ("width", "10px"), ("height", "10px"), ("background-color", "lime")]);
        let clipped = decls(&[("position", "fixed"), ("left", "10px"), ("top", "95px"),
            ("width", "30px"), ("height", "20px"), ("background-color", "red")]);
        let mut raw = vec![raw(0, 0, "document", "", &[]), raw(0, 0, "div", "", &ancestor),
            raw(1, 4, "document", "", &frame), raw(2, 0, "div", "", &fixed),
            raw(2, 0, "div", "", &normal), raw(2, 4, "document", "", &nested),
            raw(5, 0, "div", "", &nested_fixed), raw(2, 0, "div", "", &clipped)];
        raw[1].scroll_y = 20.0;
        raw[2].scroll_y = 50.0;
        raw[5].scroll_y = 15.0;
        let (mut scene, mut renderer, root) = scene(&raw);
        let mut pixels = Pixmap::new(600, 400).unwrap();
        pixels.fill(Color::WHITE);
        scene.paint_scrolled(&mut renderer, root, &mut pixels, 1.0, 0.0, 10.0);
        let rgb = |x, y| { let p = pixels.pixel(x, y).unwrap(); (p.red(), p.green(), p.blue()) };
        assert_eq!(rgb(45, 55), (255, 0, 0));
        assert_eq!(rgb(105, 75), (0, 0, 255));
        assert_eq!(rgb(137, 57), (0, 255, 0));
        assert_eq!(rgb(45, 140), (255, 255, 255));
    }

    #[test]
    fn inline_spans_and_br_report_per_element_rects() {
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &[]),
            raw(1, 0, "span", "", &[]),
            raw(2, 1, "", "one", &[]),
            raw(1, 0, "br", "", &[]),
            raw(1, 0, "span", "", &[]),
            raw(5, 1, "", "two", &[]),
        ];
        let (mut s, _, root) = scene(&raw);
        let mut rects = vec![SceneRect::default(); raw.len()];
        s.rects(root, &mut rects);
        assert!(rects[2].width > 0.0);
        assert_eq!(rects[4].width, 0.0);
        assert!(rects[4].x > 0.0);
        assert_eq!(rects[4].y, rects[2].y);
        assert!(rects[5].y > rects[2].y);
        assert_eq!(rects[5].x, rects[2].x);
    }

    #[test]
    fn floats_place_beside_and_clear_below() {
        let box_style = decls(&[("width", "600px"), ("overflow-x", "hidden"), ("overflow-y", "hidden")]);
        let left = decls(&[("float", "left"), ("width", "100px"), ("height", "200px")]);
        let right = decls(&[("float", "right"), ("width", "150px"), ("height", "300px")]);
        let cleared = decls(&[("clear", "both"), ("height", "20px")]);
        let raw = vec![
            raw(0, 0, "document", "", &[]),
            raw(0, 0, "div", "", &box_style),
            raw(1, 0, "div", "", &left),
            raw(1, 0, "div", "", &right),
            raw(1, 0, "div", "", &cleared),
        ];
        let (mut s, _, root) = scene(&raw);
        let mut rects = vec![SceneRect::default(); raw.len()];
        s.rects(root, &mut rects);
        assert_eq!((rects[2].x, rects[2].y), (0.0, 0.0));
        assert_eq!((rects[3].x, rects[3].y), (450.0, 0.0));
        assert_eq!(rects[4].y, 300.0);
        assert_eq!(rects[1].height, 320.0);
    }
}
