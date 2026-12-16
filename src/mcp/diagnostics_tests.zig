const std = @import("std");
const testing = @import("../testing.zig");
const Server = @import("Server.zig");
const router = @import("router.zig");
const browser_tools = @import("../browser/tools.zig");

fn serverWithFixture(out: *std.Io.Writer.Allocating) !*Server {
    const server = try Server.init(testing.allocator, testing.test_app, &out.writer);
    errdefer server.deinit();
    _ = try call(server, out, "goto", .{ .url = "http://127.0.0.1:9582/src/browser/tests/diagnostics.html" });
    return server;
}

fn call(server: *Server, out: *std.Io.Writer.Allocating, name: []const u8, args: anytype) !std.json.Value {
    out.clearRetainingCapacity();
    const arguments = if (@TypeOf(args) == @TypeOf(.{})) struct {}{} else args;
    const request = try std.json.Stringify.valueAlloc(testing.arena_allocator, .{
        .jsonrpc = "2.0",
        .id = 1,
        .method = "tools/call",
        .params = .{ .name = name, .arguments = arguments },
    }, .{});
    try router.handleMessage(server, testing.arena_allocator, request);
    return std.json.parseFromSliceLeaky(std.json.Value, testing.arena_allocator, out.written(), .{});
}

fn content(response: std.json.Value) []const u8 {
    return response.object.get("result").?.object.get("content").?.array.items[0].object.get("text").?.string;
}

test "Diagnostics integration: incidents preserve parseable query data" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    server.active_session.session.recordDiagnostic(.{ .kind = .application, .level = .@"error", .message = "background incident" });
    const response = try call(server, &out, "findElement", .{ .role = "button" });
    const data = try std.json.parseFromSliceLeaky(std.json.Value, testing.arena_allocator, content(response), .{});
    try testing.expect(data == .array and data.array.items.len > 0);
    const structured = response.object.get("result").?.object.get("structuredContent").?.object;
    try std.testing.expectEqualStrings(content(response), structured.get("text").?.string);
    try testing.expect(std.mem.find(u8, content(response), "background incident") == null);
    try testing.expect(structured.get("diagnostics").?.object.get("events").?.array.items.len > 0);
}

test "Diagnostics integration: handler exceptions and unhandled rejections reach the controlling agent" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const click = try call(server, &out, "click", .{ .selector = "#throw" });
    try testing.expect(std.mem.find(u8, content(click), "handler failed") != null);
    _ = try call(server, &out, "click", .{ .selector = "#reject" });
    const report = try call(server, &out, "diagnostics", .{ .kind = "rejection" });
    const data = try std.json.parseFromSliceLeaky(std.json.Value, testing.arena_allocator, content(report), .{});
    const events = data.object.get("events").?.array.items;
    try testing.expect(events.len > 0);
    try testing.expect(std.mem.find(u8, events[0].object.get("message").?.string, "unhandled failure") != null);
    try testing.expect(events[0].object.get("frameId") != null);
    try testing.expect(events[0].object.get("actionId") != null);
}

test "Diagnostics integration: direct REPL evaluation reports exceptions and rejected promises" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const ts = server.active_session;
    {
        ts.enterIsolate();
        defer ts.exitIsolate();
        const thrown = try browser_tools.evalScript(testing.arena_allocator, ts.session, &ts.registry, "throw new Error('direct failure')");
        try testing.expect(thrown.is_error);
        const rejected = try browser_tools.evalScript(testing.arena_allocator, ts.session, &ts.registry, "Promise.reject(new Error('direct rejection'))");
        try testing.expect(rejected.is_error);
    }
    const report = try call(server, &out, "diagnostics", .{ .minLevel = "error" });
    try testing.expect(std.mem.find(u8, content(report), "direct failure") != null);
    try testing.expect(std.mem.find(u8, content(report), "direct rejection") != null);
}

test "Diagnostics integration: API failures survive a successful document and carry request correlation" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const click = try call(server, &out, "click", .{ .selector = "#network" });
    const operation = click.object.get("result").?.object.get("structuredContent").?.object.get("operationId").?.integer;
    _ = try call(server, &out, "verify", .{ .script = "window.networkStatus === 404", .timeout = 2000 });
    const report = try call(server, &out, "diagnostics", .{ .kind = "network", .minLevel = "error" });
    const data = try std.json.parseFromSliceLeaky(std.json.Value, testing.arena_allocator, content(report), .{});
    const events = data.object.get("events").?.array.items;
    try testing.expect(events.len > 0);
    const event = events[events.len - 1].object;
    try testing.expectEqual(@as(i64, 404), event.get("status").?.integer);
    try testing.expectEqual(operation, event.get("actionId").?.integer);
    try std.testing.expectEqualStrings("default", event.get("actor").?.string);
    try testing.expect(event.get("requestId") != null);
    try testing.expect(std.mem.find(u8, content(report), "private-query") == null);
    const repeat = try call(server, &out, "diagnostics", .{ .kind = "network", .minLevel = "error" });
    try std.testing.expectEqualStrings(content(report), content(repeat));
}

test "Diagnostics integration: actions distinguish dispatch, verification and disabled controls" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const verified = try call(server, &out, "click", .{ .selector = "#save", .expect = "document.querySelector('#status').textContent === 'saved'" });
    const state = verified.object.get("result").?.object.get("structuredContent").?.object;
    try std.testing.expectEqualStrings("verified", state.get("verification").?.object.get("status").?.string);
    const failed = try call(server, &out, "verify", .{ .script = "false", .timeout = 1 });
    try testing.expect(failed.object.get("result").?.object.get("isError").?.bool);
    const disabled = try call(server, &out, "click", .{ .selector = "#disabled" });
    try testing.expect(disabled.object.get("result").?.object.get("isError").?.bool);
    try testing.expect(std.mem.find(u8, content(disabled), "ActionBlocked") != null);
    const invalid = try call(server, &out, "click", .{ .selector = "#save", .expect = 42 });
    try testing.expect(invalid.object.get("result").?.object.get("isError").?.bool);
}

test "Diagnostics integration: observers share the exact page, never acquire browser control, and retain independent cursors" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const owner = server.active_session;
    const observer = "observer-test";
    try server.usePeer(observer);
    try testing.expect(server.active_session == owner);
    const blocked = try call(server, &out, "click", .{ .selector = "#save" });
    try testing.expect(blocked.object.get("result").?.object.get("isError").?.bool);
    const navigation = try call(server, &out, "tree", .{ .url = "about:blank" });
    try testing.expect(navigation.object.get("result").?.object.get("isError").?.bool);
    const normalized_navigation = try call(server, &out, "tree", .{ .Url = "about:blank" });
    try testing.expect(normalized_navigation.object.get("result").?.object.get("isError").?.bool);
    const escape = try call(server, &out, "tree", .{ .expect = "document.body.textContent='changed'; true" });
    try testing.expect(escape.object.get("result").?.object.get("isError").?.bool);
    try server.usePeer("default");
    _ = try call(server, &out, "click", .{ .selector = "#throw" });
    const owner_report = try call(server, &out, "diagnostics", .{ .kind = "exception" });
    try server.usePeer(observer);
    const observer_report = try call(server, &out, "diagnostics", .{ .kind = "exception" });
    try std.testing.expectEqualStrings(content(owner_report), content(observer_report));
    try server.usePeer("default");
    try testing.expect(!server.isObserver());
    try testing.expect(server.active_session == owner);
}

test "Diagnostics integration: error capture does not invoke an application stack getter" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const result = try call(server, &out, "evaluate", .{ .script = "globalThis.probed = 0; const e = new Error('safe error'); Object.defineProperty(e, 'stack', {get() { globalThis.probed++; return 'unexpected'; }}); window.reportError(e); return globalThis.probed;" });
    const payload = result.object.get("result").?.object.get("structuredContent").?.object.get("text").?.string;
    try testing.expect(std.mem.startsWith(u8, payload, "0"));
}

test "Diagnostics integration: explicit backend incidents are labeled and cookie values are scrubbed" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    try server.active_session.session.cookie_jar.populateFromResponse("http://127.0.0.1:9582/", "session=private-cookie-value; Path=/");
    _ = try call(server, &out, "reportDiagnostic", .{ .message = "backend logged private-cookie-value", .url = "https://backend.test/save?token=private-query" });
    const result = try call(server, &out, "diagnostics", .{ .kind = "application" });
    try testing.expect(std.mem.find(u8, content(result), "client-reported") != null);
    try testing.expect(std.mem.find(u8, content(result), "private-cookie-value") == null);
    try testing.expect(std.mem.find(u8, content(result), "private-query") == null);
}

test "Diagnostics integration: subscriptions emit structured evidence and sanitized JSON bodies require explicit access" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    out.clearRetainingCapacity();
    try router.handleMessage(server, testing.arena_allocator,
        \\{"jsonrpc":"2.0","id":2,"method":"logging/setLevel","params":{"level":"error"}}
    );
    server.active_session.session.recordDiagnostic(.{ .kind = .network, .level = .@"error", .message = "failed", .body = "{\"token\":\"do-not-persist\",\"reason\":\"validation\"}" });
    out.clearRetainingCapacity();
    try server.sendNotifications(testing.arena_allocator, "default", null, false);
    try testing.expect(std.mem.find(u8, out.written(), "notifications/message") != null);
    try testing.expect(std.mem.find(u8, out.written(), "\"level\":\"error\"") != null);
    try testing.expect(std.mem.find(u8, out.written(), "do-not-persist") == null);
    out.clearRetainingCapacity();
    try server.sendNotifications(testing.arena_allocator, "default", null, false);
    try testing.expectEqual(@as(usize, 0), out.written().len);
    const report = try call(server, &out, "diagnostics", .{ .includeBodies = true });
    try testing.expect(std.mem.find(u8, content(report), "validation") != null);
    try testing.expect(std.mem.find(u8, content(report), "do-not-persist") == null);
    const normal = try call(server, &out, "diagnostics", .{});
    try testing.expect(std.mem.find(u8, content(normal), "validation") == null);
}

test "Diagnostics integration: snapshots expose only changes and capability limits are explicit" {
    var out: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    const server = try serverWithFixture(&out);
    defer server.deinit();
    const first = try call(server, &out, "snapshot", .{});
    const data = try std.json.parseFromSliceLeaky(std.json.Value, testing.arena_allocator, content(first), .{});
    _ = try call(server, &out, "click", .{ .selector = "#save" });
    const delta = try call(server, &out, "snapshot", .{ .since = data.object.get("snapshotId").?.integer });
    try testing.expect(std.mem.find(u8, content(delta), "saved") != null);
    try testing.expect(std.mem.find(u8, content(delta), "pending") != null);
    const capabilities = try call(server, &out, "capabilities", .{});
    try testing.expect(std.mem.find(u8, content(capabilities), "pixelAccurate\":false") != null);
    try testing.expect(std.mem.find(u8, content(capabilities), "sourceMaps\":false") != null);
}
