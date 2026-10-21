// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later
const lp = @import("lightpanda");
const js = @import("../../js/js.zig");
const Page = @import("../../Page.zig");
const Blob = @import("../Blob.zig");
const Event = @import("../Event.zig");
const BlobEvent = @This();
pub const Proto = Event;
_proto: *Event,
_data: *Blob,
_timecode: f64,
const Options = Event.inheritOptions(BlobEvent, struct { data: *Blob, timecode: f64 = 0 });

pub fn init(typ: []const u8, opts: Options, page: *Page) !*BlobEvent {
    return create(try lp.String.init(page.arena, typ, .{}), opts, false, page);
}
pub fn initTrusted(blob: *Blob, page: *Page) !*BlobEvent {
    return create(try lp.String.init(page.arena, "dataavailable", .{}), .{ .data = blob }, true, page);
}
fn create(typ: lp.String, opts: Options, trusted: bool, page: *Page) !*BlobEvent {
    const arena = try page.getArena(.tiny, "BlobEvent");
    errdefer arena.release();
    const self = try page.factory.event(arena, typ, BlobEvent{ ._proto = undefined, ._data = opts.data, ._timecode = opts.timecode });
    opts.data.acquireRef();
    Event.populatePrototypes(self, opts, trusted);
    return self;
}
pub fn deinit(self: *BlobEvent, page: *Page) void {
    self._data.releaseRef(page);
    self._proto.deinit(page);
}
pub fn acquireRef(self: *BlobEvent) void {
    self._proto.acquireRef();
}
pub fn releaseRef(self: *BlobEvent, page: *Page) void {
    self._proto._rc.release(self, page);
}
pub fn asEvent(self: *BlobEvent) *Event {
    return self._proto;
}
fn getData(self: *const BlobEvent) *Blob {
    return self._data;
}
fn getTimecode(self: *const BlobEvent) f64 {
    return self._timecode;
}
pub const JsApi = struct {
    pub const bridge = js.Bridge(BlobEvent);
    pub const Meta = struct {
        pub const name = "BlobEvent";
        pub const prototype_chain = bridge.prototypeChain();
        pub var class_id: bridge.ClassId = undefined;
    };
    pub const constructor = bridge.constructor(BlobEvent.init, .{});
    pub const data = bridge.accessor(getData, null, .{});
    pub const timecode = bridge.accessor(getTimecode, null, .{});
};
