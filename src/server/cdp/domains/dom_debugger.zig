// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

const std = @import("std");
const CDP = @import("../CDP.zig");
const js = @import("../../../browser/js/js.zig");
const EventManagerBase = @import("../../../browser/EventManagerBase.zig");
const EventTarget = @import("../../../browser/webapi/EventTarget.zig");
const Node = @import("../../../browser/webapi/Node.zig");
const Element = @import("../../../browser/webapi/Element.zig");
const Window = @import("../../../browser/webapi/Window.zig");

const RemoteObject = struct {
    type: []const u8,
    subtype: ?[]const u8,
    className: ?[]const u8,
    description: ?[]const u8,
    objectId: ?[]const u8,
};
const Location = struct { scriptId: []const u8, lineNumber: i32, columnNumber: i32 };
const EventListener = struct {
    type: []const u8,
    useCapture: bool,
    passive: bool,
    once: bool,
    scriptId: []const u8,
    lineNumber: i32,
    columnNumber: i32,
    handler: RemoteObject,
    originalHandler: RemoteObject,
    backendNodeId: ?u32,
};

pub fn processMessage(cmd: *CDP.Command) !void {
    if (!std.mem.eql(u8, cmd.input.action, "getEventListeners")) return error.UnknownMethod;
    const params = (try cmd.params(struct { objectId: []const u8, depth: i32 = 1, pierce: bool = false })) orelse return error.InvalidParams;
    if (params.depth == 0 or params.depth < -1) return error.InvalidParams;
    const target = try cmd.target();
    const inspector = try target.inspectorSession(cmd.routing_session_id);
    const resolved = try inspector.getEventTarget(cmd.arena, params.objectId);
    var listeners: std.ArrayList(EventListener) = .empty;
    const root = resolved.target orelse return cmd.sendResult(.{ .listeners = listeners.items }, .{});
    var ls: js.Local.Scope = undefined;
    resolved.context.localScope(&ls);
    defer ls.deinit();

    var metadata: Metadata = .{ .arena = cmd.arena };
    var metadata_session: js.Inspector.Session = undefined;
    metadata_session.init(target.bc.inspector(), target.group_id, &metadata);
    defer metadata_session.deinit();

    const Pending = struct { target: *EventTarget, depth: i32 };
    var pending: std.ArrayList(Pending) = .empty;
    try pending.append(cmd.arena, .{ .target = root, .depth = params.depth });
    while (pending.pop()) |entry| {
        const node = entry.target.is(Node);
        const frame = if (node) |n| n.ownerFrame(target.mainFrame() orelse return error.FrameNotLoaded) else if (entry.target.is(Window)) |window|
            (if (window._closed) null else window._frame.get())
        else switch (resolved.context.global) {
            .frame => |f| f,
            else => null,
        };
        const page = if (frame) |f| f.page else resolved.context.page;
        if (page.group.event_listeners.lookup.get(@intFromPtr(entry.target))) |types| {
            for (types.items) |typed| {
                var link = typed.list.first;
                while (link) |current| {
                    const listener: *EventManagerBase.Listener = @alignCast(@fieldParentPtr("node", current));
                    link = current.next;
                    if (listener.removed) continue;
                    if (listener.signal) |signal| if (signal.getAborted()) continue;
                    const callback: js.Value = switch (listener.function) {
                        .value => |f| .{ .local = &ls.local, .handle = @ptrCast(f.local(&ls.local).handle) },
                        .object => |o| o.local(&ls.local).toValue(),
                        .handler, .handler_source => blk: {
                            const f = listener.compileHandler(if (frame) |f| f.js else resolved.context, entry.target, false) orelse continue;
                            break :blk .{ .local = &ls.local, .handle = @ptrCast(f.local(&ls.local).handle) };
                        },
                    };
                    const remote = try inspector.getRemoteObject(&ls.local, resolved.group, callback) orelse return error.ContextNotFound;
                    defer remote.deinit();
                    const handler: RemoteObject = .{
                        .type = try remote.getType(cmd.arena),
                        .subtype = try remote.getSubtype(cmd.arena),
                        .className = try remote.getClassName(cmd.arena),
                        .description = try remote.getDescription(cmd.arena),
                        .objectId = try remote.getObjectId(cmd.arena),
                    };
                    const location = try metadata.location(&metadata_session, &ls.local, callback);
                    try listeners.append(cmd.arena, .{
                        .type = listener.typ.str(),
                        .useCapture = listener.capture,
                        .passive = listener.passive,
                        .once = listener.once,
                        .scriptId = if (location) |l| l.scriptId else "",
                        .lineNumber = if (location) |l| l.lineNumber else -1,
                        .columnNumber = if (location) |l| l.columnNumber else -1,
                        .handler = handler,
                        .originalHandler = handler,
                        .backendNodeId = if (node) |n| (try target.node_registry.register(n)).id else null,
                    });
                }
            }
        }
        if (entry.depth == 1) continue;
        if (node) |n| {
            const depth = if (entry.depth == -1) -1 else entry.depth - 1;
            var child = n.firstChild();
            while (child) |c| : (child = c.nextSibling()) try pending.append(cmd.arena, .{ .target = c.asEventTarget(), .depth = depth });
            if (params.pierce) if (n.is(Element)) |element| {
                if (element.hostedShadowRoot(frame orelse continue)) |shadow| try pending.append(cmd.arena, .{ .target = shadow.asNode().asEventTarget(), .depth = depth });
                if (element.is(Element.Html.IFrame)) |iframe| if (iframe.getContentDocument()) |document| {
                    try pending.append(cmd.arena, .{ .target = document.asEventTarget(), .depth = depth });
                };
            };
        }
    }
    return cmd.sendResult(.{ .listeners = listeners.items }, .{});
}

// A separate inspector session keeps this synchronous metadata query out of the
// caller's response channel and releases its temporary handles on return.
const Metadata = struct {
    arena: std.mem.Allocator,
    response: ?[]const u8 = null,

    pub fn onInspectorResponse(self_: *anyopaque, _: u32, msg: []const u8) void {
        const self: *Metadata = @ptrCast(@alignCast(self_));
        self.response = self.arena.dupe(u8, msg) catch null;
    }
    pub fn onInspectorEvent(_: *anyopaque, _: []const u8) void {}

    fn location(self: *Metadata, session: *js.Inspector.Session, local: *const js.Local, callback: js.Value) !?Location {
        if (!js.v8.v8__Value__IsFunction(callback.handle)) return null;
        const remote = try session.getRemoteObject(local, "", callback) orelse return null;
        defer remote.deinit();
        const id = try remote.getObjectId(self.arena) orelse return null;
        self.response = null;
        session.send(try std.json.Stringify.valueAlloc(self.arena, .{ .id = 1, .method = "Runtime.getProperties", .params = .{ .objectId = id, .ownProperties = true } }, .{}));
        const response = self.response orelse return error.InspectorResponseMissing;
        const decoded = try std.json.parseFromSliceLeaky(std.json.Value, self.arena, response, .{ .allocate = .alloc_always });
        const result = decoded.object.get("result") orelse return null;
        const internal = result.object.get("internalProperties") orelse return null;
        for (internal.array.items) |property| {
            const name = property.object.get("name") orelse continue;
            if (!std.mem.eql(u8, name.string, "[[FunctionLocation]]")) continue;
            const remote_value = property.object.get("value") orelse return null;
            const value = remote_value.object.get("value") orelse return null;
            return .{
                .scriptId = value.object.get("scriptId").?.string,
                .lineNumber = @intCast(value.object.get("lineNumber").?.integer),
                .columnNumber = @intCast(value.object.get("columnNumber").?.integer),
            };
        }
        return null;
    }
};
