// Copyright (C) 2023-2026  Lightpanda (Selecy SAS)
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

// Raw capture properties share StyleManager's indexed cascade. Values are
// resolved and parsed only when a capture requests a CSS box tree.
const std = @import("std");
const color = @import("color.zig");
const properties = @import("css/properties.zig");

pub const Declared = struct {
    display: ??[]const u8 = null,
    position: ??[]const u8 = null,
    float: ??[]const u8 = null,
    top: ??[]const u8 = null,
    right: ??[]const u8 = null,
    bottom: ??[]const u8 = null,
    left: ??[]const u8 = null,
    width: ??[]const u8 = null,
    height: ??[]const u8 = null,
    @"min-width": ??[]const u8 = null,
    @"min-height": ??[]const u8 = null,
    @"max-width": ??[]const u8 = null,
    @"max-height": ??[]const u8 = null,
    @"box-sizing": ??[]const u8 = null,
    appearance: ??[]const u8 = null,
    @"margin-top": ??[]const u8 = null,
    @"margin-right": ??[]const u8 = null,
    @"margin-bottom": ??[]const u8 = null,
    @"margin-left": ??[]const u8 = null,
    @"padding-top": ??[]const u8 = null,
    @"padding-right": ??[]const u8 = null,
    @"padding-bottom": ??[]const u8 = null,
    @"padding-left": ??[]const u8 = null,
    @"flex-direction": ??[]const u8 = null,
    @"flex-wrap": ??[]const u8 = null,
    @"flex-grow": ??[]const u8 = null,
    @"flex-shrink": ??[]const u8 = null,
    @"flex-basis": ??[]const u8 = null,
    @"justify-content": ??[]const u8 = null,
    @"align-items": ??[]const u8 = null,
    @"align-content": ??[]const u8 = null,
    @"align-self": ??[]const u8 = null,
    @"justify-items": ??[]const u8 = null,
    @"justify-self": ??[]const u8 = null,
    @"row-gap": ??[]const u8 = null,
    @"column-gap": ??[]const u8 = null,
    @"grid-template-columns": ??[]const u8 = null,
    @"grid-template-rows": ??[]const u8 = null,
    @"grid-auto-columns": ??[]const u8 = null,
    @"grid-auto-rows": ??[]const u8 = null,
    @"grid-auto-flow": ??[]const u8 = null,
    @"grid-column": ??[]const u8 = null,
    @"grid-row": ??[]const u8 = null,
    @"aspect-ratio": ??[]const u8 = null,
    @"overflow-x": ??[]const u8 = null,
    @"overflow-y": ??[]const u8 = null,
    color: ??[]const u8 = null,
    fill: ??[]const u8 = null,
    stroke: ??[]const u8 = null,
    @"stop-color": ??[]const u8 = null,
    @"flood-color": ??[]const u8 = null,
    @"lighting-color": ??[]const u8 = null,
    @"background-color": ??[]const u8 = null,
    @"background-image": ??[]const u8 = null,
    @"background-clip": ??[]const u8 = null,
    @"outline-width": ??[]const u8 = null,
    @"outline-style": ??[]const u8 = null,
    @"outline-color": ??[]const u8 = null,
    @"outline-offset": ??[]const u8 = null,
    @"border-top-width": ??[]const u8 = null,
    @"border-right-width": ??[]const u8 = null,
    @"border-bottom-width": ??[]const u8 = null,
    @"border-left-width": ??[]const u8 = null,
    @"border-top-color": ??[]const u8 = null,
    @"border-right-color": ??[]const u8 = null,
    @"border-bottom-color": ??[]const u8 = null,
    @"border-left-color": ??[]const u8 = null,
    @"border-top-style": ??[]const u8 = null,
    @"border-right-style": ??[]const u8 = null,
    @"border-bottom-style": ??[]const u8 = null,
    @"border-left-style": ??[]const u8 = null,
    @"border-top-left-radius": ??[]const u8 = null,
    @"border-top-right-radius": ??[]const u8 = null,
    @"border-bottom-right-radius": ??[]const u8 = null,
    @"border-bottom-left-radius": ??[]const u8 = null,
    @"font-size": ??[]const u8 = null,
    @"font-weight": ??[]const u8 = null,
    @"font-style": ??[]const u8 = null,
    @"font-family": ??[]const u8 = null,
    @"line-height": ??[]const u8 = null,
    @"letter-spacing": ??[]const u8 = null,
    @"text-align": ??[]const u8 = null,
    @"text-decoration-line": ??[]const u8 = null,
    @"text-transform": ??[]const u8 = null,
    transform: ??[]const u8 = null,
    @"white-space": ??[]const u8 = null,
    @"overflow-wrap": ??[]const u8 = null,
    @"word-break": ??[]const u8 = null,
    opacity: ??[]const u8 = null,
    visibility: ??[]const u8 = null,
    @"z-index": ??[]const u8 = null,

    pub const names = std.meta.fieldNames(Declared);

    pub fn apply(self: *Declared, id: properties.Id, value: []const u8) void {
        inline for (names) |field| {
            if (id == @field(properties.Id, field)) {
                @field(self, field) = value;
                return;
            }
        }
    }
};
pub const Computed = struct {
    display: ?[]const u8 = null,
    position: ?[]const u8 = null,
    float: ?[]const u8 = null,
    top: ?[]const u8 = null,
    right: ?[]const u8 = null,
    bottom: ?[]const u8 = null,
    left: ?[]const u8 = null,
    width: ?[]const u8 = null,
    height: ?[]const u8 = null,
    @"min-width": ?[]const u8 = null,
    @"min-height": ?[]const u8 = null,
    @"max-width": ?[]const u8 = null,
    @"max-height": ?[]const u8 = null,
    @"box-sizing": ?[]const u8 = null,
    appearance: ?[]const u8 = null,
    @"margin-top": ?[]const u8 = null,
    @"margin-right": ?[]const u8 = null,
    @"margin-bottom": ?[]const u8 = null,
    @"margin-left": ?[]const u8 = null,
    @"padding-top": ?[]const u8 = null,
    @"padding-right": ?[]const u8 = null,
    @"padding-bottom": ?[]const u8 = null,
    @"padding-left": ?[]const u8 = null,
    @"flex-direction": ?[]const u8 = null,
    @"flex-wrap": ?[]const u8 = null,
    @"flex-grow": ?[]const u8 = null,
    @"flex-shrink": ?[]const u8 = null,
    @"flex-basis": ?[]const u8 = null,
    @"justify-content": ?[]const u8 = null,
    @"align-items": ?[]const u8 = null,
    @"align-content": ?[]const u8 = null,
    @"align-self": ?[]const u8 = null,
    @"justify-items": ?[]const u8 = null,
    @"justify-self": ?[]const u8 = null,
    @"row-gap": ?[]const u8 = null,
    @"column-gap": ?[]const u8 = null,
    @"grid-template-columns": ?[]const u8 = null,
    @"grid-template-rows": ?[]const u8 = null,
    @"grid-auto-columns": ?[]const u8 = null,
    @"grid-auto-rows": ?[]const u8 = null,
    @"grid-auto-flow": ?[]const u8 = null,
    @"grid-column": ?[]const u8 = null,
    @"grid-row": ?[]const u8 = null,
    @"aspect-ratio": ?[]const u8 = null,
    @"overflow-x": ?[]const u8 = null,
    @"overflow-y": ?[]const u8 = null,
    color: ?[]const u8 = null,
    fill: ?[]const u8 = null,
    stroke: ?[]const u8 = null,
    @"stop-color": ?[]const u8 = null,
    @"flood-color": ?[]const u8 = null,
    @"lighting-color": ?[]const u8 = null,
    @"background-color": ?[]const u8 = null,
    @"background-image": ?[]const u8 = null,
    @"background-clip": ?[]const u8 = null,
    @"outline-width": ?[]const u8 = null,
    @"outline-style": ?[]const u8 = null,
    @"outline-color": ?[]const u8 = null,
    @"outline-offset": ?[]const u8 = null,
    @"border-top-width": ?[]const u8 = null,
    @"border-right-width": ?[]const u8 = null,
    @"border-bottom-width": ?[]const u8 = null,
    @"border-left-width": ?[]const u8 = null,
    @"border-top-color": ?[]const u8 = null,
    @"border-right-color": ?[]const u8 = null,
    @"border-bottom-color": ?[]const u8 = null,
    @"border-left-color": ?[]const u8 = null,
    @"border-top-style": ?[]const u8 = null,
    @"border-right-style": ?[]const u8 = null,
    @"border-bottom-style": ?[]const u8 = null,
    @"border-left-style": ?[]const u8 = null,
    @"border-top-left-radius": ?[]const u8 = null,
    @"border-top-right-radius": ?[]const u8 = null,
    @"border-bottom-right-radius": ?[]const u8 = null,
    @"border-bottom-left-radius": ?[]const u8 = null,
    @"font-size": ?[]const u8 = null,
    @"font-weight": ?[]const u8 = null,
    @"font-style": ?[]const u8 = null,
    @"font-family": ?[]const u8 = null,
    @"line-height": ?[]const u8 = null,
    @"letter-spacing": ?[]const u8 = null,
    @"text-align": ?[]const u8 = null,
    @"text-decoration-line": ?[]const u8 = null,
    @"text-transform": ?[]const u8 = null,
    transform: ?[]const u8 = null,
    @"white-space": ?[]const u8 = null,
    @"overflow-wrap": ?[]const u8 = null,
    @"word-break": ?[]const u8 = null,
    opacity: ?[]const u8 = null,
    visibility: ?[]const u8 = null,
    @"z-index": ?[]const u8 = null,
};

pub const Declaration = extern struct {
    name: [*]const u8,
    name_len: usize,
    value: [*]const u8,
    value_len: usize,
};

// Expand shorthands before cascading so longhands compete individually,
// including !important and declaration order. The hot headless path does not
// call this: its property list and allocation behavior stay unchanged.
pub fn expand(slots: anytype, id: properties.Id, value: []const u8, important: bool) bool {
    switch (id) {
        .@"-webkit-background-clip" => {
            slots.apply(.@"background-clip", value, important);
            return true;
        },
        // Legacy name alias (CSS Text 3).
        .@"word-wrap" => {
            slots.apply(.@"overflow-wrap", value, important);
            return true;
        },
        .@"background-image" => return !deferred(value) and !imageValue(value),
        .@"background-clip" => return !deferred(value) and !clipValue(value),
        .@"background-color" => return !deferred(value) and !colorValue(value),
        .padding => return quad(slots, "padding", "", value, important),
        .margin => return quad(slots, "margin", "", value, important),
        .inset => return quad(slots, "", "", value, important),
        .@"border-width" => return quad(slots, "border", "-width", value, important),
        .@"border-style" => return quad(slots, "border", "-style", value, important),
        .@"border-color" => return quad(slots, "border", "-color", value, important),
        .@"border-radius" => {
            const v = words(value) orelse return true;
            const corners = .{
                properties.Id.@"border-top-left-radius",
                properties.Id.@"border-top-right-radius",
                properties.Id.@"border-bottom-right-radius",
                properties.Id.@"border-bottom-left-radius",
            };
            const indexes = switch (v.len) {
                1 => [4]usize{ 0, 0, 0, 0 },
                2 => [4]usize{ 0, 1, 0, 1 },
                3 => [4]usize{ 0, 1, 2, 1 },
                else => [4]usize{ 0, 1, 2, 3 },
            };
            inline for (corners, 0..) |corner, i| slots.apply(corner, v.values[indexes[i]], important);
            return true;
        },
        .gap, .@"grid-gap" => {
            const v = words(value) orelse return true;
            if (v.len > 2) return true;
            slots.apply(.@"row-gap", v.values[0], important);
            slots.apply(.@"column-gap", v.values[if (v.len == 2) 1 else 0], important);
            return true;
        },
        .outline => {
            inline for (.{ "inherit", "initial", "unset" }) |keyword| {
                if (std.ascii.eqlIgnoreCase(value, keyword)) {
                    inline for (.{ properties.Id.@"outline-width", properties.Id.@"outline-style", properties.Id.@"outline-color" }) |field| slots.apply(field, value, important);
                    return true;
                }
            }
            slots.apply(.@"outline-width", "medium", important);
            slots.apply(.@"outline-style", "none", important);
            slots.apply(.@"outline-color", "auto", important);
            const v = words(value) orelse return true;
            for (v.values[0..v.len]) |word| {
                if (std.mem.eql(u8, word, "none") or std.mem.eql(u8, word, "solid") or std.mem.eql(u8, word, "dashed") or std.mem.eql(u8, word, "dotted") or std.mem.eql(u8, word, "auto") or std.mem.eql(u8, word, "double") or std.mem.eql(u8, word, "groove") or std.mem.eql(u8, word, "ridge") or std.mem.eql(u8, word, "inset") or std.mem.eql(u8, word, "outset")) {
                    slots.apply(.@"outline-style", word, important);
                } else if (std.mem.eql(u8, word, "thin") or std.mem.eql(u8, word, "medium") or std.mem.eql(u8, word, "thick") or (word.len > 0 and (std.ascii.isDigit(word[0]) or word[0] == '.'))) {
                    slots.apply(.@"outline-width", word, important);
                } else slots.apply(.@"outline-color", word, important);
            }
            return true;
        },
        .border => {
            inline for (.{ "top", "right", "bottom", "left" }) |side| border(slots, side, value, important);
            return true;
        },
        .@"border-top" => {
            border(slots, "top", value, important);
            return true;
        },
        .@"border-right" => {
            border(slots, "right", value, important);
            return true;
        },
        .@"border-bottom" => {
            border(slots, "bottom", value, important);
            return true;
        },
        .@"border-left" => {
            border(slots, "left", value, important);
            return true;
        },
        .flex => {
            if (std.ascii.eqlIgnoreCase(value, "none")) {
                slots.apply(.@"flex-grow", "0", important);
                slots.apply(.@"flex-shrink", "0", important);
                slots.apply(.@"flex-basis", "auto", important);
                return true;
            }
            if (std.ascii.eqlIgnoreCase(value, "auto")) {
                slots.apply(.@"flex-grow", "1", important);
                slots.apply(.@"flex-shrink", "1", important);
                slots.apply(.@"flex-basis", "auto", important);
                return true;
            }
            const v = words(value) orelse return true;
            if (v.len == 1 and isNumber(v.values[0])) {
                slots.apply(.@"flex-grow", v.values[0], important);
                slots.apply(.@"flex-shrink", "1", important);
                slots.apply(.@"flex-basis", "0%", important);
            } else if (v.len == 3) {
                slots.apply(.@"flex-grow", v.values[0], important);
                slots.apply(.@"flex-shrink", v.values[1], important);
                slots.apply(.@"flex-basis", v.values[2], important);
            }
            return true;
        },
        .background => {
            if (backgroundLonghands(value)) |bg| {
                slots.apply(.@"background-image", bg.image, important);
                slots.apply(.@"background-color", bg.color, important);
                slots.apply(.@"background-clip", bg.clip, important);
            }
            return true;
        },
        .@"text-decoration" => {
            slots.apply(.@"text-decoration-line", value, important);
            return true;
        },
        else => return false,
    }
}

pub fn deferred(value: []const u8) bool {
    if (std.mem.find(u8, value, "var(") != null) return true;
    inline for (.{ "inherit", "initial", "unset", "revert", "revert-layer" }) |keyword| {
        if (std.ascii.eqlIgnoreCase(value, keyword)) return true;
    }
    return false;
}

fn colorValue(value: []const u8) bool {
    return colorValueAt(value, 0);
}

fn colorValueAt(value: []const u8, depth: u8) bool {
    if (depth > 8) return false;
    if (std.ascii.eqlIgnoreCase(value, "currentcolor") or std.ascii.eqlIgnoreCase(value, "transparent")) return true;
    var named: [64]u8 = undefined;
    if (value.len <= named.len) {
        if (color.RGBA.parse(std.ascii.lowerString(&named, value))) |_| return true else |_| {}
    }
    // Keep the renderer's existing functional colors; numeric rgb/hsl values
    // can be checked here without introducing a second CSS color engine.
    inline for (.{ "rgb(", "rgba(", "hsl(", "hsla(" }) |prefix| {
        if (std.ascii.startsWithIgnoreCase(value, prefix) and std.mem.endsWith(u8, value, ")")) {
            return numericColor(value[prefix.len .. value.len - 1], prefix[0] == 'h');
        }
    }
    const prefix = "color-mix(";
    if (!std.mem.startsWith(u8, value, prefix) or !std.mem.endsWith(u8, value, ")")) return false;
    const body = value[prefix.len .. value.len - 1];
    var parts: [3][]const u8 = undefined;
    var count: usize = 0;
    var nesting: usize = 0;
    var start: usize = 0;
    for (0..body.len + 1) |i| {
        const c: u8 = if (i == body.len) ',' else body[i];
        if (c == '(') nesting += 1;
        if (c == ')') {
            if (nesting == 0) return false;
            nesting -= 1;
        }
        if (c == ',' and nesting == 0) {
            if (count == parts.len) return false;
            parts[count] = std.mem.trim(u8, body[start..i], css_whitespace);
            count += 1;
            start = i + 1;
        }
    }
    if (nesting != 0 or count != 3 or !std.ascii.eqlIgnoreCase(parts[0], "in srgb")) return false;
    var weights: [2]?f32 = .{ null, null };
    for (parts[1..], 0..) |part, i| {
        const tokens = words(part) orelse return false;
        if (tokens.len > 2 or !colorValueAt(tokens.values[0], depth + 1)) return false;
        if (tokens.len == 2) {
            const p = tokens.values[1];
            if (!std.mem.endsWith(u8, p, "%")) return false;
            const n = std.fmt.parseFloat(f32, p[0 .. p.len - 1]) catch return false;
            if (!std.math.isFinite(n) or n < 0 or n > 100) return false;
            weights[i] = n / 100;
        }
    }
    const a = weights[0] orelse if (weights[1]) |b| 1 - b else 0.5;
    const b = weights[1] orelse 1 - a;
    return a + b > 0;
}

fn numericColor(body: []const u8, hsl: bool) bool {
    var channels: [4][]const u8 = undefined;
    var count: usize = 0;
    const legacy = std.mem.findScalar(u8, body, ',') != null;
    if (legacy) {
        var it = std.mem.splitScalar(u8, body, ',');
        while (it.next()) |part| {
            if (count == channels.len) return false;
            channels[count] = std.mem.trim(u8, part, css_whitespace);
            count += 1;
        }
    } else {
        var parts = std.mem.splitScalar(u8, body, '/');
        var it = std.mem.tokenizeAny(u8, parts.next().?, css_whitespace);
        while (it.next()) |part| {
            if (count == 3) return false;
            channels[count] = part;
            count += 1;
        }
        if (count != 3) return false;
        if (parts.next()) |alpha| {
            channels[count] = std.mem.trim(u8, alpha, css_whitespace);
            count += 1;
        }
        if (parts.next() != null) return false;
    }
    if (count != 3 and count != 4) return false;
    for (channels[0..count], 0..) |token, i| {
        const percent = std.mem.endsWith(u8, token, "%");
        var number = if (percent) token[0 .. token.len - 1] else token;
        if (hsl and i == 0) {
            if (percent) return false;
            for ([_][]const u8{ "deg", "grad", "rad", "turn" }) |unit| {
                if (std.ascii.endsWithIgnoreCase(number, unit)) {
                    number = number[0 .. number.len - unit.len];
                    break;
                }
            }
        } else if (hsl and i < 3 and !percent) return false;
        if (legacy and !hsl and i < 3 and percent != std.mem.endsWith(u8, channels[0], "%")) return false;
        const n = std.fmt.parseFloat(f32, number) catch return false;
        if (!std.math.isFinite(n)) return false;
    }
    return true;
}

fn clipValue(value: []const u8) bool {
    return clipKeyword(value) != null;
}

fn clipKeyword(value: []const u8) ?[]const u8 {
    inline for (.{ "border-box", "padding-box", "content-box", "text" }) |keyword| {
        if (std.ascii.eqlIgnoreCase(value, keyword)) return keyword;
    }
    return null;
}

fn imageValue(value: []const u8) bool {
    if (std.ascii.eqlIgnoreCase(value, "none")) return true;
    if (std.ascii.startsWithIgnoreCase(value, "url(") and std.mem.endsWith(u8, value, ")")) return true;
    return gradient(value) != null;
}

pub fn validBackgroundDeclaration(name: []const u8, value: []const u8) bool {
    if (value.len == 0 or deferred(value)) return true;
    if (std.ascii.eqlIgnoreCase(name, "background")) return background(value) != null;
    if (std.ascii.eqlIgnoreCase(name, "background-image")) return imageValue(value);
    if (std.ascii.eqlIgnoreCase(name, "background-color")) return colorValue(value);
    if (std.ascii.eqlIgnoreCase(name, "background-clip") or std.ascii.eqlIgnoreCase(name, "-webkit-background-clip")) return clipValue(value);
    return true;
}

pub const Background = struct { image: []const u8 = "none", color: []const u8 = "transparent", clip: []const u8 = "border-box" };
pub const background_names = .{ "background-image", "background-color", "background-clip" };

pub fn backgroundLonghands(value: []const u8) ?Background {
    if (deferred(value)) return .{ .image = value, .color = value, .clip = value };
    return background(value);
}
fn background(value: []const u8) ?Background {
    const parts = words(value) orelse return null;
    var bg: Background = .{};
    var has_image = false;
    var has_color = false;
    for (parts.values[0..parts.len]) |part| {
        if (imageValue(part) and !has_image) {
            bg.image = if (std.ascii.eqlIgnoreCase(part, "none")) "none" else part;
            has_image = true;
        } else if (colorValue(part) and !has_color) {
            bg.color = part;
            has_color = true;
        } else if (clipValue(part)) {
            bg.clip = clipKeyword(part).?;
        } else return null;
    }
    return bg;
}

// Shorthand var() values have competed as longhands already. Separate them
// after substitution; an invalid computed value falls back to its initial value.
pub fn resolvedBackground(name: []const u8, value: []const u8) ?[]const u8 {
    if (deferred(value)) return value;
    if (std.mem.eql(u8, name, "background-image")) return if (background(value)) |bg| bg.image else null;
    if (std.mem.eql(u8, name, "background-color")) return if (background(value)) |bg| bg.color else null;
    if (std.mem.eql(u8, name, "background-clip")) {
        if (clipKeyword(value)) |clip| return clip;
        return if (background(value)) |bg| bg.clip else null;
    }
    return value;
}

pub const GradientStop = struct { color: []const u8, position: ?[]const u8 = null };
pub const Gradient = struct { angle: []const u8 = "180deg", stops: [16]GradientStop = undefined, len: usize = 0 };

// shortcut: one linear layer with percent stops; extend for a caller requiring
// another gradient grammar, never approximate it as a solid rectangle.
pub fn gradient(value: []const u8) ?Gradient {
    const prefix = "linear-gradient(";
    if (!std.ascii.startsWithIgnoreCase(value, prefix) or !std.mem.endsWith(u8, value, ")")) return null;
    const body = value[prefix.len .. value.len - 1];
    var result: Gradient = .{};
    var depth: usize = 0;
    var start: usize = 0;
    var first = true;
    for (0..body.len + 1) |i| {
        const c: u8 = if (i == body.len) ',' else body[i];
        if (c == '(') depth += 1;
        if (c == ')') {
            if (depth == 0) return null;
            depth -= 1;
        }
        if (c != ',' or depth != 0) continue;
        const part = std.mem.trim(u8, body[start..i], css_whitespace);
        start = i + 1;
        if (first and i < body.len and angleValue(part)) {
            result.angle = part;
            first = false;
            continue;
        }
        first = false;
        const stop = words(part) orelse return null;
        if (stop.len > 2 or !colorValue(stop.values[0]) or result.len == result.stops.len) return null;
        const position = if (stop.len == 2) stop.values[1] else null;
        if (position) |p| {
            if (!std.mem.endsWith(u8, p, "%")) return null;
            const n = std.fmt.parseFloat(f32, p[0 .. p.len - 1]) catch return null;
            if (!std.math.isFinite(n) or @abs(n) > 1000000) return null;
        }
        result.stops[result.len] = .{ .color = stop.values[0], .position = position };
        result.len += 1;
    }
    return if (depth == 0 and result.len >= 2) result else null;
}

fn angleValue(value: []const u8) bool {
    inline for (.{ "deg", "rad", "turn" }) |unit| {
        if (std.ascii.endsWithIgnoreCase(value, unit)) {
            const n = std.fmt.parseFloat(f32, value[0 .. value.len - unit.len]) catch return false;
            return std.math.isFinite(n) and @abs(n) <= 1000000;
        }
    }
    return false;
}

const Words = struct { values: [4][]const u8 = undefined, len: usize = 0 };
const css_whitespace = " \t\n\r\x0c";
fn words(value: []const u8) ?Words {
    var result: Words = .{};
    var start: usize = 0;
    var depth: usize = 0;
    for (value, 0..) |c, i| {
        if (c == '(') depth += 1;
        if (c == ')' and depth > 0) depth -= 1;
        if (std.mem.findScalar(u8, css_whitespace, c) != null and depth == 0) {
            if (i > start) {
                if (result.len == 4) return null;
                result.values[result.len] = value[start..i];
                result.len += 1;
            }
            start = i + 1;
        }
    }
    if (start < value.len) {
        if (result.len == 4) return null;
        result.values[result.len] = value[start..];
        result.len += 1;
    }
    return if (result.len == 0) null else result;
}

fn quad(slots: anytype, comptime prefix: []const u8, comptime suffix: []const u8, value: []const u8, important: bool) bool {
    const v = words(value) orelse return true;
    const indexes = switch (v.len) {
        1 => [4]usize{ 0, 0, 0, 0 },
        2 => [4]usize{ 0, 1, 0, 1 },
        3 => [4]usize{ 0, 1, 2, 1 },
        else => [4]usize{ 0, 1, 2, 3 },
    };
    inline for (.{ "top", "right", "bottom", "left" }, 0..) |side, i| slots.apply(@field(properties.Id, (if (prefix.len == 0) side else prefix ++ "-" ++ side) ++ suffix), v.values[indexes[i]], important);
    return true;
}

fn border(slots: anytype, comptime side: []const u8, value: []const u8, important: bool) void {
    slots.apply(@field(properties.Id, "border-" ++ side ++ "-width"), "medium", important);
    slots.apply(@field(properties.Id, "border-" ++ side ++ "-style"), "none", important);
    slots.apply(@field(properties.Id, "border-" ++ side ++ "-color"), "currentcolor", important);
    const v = words(value) orelse return;
    for (v.values[0..v.len]) |word| {
        if (std.mem.eql(u8, word, "none") or std.mem.eql(u8, word, "solid") or std.mem.eql(u8, word, "dashed") or std.mem.eql(u8, word, "dotted") or std.mem.eql(u8, word, "hidden")) {
            slots.apply(@field(properties.Id, "border-" ++ side ++ "-style"), word, important);
        } else if (std.mem.eql(u8, word, "thin") or std.mem.eql(u8, word, "medium") or std.mem.eql(u8, word, "thick") or (word.len > 0 and std.ascii.isDigit(word[0]))) {
            slots.apply(@field(properties.Id, "border-" ++ side ++ "-width"), word, important);
        } else slots.apply(@field(properties.Id, "border-" ++ side ++ "-color"), word, important);
    }
}

fn isNumber(value: []const u8) bool {
    _ = std.fmt.parseFloat(f32, value) catch return false;
    return true;
}

test "CaptureStyle: gradient functional colors and CSS whitespace" {
    try std.testing.expect(gradient("linear-gradient(color-mix(nope),blue)") == null);
    try std.testing.expect(gradient("linear-gradient(color-mix(in srgb,red 0%,blue 0%),blue)") == null);
    try std.testing.expect(gradient("linear-gradient(color-mix(in srgb,rgb(1 2 3 4),blue),blue)") == null);
    try std.testing.expect(gradient("linear-gradient(color-mix(in srgb, rgb(0, 0, 0) 25%, transparent),blue)") != null);
    try std.testing.expect(validBackgroundDeclaration("background-image", "var(--gradient)"));
    try std.testing.expect(resolvedBackground("background-image", "linear-gradient(color-mix(nope),blue)") == null);
    const parsed = gradient("linear-gradient(rgb(10, 20, 30)\t0%,blue\x0c100%)").?;
    try std.testing.expectEqualStrings("0%", parsed.stops[0].position.?);
    try std.testing.expectEqualStrings("100%", parsed.stops[1].position.?);
}
