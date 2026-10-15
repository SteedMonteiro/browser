//! Four bounded semantic snapshots; missing baselines never imply no changes.
const std = @import("std");
const Snapshots = @This();
const Entry = struct { id: u64, frame: u64, root: u64, text: []const u8, complete: bool };
allocator: std.mem.Allocator,
entries: std.ArrayList(Entry) = .empty,
sequence: u64 = 0,

pub fn init(allocator: std.mem.Allocator) Snapshots {
    return .{ .allocator = allocator };
}
pub fn deinit(self: *Snapshots) void {
    for (self.entries.items) |e| self.allocator.free(e.text);
    self.entries.deinit(self.allocator);
}

pub const Result = struct {
    snapshotId: u64,
    frameId: u32,
    documentId: u32,
    tree: ?[]const u8 = null,
    added: ?[]const []const u8 = null,
    removed: ?[]const []const u8 = null,
    changed: ?bool = null,
    truncated: bool,
    complete: bool,
};

pub fn capture(self: *Snapshots, arena: std.mem.Allocator, frame: u64, root: u64, text: []const u8, since: ?u64, max_bytes: u32, complete: bool) !Result {
    var bounded = text;
    // Account for JSON escaping as well as tree bytes and metadata.
    while ((try std.json.Stringify.valueAlloc(arena, bounded, .{})).len > max_bytes -| 256 and bounded.len > 0) {
        bounded = @import("string.zig").truncateUtf8(bounded, bounded.len / 2);
    }
    const captured_complete = complete and bounded.len == text.len;
    var result: Result = .{ .snapshotId = self.sequence + 1, .frameId = @intCast(frame >> 32), .documentId = @truncate(frame), .complete = captured_complete, .truncated = !captured_complete };
    if (since) |id| {
        var previous: ?Entry = null;
        for (self.entries.items) |e| if (e.id == id and e.frame == frame and e.root == root) {
            previous = e;
            break;
        };
        const baseline = previous orelse return error.SnapshotExpired;
        var budget: usize = max_bytes -| 256;
        result.changed = !std.mem.eql(u8, bounded, baseline.text);
        result.added = try difference(arena, bounded, baseline.text, &budget, &result.truncated);
        result.removed = try difference(arena, baseline.text, bounded, &budget, &result.truncated);
        result.complete = captured_complete and baseline.complete;
        result.truncated = result.truncated or !baseline.complete;
    } else result.tree = bounded;
    const owned = try self.allocator.dupe(u8, bounded);
    errdefer self.allocator.free(owned);
    if (self.entries.items.len == 4) self.allocator.free(self.entries.orderedRemove(0).text);
    try self.entries.append(self.allocator, .{ .id = result.snapshotId, .frame = frame, .root = root, .text = owned, .complete = captured_complete });
    self.sequence += 1;
    return result;
}

fn difference(a: std.mem.Allocator, left: []const u8, right: []const u8, budget: *usize, truncated: *bool) ![]const []const u8 {
    var known: std.StringHashMapUnmanaged(void) = .empty;
    var lines = std.mem.splitScalar(u8, right, '\n');
    while (lines.next()) |line| try known.put(a, line, {});
    var out: std.ArrayList([]const u8) = .empty;
    lines = std.mem.splitScalar(u8, left, '\n');
    while (lines.next()) |line| {
        if (line.len == 0 or known.contains(line)) continue;
        const encoded = try std.json.Stringify.valueAlloc(a, line, .{});
        if (encoded.len + 1 > budget.*) {
            truncated.* = true;
            break;
        }
        budget.* -= encoded.len + 1;
        try out.append(a, try a.dupe(u8, line));
    }
    return out.items;
}

test "Snapshots: deltas identify changed lines and reject stale or different scopes" {
    var snapshots: Snapshots = .init(std.testing.allocator);
    defer snapshots.deinit();
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const first = try snapshots.capture(a, 1, 0, "1 Save\n2 old\n", null, 1024, true);
    const delta = try snapshots.capture(a, 1, 0, "1 Save\n2 saved\n", first.snapshotId, 1024, true);
    try std.testing.expectEqualStrings("2 saved", delta.added.?[0]);
    try std.testing.expectEqualStrings("2 old", delta.removed.?[0]);
    try std.testing.expectError(error.SnapshotExpired, snapshots.capture(a, 2, 0, "", first.snapshotId, 1024, true));
    for (0..4) |_| _ = try snapshots.capture(a, 1, 0, "", null, 1024, true);
    try std.testing.expectError(error.SnapshotExpired, snapshots.capture(a, 1, 0, "", first.snapshotId, 1024, true));
}

test "Snapshots: a delta owns removed lines when its oldest baseline is evicted" {
    var snapshots: Snapshots = .init(std.testing.allocator);
    defer snapshots.deinit();
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const first = try snapshots.capture(a, 1, 0, "1 original\n", null, 1024, true);
    for (0..3) |_| _ = try snapshots.capture(a, 1, 0, "1 other\n", null, 1024, true);
    const delta = try snapshots.capture(a, 1, 0, "1 replaced\n", first.snapshotId, 1024, true);
    try std.testing.expectEqualStrings("1 original", delta.removed.?[0]);
}

test "Snapshots: escaping respects the response budget and reordering is a change" {
    var snapshots: Snapshots = .init(std.testing.allocator);
    defer snapshots.deinit();
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const escaped = try snapshots.capture(a, 1, 0, @import("string.zig").repeat("\x01", 256), null, 512, true);
    const json = try std.json.Stringify.valueAlloc(a, escaped, .{ .emit_null_optional_fields = false });
    try std.testing.expect(json.len <= 512);
    try std.testing.expect(escaped.truncated and !escaped.complete);
    const first = try snapshots.capture(a, 1, 0, "1 Save\n2 Cancel\n", null, 1024, true);
    const reordered = try snapshots.capture(a, 1, 0, "2 Cancel\n1 Save\n", first.snapshotId, 1024, true);
    try std.testing.expect(reordered.changed.?);
    try std.testing.expectEqual(0, reordered.added.?.len);
    try std.testing.expectEqual(0, reordered.removed.?.len);
}
