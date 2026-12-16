// Copyright (C) 2023-2025  Lightpanda (Selecy SAS)
//
// Francis Bouvier <francis@lightpanda.io>
// Pierre Tachoire <pierre@lightpanda.io>
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License as
// published by the Free Software Foundation, either version 3 of the
// License, or (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU Affero General Public License for more details.
//
// You should have received a copy of the GNU Affero General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

const std = @import("std");

const js = @import("../../js/js.zig");

const Canvas = @import("../element/html/Canvas.zig");
const ImageData = @import("../ImageData.zig");
const context2d = @import("context2d.zig");
const TextMetrics = @import("TextMetrics.zig");
const CanvasGradient = @import("CanvasGradient.zig");
const CanvasPattern = @import("CanvasPattern.zig");
const Path2D = @import("Path2D.zig");

const Execution = js.Execution;

/// This class doesn't implement a `constructor`.
/// It can be obtained with a call to `HTMLCanvasElement#getContext`.
/// https://developer.mozilla.org/en-US/docs/Web/API/CanvasRenderingContext2D
const CanvasRenderingContext2D = @This();
const TextBaseline = enum(u8) { top, hanging, middle, alphabetic, ideographic, bottom };
const TextAlign = enum(u8) { start, end, left, right, center };
extern fn lp_canvas_measure([*]const u8, usize, [*]const u8, usize, f32) f32;
extern fn lp_canvas_text([*]u8, u32, u32, [*]const u8, usize, [*]const u8, usize, f32, u32, f32, f32, u8, u8, f32, ?[*]const u8) void;
extern fn lp_canvas_rect([*]u8, u32, u32, f32, f32, f32, f32, u32, bool, ?[*]const u8) void;
extern fn lp_canvas_png([*]const u8, u32, u32, *anyopaque, *const fn (*anyopaque, [*]const u8, usize) callconv(.c) bool) bool;

const ClipRect = extern struct { x: f32, y: f32, w: f32, h: f32 };
const Saved = struct { state: context2d.State, baseline: TextBaseline, text_align: TextAlign, alpha: f64, clipping: ?[]const u8, transform_identity: bool };
extern fn lp_canvas_clip([*]u8, u32, u32, ?[*]const u8, [*]const ClipRect, usize, bool) bool;

/// Reference to the parent canvas element.
/// https://developer.mozilla.org/en-US/docs/Web/API/CanvasRenderingContext2D/canvas
_canvas: *Canvas,
_state: context2d.State = .{},

_pixels: []u8 = &.{},
_bitmap_width: u32 = 0,
_bitmap_height: u32 = 0,
_baseline: TextBaseline = .alphabetic,
_align: TextAlign = .start,
_alpha: f64 = 1,
_clipping: ?[]const u8 = null,
_path: std.ArrayList(ClipRect) = .empty,
_path_supported: bool = true,
_transform_identity: bool = true,
_saved: std.ArrayList(Saved) = .empty,

pub fn reset(self: *CanvasRenderingContext2D) void {
    self._state = .{};
    self._baseline = .alphabetic;
    self._align = .start;
    self._alpha = 1;
    self._clipping = null;
    self._path.clearRetainingCapacity();
    self._path_supported = true;
    self._transform_identity = true;
    self._saved.clearRetainingCapacity();
    @memset(self._pixels, 0);
}

fn bitmap(self: *CanvasRenderingContext2D, exec: *const Execution) ![]u8 {
    const width = self._canvas.getWidth();
    const height = self._canvas.getHeight();
    if (width != self._bitmap_width or height != self._bitmap_height) {
        const count = try std.math.mul(usize, try std.math.mul(usize, width, height), 4);
        self._pixels = try exec.page_arena.alloc(u8, count);
        @memset(self._pixels, 0);
        self._bitmap_width = width;
        self._bitmap_height = height;
    }
    return self._pixels;
}

/// Internal capture encoding; the renderer consumes the same bitmap as readback.
pub fn capturePng(self: *const CanvasRenderingContext2D, allocator: std.mem.Allocator) ![]const u8 {
    if (self._pixels.len == 0 or self._bitmap_width != self._canvas.getWidth() or self._bitmap_height != self._canvas.getHeight()) return "";
    var out: std.Io.Writer.Allocating = .init(allocator);
    const Sink = struct {
        fn write(ctx: *anyopaque, data: [*]const u8, len: usize) callconv(.c) bool {
            const writer: *std.Io.Writer = @ptrCast(@alignCast(ctx));
            writer.writeAll(data[0..len]) catch return false;
            return true;
        }
    };
    if (!lp_canvas_png(self._pixels.ptr, self._bitmap_width, self._bitmap_height, &out.writer, Sink.write)) return error.LayoutFailed;
    return out.written();
}

fn getTextBaseline(self: *const CanvasRenderingContext2D) []const u8 {
    return @tagName(self._baseline);
}
fn setTextBaseline(self: *CanvasRenderingContext2D, value: []const u8) void {
    self._baseline = std.meta.stringToEnum(TextBaseline, value) orelse return;
}
fn getTextAlign(self: *const CanvasRenderingContext2D) []const u8 {
    return @tagName(self._align);
}
fn setTextAlign(self: *CanvasRenderingContext2D, value: []const u8) void {
    self._align = std.meta.stringToEnum(TextAlign, value) orelse return;
}
fn getAlpha(self: *const CanvasRenderingContext2D) f64 {
    return self._alpha;
}
fn setAlpha(self: *CanvasRenderingContext2D, value: f64) void {
    if (value >= 0 and value <= 1) self._alpha = value;
}
fn fillColor(self: *const CanvasRenderingContext2D) ?u32 {
    return switch (self._state.fill_style) {
        .color => |c| (@as(u32, c.r) << 24) | (@as(u32, c.g) << 16) | (@as(u32, c.b) << 8) | @as(u32, @intFromFloat(@as(f64, @floatFromInt(c.a)) * self._alpha)),
        else => null,
    };
}

fn getCanvas(self: *const CanvasRenderingContext2D) *Canvas {
    return self._canvas;
}

fn getFillStyle(self: *const CanvasRenderingContext2D, exec: *const Execution) !context2d.StyleOutput {
    return self._state.getStyle(.fill, exec);
}

fn setFillStyle(self: *CanvasRenderingContext2D, value: context2d.StyleInput) void {
    self._state.setStyle(.fill, value);
}

fn getStrokeStyle(self: *const CanvasRenderingContext2D, exec: *const Execution) !context2d.StyleOutput {
    return self._state.getStyle(.stroke, exec);
}

fn setStrokeStyle(self: *CanvasRenderingContext2D, value: context2d.StyleInput) void {
    self._state.setStyle(.stroke, value);
}

const WidthOrImageData = union(enum) {
    width: u32,
    image_data: *ImageData,
};

fn createImageData(
    _: *const CanvasRenderingContext2D,
    width_or_image_data: WidthOrImageData,
    /// If `ImageData` variant preferred, this is null.
    maybe_height: ?u32,
    /// Can be used if width and height provided.
    maybe_settings: ?ImageData.ConstructorSettings,
    exec: *Execution,
) !*ImageData {
    switch (width_or_image_data) {
        .width => |width| {
            const height = maybe_height orelse return error.TypeError;
            return ImageData.init(width, height, maybe_settings, exec);
        },
        .image_data => |image_data| {
            return ImageData.init(image_data._width, image_data._height, null, exec);
        },
    }
}

fn putImageData(_: *const CanvasRenderingContext2D, _: *ImageData, _: f64, _: f64, _: ?f64, _: ?f64, _: ?f64, _: ?f64, exec: *const Execution) void {
    painted(exec);
}

// CanvasImageSource (HTMLImageElement, HTMLCanvasElement, ImageBitmap, ...) is
// just taken as a js.Value for now since we don't use it, and that's much easier.
fn drawImage(_: *const CanvasRenderingContext2D, _: js.Value, _: f64, _: f64, _: ?f64, _: ?f64, _: ?f64, _: ?f64, _: ?f64, _: ?f64, exec: *const Execution) void {
    painted(exec);
}

fn getImageData(self: *CanvasRenderingContext2D, sx: i32, sy: i32, sw: i32, sh: i32, exec: *Execution) !*ImageData {
    if (sw == 0 or sh == 0) return error.IndexSizeError;
    const width: u32 = @intCast(@abs(@as(i64, sw)));
    const height: u32 = @intCast(@abs(@as(i64, sh)));
    const x0: i64 = @as(i64, sx) + (if (sw < 0) @as(i64, sw) else 0);
    const y0: i64 = @as(i64, sy) + (if (sh < 0) @as(i64, sh) else 0);
    const result = try ImageData.init(width, height, null, exec);
    const out = result._data.local(exec.js.local.?).slice();
    @memset(out, 0);
    const source = try self.bitmap(exec);
    for (0..height) |y| {
        const py = y0 + @as(i64, @intCast(y));
        if (py < 0 or py >= self._bitmap_height) continue;
        for (0..width) |x| {
            const px = x0 + @as(i64, @intCast(x));
            if (px < 0 or px >= self._bitmap_width) continue;
            const from = (@as(usize, @intCast(py)) * self._bitmap_width + @as(usize, @intCast(px))) * 4;
            const to = (y * width + x) * 4;
            const alpha: u32 = source[from + 3];
            out[to + 3] = @intCast(alpha);
            if (alpha > 0) for (0..3) |c| {
                out[to + c] = @intCast(@min(255, (@as(u32, source[from + c]) * 255 + alpha / 2) / alpha));
            };
        }
    }
    return result;
}

fn getFont(self: *const CanvasRenderingContext2D) []const u8 {
    return self._state.font();
}

pub fn setFont(self: *CanvasRenderingContext2D, value: []const u8, exec: *const Execution) !void {
    return self._state.setFont(value, exec);
}

pub fn measureText(self: *const CanvasRenderingContext2D, text: []const u8, exec: *const Execution) !*TextMetrics {
    const font = self._state.font();
    return TextMetrics.init(lp_canvas_measure(text.ptr, text.len, font.ptr, font.len, @floatCast(self._state.font_size)), self._state.font_size, exec);
}

pub fn setLineDash(self: *CanvasRenderingContext2D, segments: []const f64, exec: *const Execution) !void {
    return self._state.setLineDash(segments, exec);
}

fn getLineDash(self: *const CanvasRenderingContext2D) []const f64 {
    return self._state.lineDash();
}

fn roundRect(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: ?js.Value) void {
    self._path_supported = false;
}
pub fn ellipse(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: f64, _: f64, _: f64, _: ?bool) void {
    self._path_supported = false;
}
fn isPointInPath(_: *const CanvasRenderingContext2D, _: js.Value, _: ?js.Value, _: ?js.Value, _: ?js.Value) bool {
    return false;
}
fn isPointInStroke(_: *const CanvasRenderingContext2D, _: js.Value, _: ?js.Value, _: ?js.Value) bool {
    return false;
}

fn createLinearGradient(_: *const CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, exec: *const Execution) !*CanvasGradient {
    return CanvasGradient.init(exec);
}

fn createRadialGradient(_: *const CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: f64, _: f64, exec: *const Execution) !*CanvasGradient {
    return CanvasGradient.init(exec);
}

fn createConicGradient(_: *const CanvasRenderingContext2D, _: f64, _: f64, _: f64, exec: *const Execution) !*CanvasGradient {
    return CanvasGradient.init(exec);
}

fn createPattern(_: *const CanvasRenderingContext2D, _: js.Value, repetition_: ?[]const u8, exec: *const Execution) !*CanvasPattern {
    const repetition = repetition_ orelse "repeat";
    const known = [_][]const u8{ "", "repeat", "repeat-x", "repeat-y", "no-repeat" };
    for (known) |k| {
        if (std.mem.eql(u8, repetition, k)) return CanvasPattern.init(k, exec);
    }
    return error.SyntaxError;
}

pub fn save(self: *CanvasRenderingContext2D, exec: *const Execution) !void {
    try self._saved.append(exec.page_arena, .{ .state = self._state, .baseline = self._baseline, .text_align = self._align, .alpha = self._alpha, .clipping = self._clipping, .transform_identity = self._transform_identity });
}
pub fn restore(self: *CanvasRenderingContext2D) void {
    const saved = self._saved.pop() orelse return;
    self._state = saved.state;
    self._baseline = saved.baseline;
    self._align = saved.text_align;
    self._alpha = saved.alpha;
    self._clipping = saved.clipping;
    self._transform_identity = saved.transform_identity;
}
fn clipPointer(self: *const CanvasRenderingContext2D) ?[*]const u8 {
    return if (self._clipping) |mask| mask.ptr else null;
}
// Affine painting is not implemented. Track identity so it fails explicitly
// at a draw/clip boundary rather than producing pixels at the wrong position.
pub fn scale(self: *CanvasRenderingContext2D, x: f64, y: f64) void {
    if (std.math.isFinite(x) and std.math.isFinite(y) and (x != 1 or y != 1)) self._transform_identity = false;
}
pub fn rotate(self: *CanvasRenderingContext2D, radians: f64) void {
    if (std.math.isFinite(radians) and radians != 0) self._transform_identity = false;
}
pub fn translate(self: *CanvasRenderingContext2D, x: f64, y: f64) void {
    if (std.math.isFinite(x) and std.math.isFinite(y) and (x != 0 or y != 0)) self._transform_identity = false;
}
pub fn transform(self: *CanvasRenderingContext2D, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) void {
    const values = [_]f64{ a, b, c, d, e, f };
    for (values) |value| if (!std.math.isFinite(value)) return;
    if (a != 1 or b != 0 or c != 0 or d != 1 or e != 0 or f != 0) self._transform_identity = false;
}
fn setTransform(self: *CanvasRenderingContext2D, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) void {
    const values = [_]f64{ a, b, c, d, e, f };
    for (values) |value| if (!std.math.isFinite(value)) return;
    self._transform_identity = a == 1 and b == 0 and c == 0 and d == 1 and e == 0 and f == 0;
}
fn resetTransform(self: *CanvasRenderingContext2D) void {
    self._transform_identity = true;
}
fn clearRect(self: *CanvasRenderingContext2D, x: f64, y: f64, w: f64, h: f64, exec: *const Execution) !void {
    if (!self._transform_identity) return error.NotSupportedError;
    if (!std.math.isFinite(x) or !std.math.isFinite(y) or !std.math.isFinite(w) or !std.math.isFinite(h)) return;
    const pixels = try self.bitmap(exec);
    if (pixels.len == 0) return;
    lp_canvas_rect(pixels.ptr, self._bitmap_width, self._bitmap_height, @floatCast(x), @floatCast(y), @floatCast(w), @floatCast(h), 0, true, self.clipPointer());
}
fn fillRect(self: *CanvasRenderingContext2D, x: f64, y: f64, w: f64, h: f64, exec: *const Execution) !void {
    if (!self._transform_identity) return error.NotSupportedError;
    const color = self.fillColor() orelse {
        painted(exec);
        return;
    };
    if (!std.math.isFinite(x) or !std.math.isFinite(y) or !std.math.isFinite(w) or !std.math.isFinite(h)) return;
    const pixels = try self.bitmap(exec);
    if (pixels.len == 0) return;
    lp_canvas_rect(pixels.ptr, self._bitmap_width, self._bitmap_height, @floatCast(x), @floatCast(y), @floatCast(w), @floatCast(h), color, false, self.clipPointer());
}
fn strokeRect(_: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, exec: *const Execution) void {
    painted(exec);
}
fn beginPath(self: *CanvasRenderingContext2D) void {
    self._path.clearRetainingCapacity();
    self._path_supported = true;
}
fn closePath(_: *CanvasRenderingContext2D) void {}
fn moveTo(self: *CanvasRenderingContext2D, _: f64, _: f64) void {
    self._path_supported = false;
}
fn lineTo(self: *CanvasRenderingContext2D, _: f64, _: f64) void {
    self._path_supported = false;
}
fn quadraticCurveTo(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64) void {
    self._path_supported = false;
}
fn bezierCurveTo(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: f64, _: f64) void {
    self._path_supported = false;
}
pub fn arc(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: f64, _: ?bool) void {
    self._path_supported = false;
}
fn arcTo(self: *CanvasRenderingContext2D, _: f64, _: f64, _: f64, _: f64, _: f64) void {
    self._path_supported = false;
}
pub fn rect(self: *CanvasRenderingContext2D, x: f64, y: f64, w: f64, h: f64, exec: *const Execution) !void {
    if (!self._transform_identity) {
        self._path_supported = false;
        return;
    }
    if (!std.math.isFinite(x) or !std.math.isFinite(y) or !std.math.isFinite(w) or !std.math.isFinite(h)) return;
    try self._path.append(exec.page_arena, .{ .x = @floatCast(x), .y = @floatCast(y), .w = @floatCast(w), .h = @floatCast(h) });
}
pub fn fill(_: *CanvasRenderingContext2D, exec: *const Execution) void {
    painted(exec);
}
pub fn stroke(_: *CanvasRenderingContext2D, exec: *const Execution) void {
    painted(exec);
}
const ClipFirst = union(enum) {
    path: *Path2D,
    rule: []const u8,
};
pub fn clip(self: *CanvasRenderingContext2D, first_: ?ClipFirst, rule_: ?[]const u8, exec: *const Execution) !void {
    const rule = if (first_) |first| switch (first) {
        .path => {
            const path_rule = rule_ orelse "nonzero";
            if (!std.mem.eql(u8, path_rule, "nonzero") and !std.mem.eql(u8, path_rule, "evenodd")) return error.NotSupportedError;
            return;
        },
        .rule => |r| r,
    } else "nonzero";
    if (!self._transform_identity) return error.NotSupportedError;
    if (!self._path_supported) return error.NotSupportedError;
    if (!std.mem.eql(u8, rule, "nonzero") and !std.mem.eql(u8, rule, "evenodd")) return error.NotSupportedError;
    const pixels = try self.bitmap(exec);
    if (pixels.len == 0) return;
    // Saved masks are immutable; each clipping operation intersects a new mask.
    const mask = try exec.page_arena.alloc(u8, pixels.len / 4);
    if (!lp_canvas_clip(mask.ptr, self._bitmap_width, self._bitmap_height, self.clipPointer(), self._path.items.ptr, self._path.items.len, std.mem.eql(u8, rule, "evenodd"))) return error.LayoutFailed;
    self._clipping = mask;
}
fn fillText(self: *CanvasRenderingContext2D, text: []const u8, x: f64, y: f64, max_width: ?f64, exec: *const Execution) !void {
    if (!self._transform_identity) return error.NotSupportedError;
    if (!std.math.isFinite(x) or !std.math.isFinite(y)) return;
    if (max_width) |w| {
        if (!(w > 0) or !std.math.isFinite(w)) return;
    }
    const color = self.fillColor() orelse {
        painted(exec);
        return;
    };
    const pixels = try self.bitmap(exec);
    if (pixels.len == 0) return;
    const font = self._state.font();
    lp_canvas_text(pixels.ptr, self._bitmap_width, self._bitmap_height, text.ptr, text.len, font.ptr, font.len, @floatCast(self._state.font_size), color, @floatCast(x), @floatCast(y), @backingInt(self._baseline), @backingInt(self._align), @floatCast(max_width orelse 0), self.clipPointer());
}
fn strokeText(_: *CanvasRenderingContext2D, _: []const u8, _: f64, _: f64, _: ?f64, exec: *const Execution) void {
    painted(exec);
}

fn painted(exec: *const Execution) void {
    exec.page.status.noteUnsupported(.canvas2d);
}

pub const JsApi = struct {
    pub const bridge = js.Bridge(CanvasRenderingContext2D);

    pub const Meta = struct {
        pub const name = "CanvasRenderingContext2D";

        pub var class_id: bridge.ClassId = undefined;
    };

    pub const canvas = bridge.accessor(CanvasRenderingContext2D.getCanvas, null, .{});
    pub const font = bridge.accessor(CanvasRenderingContext2D.getFont, CanvasRenderingContext2D.setFont, .{});
    pub const measureText = bridge.function(CanvasRenderingContext2D.measureText, .{});
    pub const setLineDash = bridge.function(CanvasRenderingContext2D.setLineDash, .{});
    pub const getLineDash = bridge.function(CanvasRenderingContext2D.getLineDash, .{});
    pub const lineDashOffset = bridge.property(0.0, .{ .template = false, .readonly = false });
    pub const roundRect = bridge.function(CanvasRenderingContext2D.roundRect, .{});
    pub const ellipse = bridge.function(CanvasRenderingContext2D.ellipse, .{});
    pub const isPointInPath = bridge.function(CanvasRenderingContext2D.isPointInPath, .{});
    pub const isPointInStroke = bridge.function(CanvasRenderingContext2D.isPointInStroke, .{});
    pub const createLinearGradient = bridge.function(CanvasRenderingContext2D.createLinearGradient, .{});
    pub const createRadialGradient = bridge.function(CanvasRenderingContext2D.createRadialGradient, .{});
    pub const createConicGradient = bridge.function(CanvasRenderingContext2D.createConicGradient, .{});
    pub const createPattern = bridge.function(CanvasRenderingContext2D.createPattern, .{});
    pub const shadowBlur = bridge.property(0.0, .{ .template = false, .readonly = false });
    pub const shadowColor = bridge.property("rgba(0, 0, 0, 0)", .{ .template = false, .readonly = false });
    pub const shadowOffsetX = bridge.property(0.0, .{ .template = false, .readonly = false });
    pub const shadowOffsetY = bridge.property(0.0, .{ .template = false, .readonly = false });
    pub const filter = bridge.property("none", .{ .template = false, .readonly = false });
    pub const imageSmoothingEnabled = bridge.property(true, .{ .template = false, .readonly = false });
    pub const imageSmoothingQuality = bridge.property("low", .{ .template = false, .readonly = false });
    pub const direction = bridge.property("ltr", .{ .template = false, .readonly = false });
    pub const letterSpacing = bridge.property("0px", .{ .template = false, .readonly = false });
    pub const wordSpacing = bridge.property("0px", .{ .template = false, .readonly = false });
    pub const fontKerning = bridge.property("auto", .{ .template = false, .readonly = false });
    pub const globalAlpha = bridge.accessor(CanvasRenderingContext2D.getAlpha, CanvasRenderingContext2D.setAlpha, .{});
    pub const globalCompositeOperation = bridge.property("source-over", .{ .template = false, .readonly = false });
    pub const strokeStyle = bridge.accessor(CanvasRenderingContext2D.getStrokeStyle, CanvasRenderingContext2D.setStrokeStyle, .{});
    pub const lineWidth = bridge.property(1.0, .{ .template = false, .readonly = false });
    pub const lineCap = bridge.property("butt", .{ .template = false, .readonly = false });
    pub const lineJoin = bridge.property("miter", .{ .template = false, .readonly = false });
    pub const miterLimit = bridge.property(10.0, .{ .template = false, .readonly = false });
    pub const textAlign = bridge.accessor(CanvasRenderingContext2D.getTextAlign, CanvasRenderingContext2D.setTextAlign, .{});
    pub const textBaseline = bridge.accessor(CanvasRenderingContext2D.getTextBaseline, CanvasRenderingContext2D.setTextBaseline, .{});

    pub const fillStyle = bridge.accessor(CanvasRenderingContext2D.getFillStyle, CanvasRenderingContext2D.setFillStyle, .{});
    pub const createImageData = bridge.function(CanvasRenderingContext2D.createImageData, .{});

    pub const putImageData = bridge.function(CanvasRenderingContext2D.putImageData, .{});
    pub const drawImage = bridge.function(CanvasRenderingContext2D.drawImage, .{});
    pub const getImageData = bridge.function(CanvasRenderingContext2D.getImageData, .{});
    pub const save = bridge.function(CanvasRenderingContext2D.save, .{});
    pub const restore = bridge.function(CanvasRenderingContext2D.restore, .{});
    pub const scale = bridge.function(CanvasRenderingContext2D.scale, .{});
    pub const rotate = bridge.function(CanvasRenderingContext2D.rotate, .{});
    pub const translate = bridge.function(CanvasRenderingContext2D.translate, .{});
    pub const transform = bridge.function(CanvasRenderingContext2D.transform, .{});
    pub const setTransform = bridge.function(CanvasRenderingContext2D.setTransform, .{});
    pub const resetTransform = bridge.function(CanvasRenderingContext2D.resetTransform, .{});
    pub const clearRect = bridge.function(CanvasRenderingContext2D.clearRect, .{});
    pub const fillRect = bridge.function(CanvasRenderingContext2D.fillRect, .{});
    pub const strokeRect = bridge.function(CanvasRenderingContext2D.strokeRect, .{});
    pub const beginPath = bridge.function(CanvasRenderingContext2D.beginPath, .{});
    pub const closePath = bridge.function(CanvasRenderingContext2D.closePath, .{ .noop = true });
    pub const moveTo = bridge.function(CanvasRenderingContext2D.moveTo, .{});
    pub const lineTo = bridge.function(CanvasRenderingContext2D.lineTo, .{});
    pub const quadraticCurveTo = bridge.function(CanvasRenderingContext2D.quadraticCurveTo, .{});
    pub const bezierCurveTo = bridge.function(CanvasRenderingContext2D.bezierCurveTo, .{});
    pub const arc = bridge.function(CanvasRenderingContext2D.arc, .{});
    pub const arcTo = bridge.function(CanvasRenderingContext2D.arcTo, .{});
    pub const rect = bridge.function(CanvasRenderingContext2D.rect, .{});
    pub const fill = bridge.function(CanvasRenderingContext2D.fill, .{});
    pub const stroke = bridge.function(CanvasRenderingContext2D.stroke, .{});
    pub const clip = bridge.function(CanvasRenderingContext2D.clip, .{});
    pub const fillText = bridge.function(CanvasRenderingContext2D.fillText, .{});
    pub const strokeText = bridge.function(CanvasRenderingContext2D.strokeText, .{});
};

const testing = @import("../../../testing.zig");
test {
    _ = context2d;
}

test "WebApi: CanvasRenderingContext2D" {
    try testing.htmlRunner("canvas/canvas_rendering_context_2d.html", .{});
}
