//! The implemented Canvas2D bitmap subset: solid rectangles and shaped text.
//! Uses the same bundled fonts, glyph outlines and rasterizer as page capture.
use super::*;
use std::cell::RefCell;

thread_local! {
    static TEXT: RefCell<Renderer> = RefCell::new(Renderer::new(&[]));
}

fn layout(renderer: &mut Renderer, text: &str, font: &str, size: f32, color: u32) -> Layout<Rgb> {
    let family = font
        .find("px")
        .map(|end| font[end + 2..].trim())
        .filter(|v| !v.is_empty())
        .unwrap_or("sans-serif");
    let mut builder = renderer
        .lcx
        .ranged_builder(&mut renderer.fcx, text, 1.0, true);
    // As in scene.rs, preserve the requested family while providing a real
    // bundled generic face when system fonts (such as Arial) are unavailable.
    builder.push_default(StyleProperty::FontFamily(FontFamily::Source(Cow::Owned(
        format!("{family}, sans-serif"),
    ))));
    builder.push_default(StyleProperty::FontSize(size));
    builder.push_default(StyleProperty::FontWeight(
        if font.split_whitespace().any(|s| s == "bold") {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
    ));
    if font
        .split_whitespace()
        .any(|s| s == "italic" || s == "oblique")
    {
        builder.push_default(StyleProperty::FontStyle(FontStyle::Italic));
    }
    builder.push_default(StyleProperty::Brush(Rgb(
        (color >> 24) as u8,
        (color >> 16) as u8,
        (color >> 8) as u8,
        color as u8,
        0,
    )));
    let mut result = builder.build(text);
    result.break_all_lines(None);
    result.align(Alignment::Start, AlignmentOptions::default());
    result
}

#[no_mangle]
pub unsafe extern "C" fn lp_canvas_measure(
    text: *const u8,
    len: usize,
    font: *const u8,
    font_len: usize,
    size: f32,
) -> f32 {
    let (Ok(text), Ok(font)) = (
        std::str::from_utf8(std::slice::from_raw_parts(text, len)),
        std::str::from_utf8(std::slice::from_raw_parts(font, font_len)),
    ) else {
        return 0.0;
    };
    TEXT.with_borrow_mut(|renderer| layout(renderer, text, font, size, 0x000000ff).width())
}

unsafe fn clip_mask(data: *const u8, width: u32, height: u32) -> Option<tiny_skia::Mask> {
    if data.is_null() {
        return None;
    }
    tiny_skia::Mask::from_vec(
        std::slice::from_raw_parts(data, width as usize * height as usize).to_vec(),
        tiny_skia::IntSize::from_wh(width, height)?,
    )
}

fn draw_clipped(
    renderer: &mut Renderer,
    bitmap: &mut Pixmap,
    layout: &Layout<Rgb>,
    x: f32,
    y: f32,
    mask: Option<&tiny_skia::Mask>,
) {
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                renderer.draw_glyph_run(bitmap, &run, x, y, mask, 1.0, None);
            }
        }
    }
}

#[repr(C)]
pub struct CanvasRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[no_mangle]
pub unsafe extern "C" fn lp_canvas_clip(
    out: *mut u8,
    width: u32,
    height: u32,
    previous: *const u8,
    rects: *const CanvasRect,
    len: usize,
    evenodd: bool,
) -> bool {
    let Some(mut mask) = tiny_skia::Mask::new(width, height) else {
        return false;
    };
    let mut path = PathBuilder::new();
    for r in std::slice::from_raw_parts(rects, len) {
        path.move_to(r.x, r.y);
        path.line_to(r.x + r.w, r.y);
        path.line_to(r.x + r.w, r.y + r.h);
        path.line_to(r.x, r.y + r.h);
        path.close();
    }
    if let Some(path) = path.finish() {
        mask.fill_path(
            &path,
            if evenodd {
                FillRule::EvenOdd
            } else {
                FillRule::Winding
            },
            true,
            Transform::identity(),
        );
    }
    let output = std::slice::from_raw_parts_mut(out, width as usize * height as usize);
    output.copy_from_slice(mask.data());
    if !previous.is_null() {
        let count = output.len();
        for (value, old) in output
            .iter_mut()
            .zip(std::slice::from_raw_parts(previous, count))
        {
            *value = ((*value as u16 * *old as u16 + 127) / 255) as u8;
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn lp_canvas_text(
    data: *mut u8,
    width: u32,
    height: u32,
    text: *const u8,
    len: usize,
    font: *const u8,
    font_len: usize,
    size: f32,
    color: u32,
    x: f32,
    y: f32,
    baseline: u8,
    align: u8,
    max_width: f32,
    clipping: *const u8,
) {
    let (Ok(text), Ok(font)) = (
        std::str::from_utf8(std::slice::from_raw_parts(text, len)),
        std::str::from_utf8(std::slice::from_raw_parts(font, font_len)),
    ) else {
        return;
    };
    let bytes = std::slice::from_raw_parts_mut(data, width as usize * height as usize * 4);
    let Some(bitmap_size) = tiny_skia::IntSize::from_wh(width, height) else {
        return;
    };
    let Some(mut bitmap) = Pixmap::from_vec(bytes.to_vec(), bitmap_size) else {
        return;
    };
    let mask = clip_mask(clipping, width, height);
    TEXT.with_borrow_mut(|renderer| {
        let layout = layout(renderer, text, font, size, color);
        let Some(line) = layout.lines().next() else {
            return;
        };
        let metrics = line.metrics();
        let offset_y = match baseline {
            0 => 0.0,                  // top of the em box
            1 => metrics.ascent * 0.2, // hanging fallback for bundled Latin fonts
            2 => layout.height() / 2.0,
            3 => metrics.baseline,
            _ => layout.height(),
        };
        let offset_x = match align {
            1 | 3 => layout.width(),
            4 => layout.width() / 2.0,
            _ => 0.0,
        };
        if max_width > 0.0 && layout.width() > max_width {
            // Render at its natural size, then apply the Canvas horizontal fit.
            let Some(mut glyphs) = Pixmap::new(layout.width().ceil() as u32 + 2, height) else {
                return;
            };
            renderer.draw_layout(&mut glyphs, &layout, 0.0, y - offset_y, f32::INFINITY, None);
            let scale = max_width / layout.width();
            bitmap.draw_pixmap(
                0,
                0,
                glyphs.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                Transform::from_row(scale, 0.0, 0.0, 1.0, x - offset_x * scale, 0.0),
                mask.as_ref(),
            );
        } else {
            draw_clipped(
                renderer,
                &mut bitmap,
                &layout,
                x - offset_x,
                y - offset_y,
                mask.as_ref(),
            );
        }
    });
    bytes.copy_from_slice(bitmap.data());
}

#[no_mangle]
pub unsafe extern "C" fn lp_canvas_rect(
    data: *mut u8,
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
    clear: bool,
    clipping: *const u8,
) {
    let bytes = std::slice::from_raw_parts_mut(data, width as usize * height as usize * 4);
    let Some(mut bitmap) = tiny_skia::PixmapMut::from_bytes(bytes, width, height) else {
        return;
    };
    let Some(rect) = Rect::from_xywh(x.min(x + w), y.min(y + h), w.abs(), h.abs()) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(
        (color >> 24) as u8,
        (color >> 16) as u8,
        (color >> 8) as u8,
        color as u8,
    );
    if clear {
        paint.blend_mode = tiny_skia::BlendMode::Clear;
    }
    let mask = clip_mask(clipping, width, height);
    bitmap.fill_rect(rect, &paint, Transform::identity(), mask.as_ref());
}

/// Feed the real canvas bitmap into the existing decoded-image paint path.
#[no_mangle]
pub unsafe extern "C" fn lp_canvas_png(
    data: *const u8,
    width: u32,
    height: u32,
    ctx: *mut c_void,
    write: LpWriteFn,
) -> bool {
    let Some(size) = tiny_skia::IntSize::from_wh(width, height) else {
        return false;
    };
    let bytes = std::slice::from_raw_parts(data, width as usize * height as usize * 4);
    let Some(bitmap) = Pixmap::from_vec(bytes.to_vec(), size) else {
        return false;
    };
    let Ok(png) = bitmap.encode_png() else {
        return false;
    };
    write(ctx, png.as_ptr(), png.len())
}
