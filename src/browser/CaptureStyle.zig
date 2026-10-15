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
    @"background-color": ??[]const u8 = null,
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
    opacity: ??[]const u8 = null,
    visibility: ??[]const u8 = null,
    @"z-index": ??[]const u8 = null,

    pub const names = std.meta.fieldNames(Declared);

    pub fn apply(self: *Declared, name: []const u8, value: []const u8) void {
        inline for (names) |field| {
            if (std.ascii.eqlIgnoreCase(field, name)) {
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
    @"background-color": ?[]const u8 = null,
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
pub fn expand(slots: anytype, name: []const u8, value: []const u8, important: bool) bool {
    if (std.ascii.eqlIgnoreCase(name, "padding")) return quad(slots, "padding", "", value, important);
    if (std.ascii.eqlIgnoreCase(name, "margin")) return quad(slots, "margin", "", value, important);
    inline for (.{ "width", "style", "color" }) |suffix| {
        if (std.ascii.eqlIgnoreCase(name, "border-" ++ suffix)) return quad(slots, "border", "-" ++ suffix, value, important);
    }
    if (std.ascii.eqlIgnoreCase(name, "border-radius")) {
        const v = words(value) orelse return true;
        const corners = .{ "top-left", "top-right", "bottom-right", "bottom-left" };
        const indexes = switch (v.len) {
            1 => [4]usize{ 0, 0, 0, 0 },
            2 => [4]usize{ 0, 1, 0, 1 },
            3 => [4]usize{ 0, 1, 2, 1 },
            else => [4]usize{ 0, 1, 2, 3 },
        };
        inline for (corners, 0..) |corner, i| slots.apply("border-" ++ corner ++ "-radius", v.values[indexes[i]], important);
        return true;
    }
    if (std.ascii.eqlIgnoreCase(name, "gap") or std.ascii.eqlIgnoreCase(name, "grid-gap")) {
        const v = words(value) orelse return true;
        if (v.len > 2) return true;
        slots.apply("row-gap", v.values[0], important);
        slots.apply("column-gap", v.values[if (v.len == 2) 1 else 0], important);
        return true;
    }
    if (std.ascii.eqlIgnoreCase(name, "border")) {
        inline for (.{ "top", "right", "bottom", "left" }) |side| border(slots, side, value, important);
        return true;
    }
    inline for (.{ "top", "right", "bottom", "left" }) |side| {
        if (std.ascii.eqlIgnoreCase(name, "border-" ++ side)) {
            border(slots, side, value, important);
            return true;
        }
    }
    if (std.ascii.eqlIgnoreCase(name, "flex")) {
        if (std.ascii.eqlIgnoreCase(value, "none")) {
            slots.apply("flex-grow", "0", important);
            slots.apply("flex-shrink", "0", important);
            slots.apply("flex-basis", "auto", important);
            return true;
        }
        if (std.ascii.eqlIgnoreCase(value, "auto")) {
            slots.apply("flex-grow", "1", important);
            slots.apply("flex-shrink", "1", important);
            slots.apply("flex-basis", "auto", important);
            return true;
        }
        const v = words(value) orelse return true;
        if (v.len == 1 and isNumber(v.values[0])) {
            slots.apply("flex-grow", v.values[0], important);
            slots.apply("flex-shrink", "1", important);
            slots.apply("flex-basis", "0%", important);
        } else if (v.len == 3) {
            slots.apply("flex-grow", v.values[0], important);
            slots.apply("flex-shrink", v.values[1], important);
            slots.apply("flex-basis", v.values[2], important);
        }
        return true;
    }
    if (std.ascii.eqlIgnoreCase(name, "background")) {
        slots.apply("background-color", value, important);
        return true;
    }
    if (std.ascii.eqlIgnoreCase(name, "text-decoration")) {
        slots.apply("text-decoration-line", value, important);
        return true;
    }
    return false;
}

const Words = struct { values: [4][]const u8 = undefined, len: usize = 0 };
fn words(value: []const u8) ?Words {
    var result: Words = .{};
    var start: usize = 0;
    var depth: usize = 0;
    for (value, 0..) |c, i| {
        if (c == '(') depth += 1;
        if (c == ')' and depth > 0) depth -= 1;
        if (std.ascii.isWhitespace(c) and depth == 0) {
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
    inline for (.{ "top", "right", "bottom", "left" }, 0..) |side, i| slots.apply(prefix ++ "-" ++ side ++ suffix, v.values[indexes[i]], important);
    return true;
}

fn border(slots: anytype, comptime side: []const u8, value: []const u8, important: bool) void {
    slots.apply("border-" ++ side ++ "-width", "medium", important);
    slots.apply("border-" ++ side ++ "-style", "none", important);
    slots.apply("border-" ++ side ++ "-color", "currentcolor", important);
    const v = words(value) orelse return;
    for (v.values[0..v.len]) |word| {
        if (std.mem.eql(u8, word, "none") or std.mem.eql(u8, word, "solid") or std.mem.eql(u8, word, "dashed") or std.mem.eql(u8, word, "dotted") or std.mem.eql(u8, word, "hidden")) {
            slots.apply("border-" ++ side ++ "-style", word, important);
        } else if (std.mem.eql(u8, word, "thin") or std.mem.eql(u8, word, "medium") or std.mem.eql(u8, word, "thick") or (word.len > 0 and std.ascii.isDigit(word[0]))) {
            slots.apply("border-" ++ side ++ "-width", word, important);
        } else slots.apply("border-" ++ side ++ "-color", word, important);
    }
}

fn isNumber(value: []const u8) bool {
    _ = std.fmt.parseFloat(f32, value) catch return false;
    return true;
}
