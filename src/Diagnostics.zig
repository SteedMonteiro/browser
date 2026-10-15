//! A bounded, non-destructive evidence journal. Cursors belong to readers.
const std = @import("std");
const lp = @import("lightpanda");
const redact = @import("redact.zig");

const Diagnostics = @This();
pub const capacity = 128;
pub const max_field_bytes = 2048;
pub const Level = enum(u8) { debug, info, warning, @"error" };
pub const Kind = enum { console, exception, rejection, network, navigation, action, application };

pub const Event = struct {
    id: u64 = 0,
    timestamp: u64 = 0,
    kind: Kind,
    level: Level,
    message: []const u8,
    url: ?[]const u8 = null,
    stack: ?[]const u8 = null,
    line: ?u32 = null,
    column: ?u32 = null,
    frameId: ?u32 = null,
    requestId: ?u32 = null,
    actionId: ?u64 = null,
    actor: ?[]const u8 = null,
    method: ?[]const u8 = null,
    status: ?u16 = null,
    durationMs: ?u64 = null,
    occurrences: u32 = 1,
    truncated: bool = false,
    // Correlation means the operation active when this event was observed.
    attribution: []const u8 = "temporal",
    body: ?[]const u8 = null,
};

const Owned = struct { arena: std.heap.ArenaAllocator, event: Event };
allocator: std.mem.Allocator,
events: std.ArrayList(*Owned) = .empty,
sequence: u64 = 0,
dropped: u64 = 0,
evicted_through: u64 = 0,
action_sequence: u64 = 0,
active_action: ?u64 = null,
active_actor: ?[]const u8 = null,
enabled: bool = false,

pub fn init(allocator: std.mem.Allocator) Diagnostics {
    return .{ .allocator = allocator };
}

pub fn deinit(self: *Diagnostics) void {
    for (self.events.items) |e| self.destroy(e);
    self.events.deinit(self.allocator);
}

fn destroy(self: *Diagnostics, owned: *Owned) void {
    owned.arena.deinit();
    self.allocator.destroy(owned);
}

fn copy(a: std.mem.Allocator, s: []const u8) ![]const u8 {
    const safe = try redact.text(a, s);
    return a.dupe(u8, @import("string.zig").truncateUtf8(safe, max_field_bytes));
}

pub fn record(self: *Diagnostics, input: Event) void {
    if (!self.enabled) return;
    self.sequence += 1;
    self.recordFallible(input) catch {
        self.dropped += 1;
        self.evicted_through = self.sequence;
    };
}

fn recordFallible(self: *Diagnostics, input: Event) !void {
    const owned = try self.allocator.create(Owned);
    errdefer self.allocator.destroy(owned);
    owned.* = .{ .arena = .init(self.allocator), .event = input };
    errdefer owned.arena.deinit();
    const a = owned.arena.allocator();
    const event = &owned.event;
    event.id = self.sequence;
    event.timestamp = lp.datetime.milliTimestamp(.boot);
    event.actionId = if (input.kind == .network) input.actionId else input.actionId orelse self.active_action;
    event.actor = if (input.kind == .network) input.actor else input.actor orelse self.active_actor;
    if (event.actor) |actor| event.actor = try copy(a, actor);
    event.message = try copy(a, input.message);
    event.attribution = try copy(a, input.attribution);
    event.truncated = input.truncated or input.message.len > max_field_bytes;
    if (input.url) |u| event.url = try copy(a, try redact.url(a, u));
    if (input.stack) |s| {
        event.stack = try copy(a, s);
        event.truncated = event.truncated or s.len > max_field_bytes;
    }
    if (input.method) |m| event.method = try copy(a, m);
    if (input.body) |b| {
        const parsed = std.json.parseFromSlice(std.json.Value, a, b, .{ .max_value_len = max_field_bytes }) catch null;
        if (parsed) |p| event.body = try std.json.Stringify.valueAlloc(a, try redact.value(a, p.value, 0), .{}) else event.body = "[non-JSON or truncated response body omitted]";
    }

    if (self.events.items.len > 0) {
        const last = self.events.items[self.events.items.len - 1];
        if (event.kind == last.event.kind and event.level == last.event.level and
            event.actionId == last.event.actionId and event.frameId == last.event.frameId and
            event.requestId == last.event.requestId and event.status == last.event.status and
            std.mem.eql(u8, event.actor orelse "", last.event.actor orelse "") and
            std.mem.eql(u8, event.url orelse "", last.event.url orelse "") and std.mem.eql(u8, event.message, last.event.message))
        {
            event.occurrences = last.event.occurrences +| 1;
            self.destroy(last);
            self.events.items.len -= 1;
        }
    }
    if (self.events.items.len == capacity) {
        var victim: usize = 0;
        for (self.events.items, 0..) |candidate, i| {
            if (@backingInt(candidate.event.level) < @backingInt(self.events.items[victim].event.level)) victim = i;
        }
        if (@backingInt(event.level) < @backingInt(self.events.items[victim].event.level)) {
            self.dropped += 1;
            self.evicted_through = @max(self.evicted_through, event.id);
            self.destroy(owned);
            return;
        }
        const old = self.events.orderedRemove(victim);
        self.dropped += old.event.occurrences;
        self.evicted_through = @max(self.evicted_through, old.event.id);
        self.destroy(old);
    }
    try self.events.append(self.allocator, owned);
}

pub const Query = struct {
    since: u64 = 0,
    limit: u16 = 20,
    maxBytes: u32 = 8192,
    minLevel: Level = .debug,
    kind: ?Kind = null,
    actionId: ?u64 = null,
    includeBodies: bool = false,
    frameId: ?u32 = null,
};

pub const Batch = struct {
    events: []const Event,
    cursor: u64,
    latestCursor: u64,
    hasMore: bool,
    historyTruncated: bool,
    droppedTotal: u64,
};

pub fn read(self: *const Diagnostics, a: std.mem.Allocator, q: Query) !Batch {
    if (q.since > self.sequence or q.limit == 0 or q.limit > capacity or q.maxBytes < 512 or q.maxBytes > 65536) return error.InvalidParams;
    var list: std.ArrayList(Event) = .empty;
    var cursor = q.since;
    var bytes: usize = 256;
    var more = false;
    for (self.events.items) |owned| {
        var e = owned.event;
        if (!q.includeBodies) e.body = null;
        if (e.id <= q.since) continue;
        if (@backingInt(e.level) < @backingInt(q.minLevel) or
            (q.kind != null and e.kind != q.kind.?) or
            (q.frameId != null and e.frameId != q.frameId) or
            (q.actionId != null and e.actionId != q.actionId))
        {
            cursor = e.id;
            continue;
        }
        const encoded = try std.json.Stringify.valueAlloc(a, e, .{ .emit_null_optional_fields = false });
        if (list.items.len == q.limit or bytes + encoded.len + 1 > q.maxBytes) {
            // A large first event still makes progress with bounded fields.
            if (list.items.len == 0) {
                const compact: Event = .{ .id = e.id, .timestamp = e.timestamp, .kind = e.kind, .level = e.level, .message = @import("string.zig").truncateUtf8(e.message, 16), .occurrences = e.occurrences, .truncated = true };
                try list.append(a, compact);
                cursor = e.id;
            }
            more = true;
            break;
        }
        try list.append(a, e);
        bytes += encoded.len + 1;
        cursor = e.id;
    }
    if (!more) cursor = self.sequence;
    return .{
        .events = list.items,
        .cursor = cursor,
        .latestCursor = self.sequence,
        .hasMore = more,
        .historyTruncated = q.since < self.evicted_through,
        .droppedTotal = self.dropped,
    };
}

test "Diagnostics: independent cursors, grouping, filters and bounded pagination" {
    var d: Diagnostics = .init(std.testing.allocator);
    defer d.deinit();
    d.enabled = true;
    d.record(.{ .kind = .console, .level = .info, .message = "hello" });
    d.record(.{ .kind = .exception, .level = .@"error", .message = "boom" });
    d.record(.{ .kind = .exception, .level = .@"error", .message = "boom" });
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const first = try d.read(a, .{ .limit = 1 });
    try std.testing.expect(first.hasMore);
    try std.testing.expectEqual(1, first.events.len);
    const second = try d.read(a, .{ .since = first.cursor });
    try std.testing.expectEqual(2, second.events[0].occurrences);
    const independent = try d.read(a, .{});
    try std.testing.expectEqual(2, independent.events.len);
    const errors = try d.read(a, .{ .minLevel = .@"error" });
    try std.testing.expectEqual(1, errors.events.len);
    try std.testing.expectError(error.InvalidParams, d.read(a, .{ .since = 999 }));
}

test "Diagnostics: noisy console cannot evict errors, losses are explicit" {
    var d: Diagnostics = .init(std.testing.allocator);
    defer d.deinit();
    d.enabled = true;
    d.record(.{ .kind = .exception, .level = .@"error", .message = "keep this" });
    for (0..capacity * 2) |i| {
        var buf: [32]u8 = undefined;
        d.record(.{ .kind = .console, .level = .info, .message = try std.mem.print(&buf, "log {d}", .{i}) });
    }
    try std.testing.expectEqual(capacity, d.events.items.len);
    try std.testing.expectEqualStrings("keep this", d.events.items[0].event.message);
    try std.testing.expect(d.dropped > 0);
}

test "Diagnostics: tight budgets remain valid JSON and make cursor progress" {
    var d: Diagnostics = .init(std.testing.allocator);
    defer d.deinit();
    d.enabled = true;
    const long = @import("string.zig").repeat("\\\"é", 2048);
    d.record(.{ .kind = .exception, .level = .@"error", .message = long, .stack = long, .url = "https://user:pass@example.com/?secret=value", .body = "{\"token\":\"private\"}" });
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const batch = try d.read(arena.allocator(), .{ .maxBytes = 512, .includeBodies = true });
    const json = try std.json.Stringify.valueAlloc(arena.allocator(), batch, .{ .emit_null_optional_fields = false });
    try std.testing.expect(json.len <= 512);
    try std.testing.expect(std.unicode.utf8ValidateSlice(json));
    try std.testing.expect(batch.cursor > 0);
    try std.testing.expect(batch.events[0].truncated);
}
