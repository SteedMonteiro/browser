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

const std = @import("std");
const lp = @import("lightpanda");

const js = @import("../js/js.zig");

const Page = @import("../Page.zig");
const Frame = @import("../Frame.zig");
const screenshot = @import("../screenshot.zig");

const Element = @import("Element.zig");
const DOMRect = @import("DOMRect.zig");
const Factory = @import("../Factory.zig");

const log = lp.log;

pub fn registerTypes() []const type {
    return &.{
        ResizeObserver,
        ResizeObserverEntry,
        ResizeObserverSize,
    };
}

const ResizeObserver = @This();

_rc: lp.RC = .{},
_arena: *lp.Arena,
_callback: js.Function.Global,
_observations: std.ArrayList(Observation) = .empty,

const Observation = struct {
    target: *Element,
    box: Box = .@"content-box",
    last_width: f64 = 0,
    last_height: f64 = 0,
};

const Box = enum {
    @"content-box",
    @"border-box",
    @"device-pixel-content-box",

    pub const js_enum_from_string = true;
};

const Options = struct {
    box: Box = .@"content-box",
};

pub fn init(callback: js.Function.Global, frame: *Frame) !*ResizeObserver {
    const arena = try frame.getArena(.small, "ResizeObserver");
    errdefer arena.release();

    const self = try arena.create(ResizeObserver);
    self.* = .{
        ._arena = arena,
        ._callback = callback,
    };
    return self;
}

pub fn deinit(self: *ResizeObserver, _: *Page) void {
    self._callback.release();
    self._arena.release();
}

pub fn acquireRef(self: *ResizeObserver) void {
    self._rc.acquire();
}

pub fn releaseRef(self: *ResizeObserver, page: *Page) void {
    self._rc.release(self, page);
}

pub fn observe(self: *ResizeObserver, target: *Element, options_: ?Options, frame: *Frame) !void {
    const box = (options_ orelse Options{}).box;
    for (self._observations.items) |*obs| {
        if (obs.target == target) {
            if (obs.box != box) {
                obs.box = box;
                obs.last_width = 0;
                obs.last_height = 0;
                Frame.observers.scheduleResizeDelivery(frame);
            }
            return;
        }
    }

    try self._observations.append(self._arena.allocator(), .{ .target = target, .box = box });
    if (self._observations.items.len == 1) {
        try Frame.observers.registerResizeObserver(frame, self);
    }

    Frame.observers.scheduleResizeDelivery(frame);
}

fn unobserve(self: *ResizeObserver, target: *Element, frame: *Frame) void {
    for (self._observations.items, 0..) |obs, i| {
        if (obs.target == target) {
            _ = self._observations.swapRemove(i);
            break;
        }
    }

    if (self._observations.items.len == 0) {
        Frame.observers.unregisterResizeObserver(frame, self);
    }
}

pub fn disconnect(self: *ResizeObserver, frame: *Frame) void {
    if (self._observations.items.len == 0) {
        return;
    }
    self._observations.clearRetainingCapacity();
    Frame.observers.unregisterResizeObserver(frame, self);
}

/// True if any observed element is `ancestor` or one of its descendants. Walks
/// the same flat-tree chain StyleManager.isHidden resolves visibility through.
pub fn observesWithin(self: *const ResizeObserver, ancestor: *Element, frame: *const Frame) bool {
    for (self._observations.items) |obs| {
        var current: ?*Element = obs.target;
        while (current) |el| : (current = el.asNode().flatTreeParentElement(frame)) {
            if (el == ancestor) {
                return true;
            }
        }
    }
    return false;
}

// Gather the observations whose size changed since the last delivery and, if
// any, invoke the callback.
pub fn deliverEntries(self: *ResizeObserver, frame: *Frame) !void {
    var entries: std.ArrayList(*ResizeObserverEntry) = .empty;
    for (self._observations.items) |*obs| {
        const target = obs.target;
        const owner = target.ownerFrame(frame) orelse frame;
        const raw = screenshot.elementLayout(owner, target) orelse screenshot.SceneRect{};
        const scale: f64 = owner.page.getViewport().scale;
        const width, const height = switch (obs.box) {
            .@"content-box" => .{ raw.content_width, raw.content_height },
            .@"border-box" => .{ raw.width, raw.height },
            .@"device-pixel-content-box" => .{ @round(raw.content_width * scale), @round(raw.content_height * scale) },
        };

        if (width == obs.last_width and height == obs.last_height) {
            continue;
        }
        obs.last_width = width;
        obs.last_height = height;

        const entry = try ResizeObserverEntry.create(obs.target, .{
            .x = raw.content_x,
            .y = raw.content_y,
            .width = raw.content_width,
            .height = raw.content_height,
        }, .{ raw.width, raw.height }, scale, frame._factory);
        try entries.append(frame.call_arena, entry);
    }

    if (entries.items.len == 0) {
        return;
    }

    var ls: js.Local.Scope = undefined;
    frame.js.localScope(&ls);
    defer ls.deinit();

    ls.toLocal(self._callback).callWithThisReport(self, .{ entries.items, self }) catch |err| {
        log.debug(.frame, "ResizeObserver.deliverEntries", .{ .err = err });
        return err;
    };
}

pub const ResizeObserverEntry = struct {
    _target: *Element,
    _content_rect: *DOMRect,
    _content_size: [1]*ResizeObserverSize,
    _border_size: [1]*ResizeObserverSize,
    _device_size: [1]*ResizeObserverSize,

    pub fn create(target: *Element, content: DOMRect.Data, border: [2]f64, scale: f64, factory: *Factory) !*ResizeObserverEntry {
        const content_rect = try DOMRect.create(content, factory);
        const content_size = try ResizeObserverSize.create(content.width, content.height, factory);
        const border_size = try ResizeObserverSize.create(border[0], border[1], factory);
        const device_size = try ResizeObserverSize.create(@round(content.width * scale), @round(content.height * scale), factory);
        return factory.create(ResizeObserverEntry{
            ._target = target,
            ._content_rect = content_rect,
            ._content_size = .{content_size},
            ._border_size = .{border_size},
            ._device_size = .{device_size},
        });
    }

    pub fn getTarget(self: *const ResizeObserverEntry) *Element {
        return self._target;
    }

    fn getContentRect(self: *const ResizeObserverEntry) *DOMRect {
        return self._content_rect;
    }

    fn getBorderBoxSize(self: *const ResizeObserverEntry) []const *ResizeObserverSize {
        return &self._border_size;
    }

    fn getContentBoxSize(self: *const ResizeObserverEntry) []const *ResizeObserverSize {
        return &self._content_size;
    }

    fn getDevicePixelContentBoxSize(self: *const ResizeObserverEntry) []const *ResizeObserverSize {
        return &self._device_size;
    }

    pub const JsApi = struct {
        pub const bridge = js.Bridge(ResizeObserverEntry);

        pub const Meta = struct {
            pub const name = "ResizeObserverEntry";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };

        pub const target = bridge.accessor(ResizeObserverEntry.getTarget, null, .{});
        pub const contentRect = bridge.accessor(ResizeObserverEntry.getContentRect, null, .{});
        pub const borderBoxSize = bridge.accessor(ResizeObserverEntry.getBorderBoxSize, null, .{});
        pub const contentBoxSize = bridge.accessor(ResizeObserverEntry.getContentBoxSize, null, .{});
        pub const devicePixelContentBoxSize = bridge.accessor(ResizeObserverEntry.getDevicePixelContentBoxSize, null, .{});
    };
};

pub const ResizeObserverSize = struct {
    _inline_size: f64,
    _block_size: f64,

    pub fn create(inline_size: f64, block_size: f64, factory: *Factory) !*ResizeObserverSize {
        return factory.create(ResizeObserverSize{
            ._inline_size = inline_size,
            ._block_size = block_size,
        });
    }

    fn getInlineSize(self: *const ResizeObserverSize) f64 {
        return self._inline_size;
    }

    fn getBlockSize(self: *const ResizeObserverSize) f64 {
        return self._block_size;
    }

    pub const JsApi = struct {
        pub const bridge = js.Bridge(ResizeObserverSize);

        pub const Meta = struct {
            pub const name = "ResizeObserverSize";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };

        pub const inlineSize = bridge.accessor(ResizeObserverSize.getInlineSize, null, .{});
        pub const blockSize = bridge.accessor(ResizeObserverSize.getBlockSize, null, .{});
    };
};

pub const JsApi = struct {
    pub const bridge = js.Bridge(ResizeObserver);

    pub const Meta = struct {
        pub const name = "ResizeObserver";
        pub const prototype_chain = bridge.prototypeChain();
        pub var class_id: bridge.ClassId = undefined;
    };

    pub const constructor = bridge.constructor(ResizeObserver.init, .{});
    pub const observe = bridge.function(ResizeObserver.observe, .{});
    pub const unobserve = bridge.function(ResizeObserver.unobserve, .{});
    pub const disconnect = bridge.function(ResizeObserver.disconnect, .{});
};

const testing = @import("../../testing.zig");
test "WebApi: ResizeObserver" {
    try testing.htmlRunner("resize_observer", .{});
}
