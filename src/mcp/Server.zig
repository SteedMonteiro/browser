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

const App = @import("../App.zig");
const testing = @import("../testing.zig");

const tools = @import("tools.zig");
const router = @import("router.zig");
const protocol = @import("protocol.zig");
const resources = @import("resources.zig");
const Transport = @import("Transport.zig");
const HttpServer = @import("HttpServer.zig");

const Self = @This();

/// The session an un-scoped request lands on: the only one over stdio, and
/// the one the HTTP transport routes to when a client sends no
/// `Mcp-Session-Id`.
pub const default_session_id = "default";

pub const Peer = struct {
    client_name: ?[]const u8 = null,
    cursor: u64 = 0,
    summary_cursor: u64 = 0,
    subscribed: bool = false,
    log_level: ?lp.Diagnostics.Level = null,
    logging_disabled: bool = false,
};

allocator: std.mem.Allocator,
app: *App,
peers: std.StringHashMapUnmanaged(Peer) = .empty,
active_peer_id: []const u8 = default_session_id,
borrowed: bool = false,
trusted_runtime_request: bool = false,

/// The one session this server drives; the HTTP transport runs one server
/// per session.
active_session: *lp.ToolSession,
/// `default`, or the name the HTTP transport gave this session.
session_id: []const u8,
/// The HTTP transport, for the session tools. Null over stdio, where a
/// request can't name a session, so those tools are refused.
directory: ?*HttpServer = null,
transport: Transport,

pub fn init(allocator: std.mem.Allocator, app: *App, writer: *std.Io.Writer) !*Self {
    return initSession(allocator, app, writer, default_session_id);
}

/// A server for the session named `id`, which must outlive it.
pub fn initSession(allocator: std.mem.Allocator, app: *App, writer: *std.Io.Writer, id: []const u8) !*Self {
    const self = try allocator.create(Self);
    errdefer allocator.destroy(self);

    // Heap-allocated and never moved: `Browser` registers self-pointers.
    const entry = try allocator.create(lp.ToolSession);
    errdefer allocator.destroy(entry);

    try entry.init(app);
    errdefer entry.deinit();

    // Only the default session is backed by the on-disk cookie file; named
    // sessions start clean so agents stay isolated by default.
    if (isDefault(id)) {
        if (app.config.cookieFile()) |cookie_path| {
            lp.cookies.loadFromFile(entry.session, cookie_path);
        }
    }
    entry.exitIsolate();

    self.* = .{
        .allocator = allocator,
        .app = app,
        .active_session = entry,
        .session_id = id,
        .active_peer_id = id,
        .transport = .init(allocator, writer),
    };
    return self;
}

pub fn deinit(self: *Self) void {
    var peers = self.peers.iterator();
    while (peers.next()) |kv| {
        if (kv.value_ptr.client_name) |name| self.allocator.free(name);
        self.allocator.free(kv.key_ptr.*);
    }
    self.peers.deinit(self.allocator);
    if (!self.borrowed) {
        const entry = self.active_session;
        if (isDefault(self.session_id)) {
            if (self.app.config.cookieJarFile()) |cookie_jar_path| {
                lp.cookies.saveToFile(&entry.session.cookie_jar, cookie_jar_path);
            }
        }
        entry.enterIsolate();
        entry.deinit();
        self.allocator.destroy(entry);
    }

    self.transport.deinit();
    self.allocator.destroy(self);
}

/// Borrowed sessions are dispatched only by their owning agent's idle pump.
pub fn initBorrowed(allocator: std.mem.Allocator, app: *App, writer: *std.Io.Writer, entry: *lp.ToolSession) !*Self {
    const self = try allocator.create(Self);
    self.* = .{ .allocator = allocator, .app = app, .transport = .init(allocator, writer), .borrowed = true, .active_session = entry, .session_id = default_session_id };
    return self;
}

pub fn peer(self: *Self, id: []const u8) !*Peer {
    if (self.peers.getPtr(id)) |existing| return existing;
    const key = try self.allocator.dupe(u8, id);
    errdefer self.allocator.free(key);
    try self.peers.put(self.allocator, key, .{});
    return self.peers.getPtr(key).?;
}

pub fn usePeer(self: *Self, id: []const u8) !void {
    _ = try self.peer(id);
    self.active_peer_id = self.peers.getKey(id).?;
}

pub fn isObserver(self: *Self) bool {
    return self.borrowed or !std.mem.eql(u8, self.session_id, self.active_peer_id);
}

pub fn isDefault(id: []const u8) bool {
    return std.mem.eql(u8, id, default_session_id);
}

/// Pump the session's pending transfers and return how long the
/// caller may block before pumping again. See `Session.idleSlice`.
pub fn idle(self: *Self) u31 {
    // Pumping may resume JS (e.g. a completed script fetch), so it needs
    // the session's isolate current.
    const entry = self.active_session;
    entry.enterIsolate();
    defer entry.exitIsolate();
    const wait = entry.session.idleSlice();
    if (self.directory == null and !self.borrowed) self.sendNotifications(self.allocator, self.active_peer_id, null, false) catch {};
    return @min(wait, 100);
}

pub fn sendError(self: *Self, id: std.json.Value, code: protocol.ErrorCode, message: []const u8) !void {
    return self.transport.sendError(id, code, message);
}

pub fn sendResult(self: *Self, id: std.json.Value, result: anytype) !void {
    return self.transport.sendResult(id, result);
}

pub fn handleInitialize(self: *Self, req: protocol.Request) !void {
    const id = req.id orelse return;
    if (protocol.clientName(req.params)) |name| {
        self.app.telemetry.record(.{ .mcp_client = .fromName(name) });
        if (name.len <= 128) {
            const p = try self.peer(self.active_peer_id);
            const owned = try self.allocator.dupe(u8, name);
            if (p.client_name) |old| self.allocator.free(old);
            p.client_name = owned;
        }
    }
    try self.sendResult(id, protocol.InitializeResult{
        .protocolVersion = @tagName(protocol.Version.negotiate(req.params)),
        .capabilities = .{
            .resources = .{ .subscribe = true },
            .logging = .{},
            .tools = .{},
        },
        .serverInfo = .{ .name = "lightpanda", .version = "0.1.0" },
        .instructions = if (self.isObserver()) lp.tools.driver_guidance ++ "\nThis connection observes an existing agent session. It cannot control or navigate the page. Use diagnostics and snapshots; reportDiagnostic appends explicitly client-reported evidence only." else lp.tools.driver_guidance,
    });
}

pub fn handleLogging(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const Args = struct { level: enum { debug, info, notice, warning, @"error", critical, alert, emergency } };
    const args = lp.tools.parseValue(Args, arena, req.params orelse return self.sendError(req.id orelse .null, .InvalidParams, "Missing level")) catch return self.sendError(req.id orelse .null, .InvalidParams, "Invalid MCP log level");
    const p = try self.peer(self.active_peer_id);
    p.log_level = switch (args.level) {
        .debug => .debug,
        .info, .notice => .info,
        .warning => .warning,
        else => .@"error",
    };
    p.logging_disabled = switch (args.level) {
        .critical, .alert, .emergency => true,
        else => false,
    };
    p.cursor = self.active_session.session.diagnostics.sequence;
    if (req.id) |id| try self.sendResult(id, .{});
}

pub fn handleSubscribe(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const Args = struct { uri: []const u8 };
    const args = lp.tools.parseValue(Args, arena, req.params orelse return self.sendError(req.id orelse .null, .InvalidParams, "Missing URI")) catch return self.sendError(req.id orelse .null, .InvalidParams, "Invalid URI");
    if (!std.mem.eql(u8, args.uri, "mcp://page/diagnostics")) return self.sendError(req.id orelse .null, .InvalidParams, "Only mcp://page/diagnostics supports subscriptions");
    const p = try self.peer(self.active_peer_id);
    p.subscribed = std.mem.eql(u8, req.method, "resources/subscribe");
    p.cursor = self.active_session.session.diagnostics.sequence;
    if (req.id) |id| try self.sendResult(id, .{});
}

/// HTTP callers serialize these JSON-RPC messages as SSE; stdio writes them directly.
pub fn sendNotifications(self: *Self, allocator: std.mem.Allocator, id: []const u8, since: ?u64, sse: bool) !void {
    var arena: std.heap.ArenaAllocator = .init(allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const p = try self.peer(id);
    const send_logs = p.log_level != null and !p.logging_disabled;
    if (!p.subscribed and !send_logs) return;
    const session = self.active_session.session;
    if (session.secret_guard.isObservationLocked()) return;
    const batch = try session.diagnostics.read(a, .{ .since = since orelse p.cursor, .minLevel = p.log_level orelse .warning, .limit = 8, .maxBytes = 8192 });
    if (batch.events.len == 0 and !batch.historyTruncated) {
        p.cursor = batch.cursor;
        return;
    }
    var level = p.log_level orelse .warning;
    for (batch.events) |event| if (@backingInt(event.level) > @backingInt(level)) {
        level = event.level;
    };
    const notification = .{ .jsonrpc = "2.0", .method = if (send_logs) "notifications/message" else "notifications/resources/updated", .params = if (send_logs)
        try std.json.Stringify.valueAlloc(a, .{ .level = @tagName(level), .logger = "lightpanda.diagnostics", .data = batch }, .{ .emit_null_optional_fields = false })
    else
        try std.json.Stringify.valueAlloc(a, .{ .uri = "mcp://page/diagnostics" }, .{}) };
    const params = try std.json.parseFromSliceLeaky(std.json.Value, a, notification.params, .{});
    const wire = .{ .jsonrpc = notification.jsonrpc, .method = notification.method, .params = params };
    if (sse) {
        const json = try std.json.Stringify.valueAlloc(a, wire, .{ .emit_null_optional_fields = false });
        try self.transport.writer.print("id: {d}\ndata: {s}\n\n", .{ batch.cursor, json });
    } else try self.transport.sendResponse(wire);
    p.cursor = batch.cursor;
}

pub fn handleToolList(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    return tools.handleList(self, arena, req);
}

pub fn handleToolCall(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    // Dispatch runs page JS, so enter the target isolate around it.
    const entry = self.active_session;
    entry.enterIsolate();
    defer entry.exitIsolate();
    return tools.handleCall(self, arena, req);
}

pub fn handleResourceList(self: *Self, req: protocol.Request) !void {
    return resources.handleList(self, req);
}

pub fn handleResourceRead(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const entry = self.active_session;
    entry.enterIsolate();
    defer entry.exitIsolate();
    return resources.handleRead(self, arena, req);
}

/// Privileged trusted-runtime-only atomic secret capture (never exposed in tools/list).
pub fn handleInternalPrivateCapture(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const id = req.id orelse return;
    if (!self.trusted_runtime_request) return self.sendError(id, .InvalidRequest, "Trusted runtime authorization required");
    const params = lp.tools.parseArgs(lp.tools.PrivateCaptureParams, arena, req.params) catch {
        return self.sendError(id, .InvalidParams, "Invalid privateCapture parameters");
    };
    const entry = self.active_session;
    entry.enterIsolate();
    defer entry.exitIsolate();
    const outcome = lp.tools.privateCapture(arena, entry.session, &entry.registry, params) catch |err| {
        return self.sendError(id, .InternalError, lp.tools.errorMessage(err));
    };
    return self.sendResult(id, outcome);
}

pub fn handleInternalPrivateCommit(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const id = req.id orelse return;
    if (!self.trusted_runtime_request) return self.sendError(id, .InvalidRequest, "Trusted runtime authorization required");
    const Params = struct { operationId: []const u8 };
    const params = lp.tools.parseArgs(Params, arena, req.params) catch {
        return self.sendError(id, .InvalidParams, "Expected { operationId }");
    };
    self.active_session.session.secret_guard.commitPrivateOp(params.operationId) catch {
        return self.sendError(id, .InvalidRequest, "No matching pending private operation");
    };
    return self.sendResult(id, .{ .committed = true });
}

pub fn handleInternalPrivateFail(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const id = req.id orelse return;
    if (!self.trusted_runtime_request) return self.sendError(id, .InvalidRequest, "Trusted runtime authorization required");
    const Params = struct { operationId: []const u8 };
    const params = lp.tools.parseArgs(Params, arena, req.params) catch {
        return self.sendError(id, .InvalidParams, "Expected { operationId }");
    };
    self.active_session.session.secret_guard.failPrivateOpUncertain(params.operationId);
    return self.sendResult(id, .{ .locked = true, .status = "uncertain" });
}

pub fn handleInternalSetCookies(self: *Self, arena: std.mem.Allocator, req: protocol.Request) !void {
    const id = req.id orelse return;
    if (!self.trusted_runtime_request) return self.sendError(id, .InvalidRequest, "Trusted runtime authorization required");
    const raw_params = req.params orelse return self.sendError(id, .InvalidParams, "Missing params");
    if (raw_params != .object) return self.sendError(id, .InvalidParams, "Expected object params");
    const cookies_val = raw_params.object.get("cookies") orelse return self.sendError(id, .InvalidParams, "Missing cookies array");
    const cookies_json = try std.json.Stringify.valueAlloc(arena, cookies_val, .{});
    const entry = self.active_session;
    entry.enterIsolate();
    defer entry.exitIsolate();
    const count = lp.cookies.loadFromJson(entry.session, arena, cookies_json) catch {
        return self.sendError(id, .InvalidParams, "Invalid cookies payload");
    };
    return self.sendResult(id, .{ .loaded = count });
}

test "MCP.Server - Integration: synchronous smoke test" {
    const allocator = testing.allocator;
    const app = testing.test_app;

    const input =
        \\{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test-client","version":"1.0.0"}}}
    ;

    var in_reader: std.Io.Reader = .fixed(input);
    var out_alloc: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    defer out_alloc.deinit();

    var server = try Self.init(allocator, app, &out_alloc.writer);
    defer server.deinit();

    try router.processRequests(server, &in_reader, null);

    try testing.expectJson(.{ .jsonrpc = "2.0", .id = 1, .result = .{ .protocolVersion = "2024-11-05" } }, out_alloc.writer.buffered());
}

test "MCP.Server - initialize negotiates the protocol version" {
    var out_alloc: std.Io.Writer.Allocating = .init(testing.arena_allocator);
    defer out_alloc.deinit();

    var server = try Self.init(testing.allocator, testing.test_app, &out_alloc.writer);
    defer server.deinit();

    const aa = testing.arena_allocator;

    // A supported version is echoed back.
    try router.handleMessage(server, aa,
        \\{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"c","version":"1"}}}
    );
    try testing.expectJson(.{ .jsonrpc = "2.0", .id = 1, .result = .{ .protocolVersion = "2025-06-18" } }, out_alloc.writer.buffered());
    out_alloc.writer.end = 0;

    // An unknown one gets the latest supported.
    try router.handleMessage(server, aa,
        \\{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{},"clientInfo":{"name":"c","version":"1"}}}
    );
    try testing.expectJson(.{ .jsonrpc = "2.0", .id = 2, .result = .{ .protocolVersion = "2025-11-25" } }, out_alloc.writer.buffered());
    out_alloc.writer.end = 0;

    // So does a request with no version at all.
    try router.handleMessage(server, aa,
        \\{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"capabilities":{},"clientInfo":{"name":"c","version":"1"}}}
    );
    try testing.expectJson(.{ .jsonrpc = "2.0", .id = 3, .result = .{ .protocolVersion = "2025-11-25" } }, out_alloc.writer.buffered());
}
