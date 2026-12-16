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

// Composed DOM snapshot for the on-demand CSS box renderer. No persistent
// layout tree or animation ticker is added to ordinary browser automation.
const std = @import("std");
const Frame = @import("Frame.zig");
const RenderTree = @import("RenderTree.zig");
const CaptureStyle = @import("CaptureStyle.zig");
const Node = @import("webapi/Node.zig");
const Element = @import("webapi/Element.zig");
const CSS = @import("webapi/CSS.zig");
const CssParser = @import("css/Parser.zig");
const TreeWalker = @import("webapi/TreeWalker.zig");
const Slot = @import("webapi/element/html/Slot.zig");
const URL = @import("URL.zig");
const dump = @import("dump.zig");
const Attribute = @import("webapi/element/Attribute.zig");

// C ABI mirrored in rust/render/scene.rs. Parents precede children; 0 is
// a synthetic document root. kind: 0 element, 1 text, 2 serialized SVG.
pub const Box = extern struct {
    parent: u32,
    kind: u32,
    tag: [*]const u8,
    tag_len: usize,
    text: [*]const u8,
    text_len: usize,
    declarations: [*]const CaptureStyle.Declaration,
    declarations_len: usize,
    scroll_x: f32 = 0,
    scroll_y: f32 = 0,
    // shortcut: pixel X translations only; full transform matrices need renderer support.
    translate_x: f32 = 0,
};

pub const Snapshot = struct { boxes: []const Box, elements: []const ?*Element };

// Inline only resolved paint properties on the export, never on the live DOM.
// Geometry, URLs, definitions and every unrelated declaration remain intact.
fn formatSvgElement(el: *Element, writer: *std.Io.Writer, frame: *Frame) error{ WriteFailed, OutOfMemory }!void {
    if (el._type != .svg) return el.format(writer);
    const arena = frame.local_arena;
    var style: std.Io.Writer.Allocating = .init(arena);
    // usvg's tokenizer stops on a leading empty declaration. Serialize the
    // parsed inline list, replacing paint declarations with their resolved
    // values below rather than leaving duplicate !important declarations.
    if (el.getAttributeInterned("style")) |raw| {
        var declarations = CssParser.parseDeclarationsList(raw);
        declarations: while (declarations.next()) |declaration| {
            inline for (.{ "color", "fill", "stroke", "stop-color", "flood-color", "lighting-color" }) |name| {
                if (std.ascii.eqlIgnoreCase(declaration.name, name)) continue :declarations;
            }
            try style.writer.print("{s}:{s}{s};", .{ declaration.name, declaration.value, if (declaration.important) "!important" else "" });
        }
    }
    const color = try frame._style_manager.svgPaintValue(el, "color", arena);
    inline for (.{ "color", "fill", "stroke", "stop-color", "flood-color", "lighting-color" }) |name| {
        const raw = try frame._style_manager.svgPaintValue(el, name, arena);
        const value = if (std.ascii.eqlIgnoreCase(raw, "currentcolor")) color else raw;
        try style.writer.print("{s}:{s}!important;", .{ name, value });
    }
    try writer.writeByte('<');
    try writer.writeAll(el.getTagNameDump());
    const is_use = el.is(Element.Svg.Graphics.Use) != null;
    for (el._attributes.entries()) |*attr| {
        if (std.ascii.eqlIgnoreCase(attr.name(), "style")) continue;
        if (is_use and std.mem.eql(u8, attr.name(), "xlink:href")) {
            if (el.getAttributeInterned("href") == null) {
                const href: Attribute = .{ ._name = .wrap("href"), ._value = .wrap(attr.value()), ._element = null };
                try writer.print(" {f}", .{href});
            }
            continue;
        }
        try writer.print(" {f}", .{attr});
    }
    const attribute: Attribute = .{ ._name = .wrap("style"), ._value = .wrap(style.written()), ._element = null };
    try writer.print(" {f}>", .{attribute});
}

fn appendSvgSprites(arena: std.mem.Allocator, frame: *Frame, svg: *Element, declarations: *std.ArrayList(CaptureStyle.Declaration)) !void {
    if (frame.page.svg_sprites.count() == 0) return;
    var seen: std.StringHashMapUnmanaged(void) = .empty;
    var walker = TreeWalker.FullExcludeSelf.init(svg.asNode(), .{});
    while (walker.next()) |node| {
        const use = node.is(Element.Svg.Graphics.Use) orelse continue;
        const href = use.asElement().svgAnchorHref() orelse continue;
        const url = Frame.resource_load.svgSpriteUrl(frame, arena, href) orelse continue;
        const sprite = (frame.page.svg_sprites.get(url) orelse continue) orelse continue;
        const path = URL.stripFragment(href);
        const entry = try seen.getOrPut(arena, path);
        if (entry.found_existing) continue;
        const name = try arena.print("-lp-svg-sprite:{s}", .{path});
        try declarations.append(arena, .{ .name = name.ptr, .name_len = name.len, .value = sprite.ptr, .value_len = sprite.len });
        if (seen.count() == 32) break;
    }
}

pub fn collect(arena: std.mem.Allocator, state: RenderTree.State, frame: *Frame) ![]const Box {
    return (try snapshotInner(arena, state, frame, true)).boxes;
}

pub fn snapshot(arena: std.mem.Allocator, state: RenderTree.State, frame: *Frame) !Snapshot {
    return snapshotInner(arena, state, frame, false);
}

fn snapshotInner(arena: std.mem.Allocator, state: RenderTree.State, frame: *Frame, include_frames: bool) !Snapshot {
    const tree: RenderTree = .{ .frame = frame, .state = state, .visual = true };
    var boxes: std.ArrayList(Box) = .empty;
    var elements: std.ArrayList(?*Element) = .empty;
    try elements.append(arena, null);
    const root_tag: []const u8 = if (state.root._type == .document) "document" else "capture";
    try boxes.append(arena, .{ .parent = 0, .kind = 0, .tag = root_tag.ptr, .tag_len = root_tag.len, .text = "", .text_len = 0, .declarations = &.{}, .declarations_len = 0 });
    const Entry = struct { parent: u32, boxed: bool, iter: RenderTree.Slotted };
    var stack: std.ArrayList(Entry) = .empty;
    if (state.root._type == .document or state.root._type == .document_fragment) {
        try stack.append(arena, .{ .parent = 0, .boxed = false, .iter = .init(tree.children(state.root, false)) });
    } else {
        // A one-node iterator preserves the requested root and pruning rules.
        var it = tree.children(state.root.parentNode() orelse state.root, false);
        it.next_node = state.root;
        try stack.append(arena, .{ .parent = 0, .boxed = false, .iter = .init(it) });
    }
    while (stack.items.len > 0) {
        const entry = &stack.items[stack.items.len - 1];
        const child = entry.iter.next() orelse {
            _ = stack.pop();
            continue;
        };
        const parent = entry.parent;
        const parent_boxed = entry.boxed;
        const owner_tree = entry.iter.tree;
        if (stack.items.len == 1 and state.root._type != .document and state.root._type != .document_fragment) entry.iter.fallback.next_node = null;
        if (boxes.items.len >= 65536 or stack.items.len >= 256) return error.CaptureTreeLimit;
        switch (child.what) {
            .text => |text| {
                try boxes.append(arena, .{ .parent = parent, .kind = 1, .tag = "", .tag_len = 0, .text = text.ptr, .text_len = text.len, .declarations = &.{}, .declarations_len = 0 });
                try elements.append(arena, null);
            },
            .element => |display| {
                const el = child.node.subtype(Element);
                const owner = el.ownerFrame(frame) orelse frame;
                const declarations = try owner._style_manager.captureDeclarations(arena, el);
                const tag = el.getTagNameLower();
                var text: []const u8 = "";
                var kind: u32 = 0;
                var replaced = false;
                var menu_select: ?*Element.Html.Select = null;
                var control_width: ?f64 = null;
                var control_height: ?f64 = null;
                var textarea_control = false;
                if (el.getTag() == .svg) {
                    var aw: std.Io.Writer.Allocating = .init(arena);
                    try dump.deep(el.asNode(), .{ .shadow = .skip, .format_element = formatSvgElement }, &aw.writer, owner);
                    text = aw.written();
                    kind = 2;
                    replaced = true;
                } else if (el.is(Element.Html.Select)) |select| {
                    if (select.isMenuList()) {
                        text = select.selectedLabel(owner);
                        menu_select = select;
                        replaced = true;
                    }
                } else if (el.is(Element.Html.Input)) |input| {
                    text = input.getRedactedValue();
                    if (text.len == 0) text = el.getAttributeInterned("placeholder") orelse "";
                    const font_size = owner._style_manager.computedFontSize(el);
                    control_width = input.widgetSize(.width) orelse input.naturalSize(.width, font_size);
                    control_height = input.widgetSize(.height) orelse input.naturalSize(.height, font_size);
                    replaced = true;
                } else if (el.is(Element.Html.TextArea)) |area| {
                    text = try area.getValue(arena);
                    if (text.len == 0) text = el.getAttributeInterned("placeholder") orelse "";
                    const font_size = owner._style_manager.computedFontSize(el);
                    control_width = area.naturalSize(.width, font_size);
                    control_height = area.naturalSize(.height, font_size);
                    textarea_control = true;
                    replaced = true;
                } else if (el.is(Element.Html.Canvas)) |canvas| {
                    text = try canvas.capturePng(arena);
                    kind = 3;
                    replaced = true;
                } else if (el.is(Element.Html.Image)) |image| {
                    if (owner.page.image_data.get(image)) |data| {
                        text = data;
                        kind = 3;
                    } else text = el.getAttributeInterned("alt") orelse "";
                    replaced = true;
                } else if (el.is(Element.Html.IFrame) != null or el.getTag() == .video) {
                    replaced = true;
                }
                // SVG and replaced-element dimensions often live in attributes.
                var attrs: std.ArrayList(CaptureStyle.Declaration) = .empty;
                if (el._type != .html and kind == 0) {
                    try attrs.append(arena, .{ .name = "-lp-foreign", .name_len = "-lp-foreign".len, .value = "1", .value_len = 1 });
                }
                if (control_width) |w| {
                    const value = try arena.print("{d}px", .{w});
                    try attrs.append(arena, .{ .name = "-lp-control-width", .name_len = "-lp-control-width".len, .value = value.ptr, .value_len = value.len });
                }
                if (control_height) |h| {
                    const value = try arena.print("{d}px", .{h});
                    try attrs.append(arena, .{ .name = "-lp-control-height", .name_len = "-lp-control-height".len, .value = value.ptr, .value_len = value.len });
                }
                if (textarea_control) {
                    try attrs.append(arena, .{ .name = "-lp-textarea", .name_len = "-lp-textarea".len, .value = "1", .value_len = 1 });
                }
                switch (owner._style_manager.sizeContainment(el)) {
                    .normal => {},
                    .inline_size => try attrs.append(arena, .{ .name = "-lp-contain-size", .name_len = "-lp-contain-size".len, .value = "inline", .value_len = 6 }),
                    .size => try attrs.append(arena, .{ .name = "-lp-contain-size", .name_len = "-lp-contain-size".len, .value = "size", .value_len = 4 }),
                }
                if (include_frames and kind == 2) try appendSvgSprites(arena, owner, el, &attrs);
                if (menu_select) |select| {
                    const menu_state = if (el.isDisabled()) "disabled" else "enabled";
                    try attrs.append(arena, .{ .name = "-lp-select-menu", .name_len = "-lp-select-menu".len, .value = menu_state.ptr, .value_len = menu_state.len });
                    const labels = try select.captureLabels(owner, arena);
                    try attrs.append(arena, .{ .name = "-lp-select-labels", .name_len = "-lp-select-labels".len, .value = labels.ptr, .value_len = labels.len });
                }
                const has_dim_attrs = (replaced and el.is(Element.Html.Canvas) == null) or el.getTag() == .table or el.getTag() == .td or el.getTag() == .th;
                if (has_dim_attrs) inline for (.{ "width", "height" }) |name| {
                    if (el.getAttributeInterned(name)) |value| try attrs.append(arena, .{ .name = name.ptr, .name_len = name.len, .value = value.ptr, .value_len = value.len });
                };
                if (el.is(Element.Html.Image)) |image| {
                    if (image._natural_width > 0 and image._natural_height > 0) {
                        inline for (.{ "-lp-natural-width", "-lp-natural-height" }, .{ image._natural_width, image._natural_height }) |name, size| {
                            const value = try arena.print("{d}px", .{size});
                            try attrs.append(arena, .{ .name = name.ptr, .name_len = name.len, .value = value.ptr, .value_len = value.len });
                        }
                    } else if (el.getAttributeInterned("width")) |w_attr| {
                        if (el.getAttributeInterned("height")) |h_attr| {
                            if (std.fmt.parseFloat(f64, std.mem.trim(u8, w_attr, &std.ascii.whitespace))) |w_val| {
                                if (std.fmt.parseFloat(f64, std.mem.trim(u8, h_attr, &std.ascii.whitespace))) |h_val| {
                                    if (w_val > 0 and h_val > 0) {
                                        inline for (.{ "-lp-natural-width", "-lp-natural-height" }, .{ w_val, h_val }) |name, size| {
                                            const value = try arena.print("{d}px", .{size});
                                            try attrs.append(arena, .{ .name = name.ptr, .name_len = name.len, .value = value.ptr, .value_len = value.len });
                                        }
                                    }
                                } else |_| {}
                            } else |_| {}
                        }
                    }
                }
                if (el.is(Element.Html.Canvas)) |canvas| {
                    inline for (.{ "-lp-natural-width", "-lp-natural-height" }, .{ canvas.getWidth(), canvas.getHeight() }) |name, size| {
                        const value = try arena.print("{d}px", .{size});
                        try attrs.append(arena, .{ .name = name.ptr, .name_len = name.len, .value = value.ptr, .value_len = value.len });
                    }
                }
                if (el.getTag() == .a) if (el.getAttributeInterned("href")) |href| {
                    const absolute = URL.resolve(arena, owner.base(), href, .{ .encoding = owner.charset }) catch href;
                    try attrs.append(arena, .{ .name = "-lp-href", .name_len = 8, .value = absolute.ptr, .value_len = absolute.len });
                };
                try attrs.appendSlice(arena, declarations);
                const float_placement = owner._style_manager.floatPlacement(el);
                if (float_placement.clear != .none) {
                    const clear_val: []const u8 = switch (float_placement.clear) {
                        .left => "left",
                        .right => "right",
                        .both => "both",
                        .none => unreachable,
                    };
                    try attrs.append(arena, .{ .name = "-lp-clear", .name_len = "-lp-clear".len, .value = clear_val.ptr, .value_len = clear_val.len });
                }
                const index: u32 = @intCast(boxes.items.len);
                const scroll = owner.page_group.element_scroll_positions.get(el);
                var translate_x: f32 = 0;
                for (declarations) |declaration| {
                    if (std.mem.eql(u8, declaration.name[0..declaration.name_len], "transform")) {
                        const x = CSS.parseTranslateX(declaration.value[0..declaration.value_len]);
                        if (std.math.isFinite(x)) translate_x = @floatCast(std.math.clamp(x, -1000000, 1000000));
                    }
                }
                try boxes.append(arena, .{ .parent = parent, .kind = kind, .tag = tag.ptr, .tag_len = tag.len, .text = text.ptr, .text_len = text.len, .declarations = attrs.items.ptr, .declarations_len = attrs.items.len, .scroll_x = if (scroll) |pos| @floatFromInt(pos.x) else 0, .scroll_y = if (scroll) |pos| @floatFromInt(pos.y) else 0, .translate_x = translate_x });
                try elements.append(arena, el);
                if (include_frames) if (el.is(Element.Html.IFrame)) |iframe| {
                    if (iframe._window) |window| {
                        const child_frame = window._frame.get() orelse continue;
                        if (!child_frame.isGoingAway()) {
                            const rect = @import("screenshot.zig").elementLayout(owner, el) orelse continue;
                            const child_viewport = child_frame.getViewport();
                            const child_tree = try arena.create(RenderTree);
                            child_tree.* = .{ .frame = child_frame, .state = .{ .root = child_frame.document.asNode() }, .visual = true };
                            const child_root: u32 = @intCast(boxes.items.len);
                            const viewport = try arena.alloc(CaptureStyle.Declaration, 6);
                            inline for (.{ "-lp-viewport-width", "-lp-viewport-height", "width", "height", "left", "top" }, .{ child_viewport.width, child_viewport.height, child_viewport.width, child_viewport.height, rect.content_x, rect.content_y }, 0..) |name, size, vi| {
                                const value = try arena.print("{d}px", .{size});
                                viewport[vi] = .{ .name = name.ptr, .name_len = name.len, .value = value.ptr, .value_len = value.len };
                            }
                            try boxes.append(arena, .{ .parent = index, .kind = 4, .tag = "document", .tag_len = 8, .text = "", .text_len = 0, .declarations = viewport.ptr, .declarations_len = viewport.len, .scroll_x = @floatFromInt(child_frame.window.getScrollX()), .scroll_y = @floatFromInt(child_frame.window.getScrollY()) });
                            try elements.append(arena, null);
                            try stack.append(arena, .{ .parent = child_root, .boxed = false, .iter = .init(child_tree.children(child_frame.document.asNode(), false)) });
                            continue;
                        }
                    }
                };
                if (!replaced) {
                    const child_boxed = if (owner._style_manager.hasDisplayContents(el)) parent_boxed else (display == .flex or display == .grid);
                    const iter = if (el.is(Slot)) |slot| owner_tree.slotted(slot) else RenderTree.Slotted.init(owner_tree.content(el, child_boxed));
                    try stack.append(arena, .{ .parent = index, .boxed = child_boxed, .iter = iter });
                }
            },
        }
        if (state.root._type != .document and state.root._type != .document_fragment and stack.items.len == 1) break;
    }
    return .{ .boxes = boxes.items, .elements = elements.items };
}

const testing = @import("../testing.zig");
extern "c" fn lp_scene_abi(out: [*]u32) void;

test "browser.capture: rust ABI" {
    var got: [19]u32 = undefined;
    lp_scene_abi(&got);
    const expected = [_]u32{
        @sizeOf(Box),                      @alignOf(Box),                      @offsetOf(Box, "parent"),                    @offsetOf(Box, "kind"),                          @offsetOf(Box, "tag"),                        @offsetOf(Box, "tag_len"),                        @offsetOf(Box, "text"),        @offsetOf(Box, "text_len"), @offsetOf(Box, "declarations"), @offsetOf(Box, "declarations_len"), @offsetOf(Box, "scroll_x"), @offsetOf(Box, "scroll_y"),
        @sizeOf(CaptureStyle.Declaration), @alignOf(CaptureStyle.Declaration), @offsetOf(CaptureStyle.Declaration, "name"), @offsetOf(CaptureStyle.Declaration, "name_len"), @offsetOf(CaptureStyle.Declaration, "value"), @offsetOf(CaptureStyle.Declaration, "value_len"), @offsetOf(Box, "translate_x"),
    };
    try testing.expectEqualSlices(u32, &expected, &got);
}

test "browser.capture: composed boxes include decorative SVG and current form values" {
    const frame = try testing.createFrame();
    defer testing.test_session.closeAllPages();
    const doc = frame.window._document;
    const root = try doc.createElement("div", null, frame);
    try Frame.parse.htmlAsChildren(frame, root.asNode(),
        \\<div style="display:flex;gap:12px"><span>Label</span><svg aria-hidden="true" width="16" height="16"><path d="M0 0 L16 16"/></svg><input placeholder="Email"><div style="display:none">hidden</div></div><p aria-hidden="true">Decoration</p>
    );
    const boxes = try collect(testing.arena_allocator, .{ .root = root.asNode() }, frame);
    var svgs: usize = 0;
    var input: ?*Element = null;
    var decoration = false;
    for (boxes) |b| {
        if (b.kind == 2) svgs += 1;
        if (std.mem.eql(u8, b.text[0..b.text_len], "Decoration")) decoration = true;
        try testing.expectEqual(false, std.mem.eql(u8, b.text[0..b.text_len], "hidden"));
    }
    try testing.expectEqual(1, svgs);
    try testing.expectEqual(true, decoration);
    input = root.asNode().firstChild().?.lastChild().?.previousSibling().?.is(Element);
    try input.?.is(Element.Html.Input).?.setValue("updated@studio.dev", frame);
    const updated = try collect(testing.arena_allocator, .{ .root = root.asNode() }, frame);
    var found = false;
    for (updated) |b| if (std.mem.eql(u8, b.text[0..b.text_len], "updated@studio.dev")) {
        found = true;
    };
    try testing.expectEqual(true, found);
}
