//! Sanitization for automatically retained diagnostics and traces.
const std = @import("std");
const lp = @import("lightpanda");

pub fn sensitive(name: []const u8) bool {
    var lower: [128]u8 = undefined;
    if (name.len > lower.len) return true;
    for (name, 0..) |c, i| lower[i] = std.ascii.toLower(c);
    const n = lower[0..name.len];
    for ([_][]const u8{ "password", "passwd", "secret", "token", "authorization", "cookie", "credential", "api_key", "apikey", "session" }) |key| {
        if (std.mem.find(u8, n, key) != null) return true;
    }
    return false;
}

pub fn text(arena: std.mem.Allocator, input: []const u8) error{OutOfMemory}![]const u8 {
    const safe = try lp.tools.reverseSubstituteEnvVarsMin(arena, input, 1);
    if (std.mem.find(u8, safe, "://") == null) return safe;
    var out: std.Io.Writer.Allocating = .init(arena);
    var offset: usize = 0;
    while (std.mem.findPos(u8, safe, offset, "://")) |scheme_end| {
        var start = scheme_end;
        while (start > offset and std.ascii.isAlphabetic(safe[start - 1])) start -= 1;
        const end = std.mem.findAnyPos(u8, safe, scheme_end + 3, " \t\r\n\"'<>)}") orelse safe.len;
        out.writer.writeAll(safe[offset..start]) catch return error.OutOfMemory;
        out.writer.writeAll(try urlWithoutEnv(arena, safe[start..end])) catch return error.OutOfMemory;
        offset = end;
    }
    out.writer.writeAll(safe[offset..]) catch return error.OutOfMemory;
    return out.written();
}

/// URLs in evidence keep their route, never credentials, query values or fragments.
pub fn url(arena: std.mem.Allocator, input: []const u8) ![]const u8 {
    return lp.tools.reverseSubstituteEnvVarsMin(arena, try urlWithoutEnv(arena, input), 1);
}

fn urlWithoutEnv(arena: std.mem.Allocator, input: []const u8) ![]const u8 {
    const end = std.mem.findAny(u8, input, "?#") orelse input.len;
    const base = input[0..end];
    if (std.mem.find(u8, base, "://")) |scheme| {
        const host_end = std.mem.findScalarPos(u8, base, scheme + 3, '/') orelse base.len;
        if (std.mem.lastIndexOfScalar(u8, base[scheme + 3 .. host_end], '@')) |at| {
            return std.mem.concat(arena, u8, &.{ base[0 .. scheme + 3], base[scheme + 4 + at ..] });
        }
    }
    return base;
}

// shortcut: unknown secrets in free-form text need application-specific scrubbing before forwarding.

pub fn value(arena: std.mem.Allocator, input: std.json.Value, depth: u8) !std.json.Value {
    if (depth == 32) return .{ .string = "[depth limit]" };
    return switch (input) {
        .string => |s| .{ .string = try text(arena, s) },
        .object => |obj| blk: {
            var out: std.json.ObjectMap = .empty;
            var it = obj.iterator();
            while (it.next()) |kv| {
                const key = kv.key_ptr.*;
                const v: std.json.Value = if (sensitive(key) or std.ascii.eqlIgnoreCase(key, "value") or std.ascii.eqlIgnoreCase(key, "script"))
                    .{ .string = "[redacted]" }
                else if (kv.value_ptr.* == .string and (std.ascii.eqlIgnoreCase(key, "url") or std.ascii.eqlIgnoreCase(key, "href")))
                    .{ .string = try url(arena, kv.value_ptr.string) }
                else
                    try value(arena, kv.value_ptr.*, depth + 1);
                try out.put(arena, key, v);
            }
            break :blk .{ .object = out };
        },
        .array => |arr| blk: {
            var out: std.array_list.Managed(std.json.Value) = .init(arena);
            for (arr.items) |item| try out.append(try value(arena, item, depth + 1));
            break :blk .{ .array = out };
        },
        else => input,
    };
}

test "redact: nested credentials and URL credentials never enter evidence" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const parsed = try std.json.parseFromSlice(std.json.Value, a,
        \\{"url":"https://user:pass@example.com/save?token=abc#private","nested":{"accessToken":"secret","value":"typed password","ok":42}}
    , .{});
    const safe = try std.json.Stringify.valueAlloc(a, try value(a, parsed.value, 0), .{});
    try std.testing.expect(std.mem.find(u8, safe, "typed password") == null);
    try std.testing.expect(std.mem.find(u8, safe, "user:pass") == null);
    try std.testing.expect(std.mem.find(u8, safe, "token=abc") == null);
    try std.testing.expect(std.mem.find(u8, safe, "private") == null);
    try std.testing.expect(std.mem.find(u8, safe, "42") != null);
}

extern fn setenv(name: [*:0]const u8, value: [*:0]const u8, overwrite: c_int) c_int;
extern fn unsetenv(name: [*:0]const u8) c_int;

test "redact: short LP credentials are scrubbed from automatic evidence" {
    const name = "LP_DIAGNOSTIC_PIN_TEST_5E1";
    try std.testing.expectEqual(0, setenv(name, "123", 1));
    defer _ = unsetenv(name);
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const safe = try text(arena.allocator(), "received PIN 123");
    try std.testing.expect(std.mem.find(u8, safe, "123") == null);
    try std.testing.expect(std.mem.find(u8, safe, "$LP_DIAGNOSTIC_PIN_TEST_5E1") != null);
}
