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

const Self = @This();

/// Session every un-scoped request lands on. Over stdio there is only ever
/// this one; the HTTP transport routes to it when a client sends no
/// `Mcp-Session-Id`.
pub const default_session_id = "default";

pub const Peer = struct {
    target: ?[]const u8 = null,
    client_name: ?[]const u8 = null,
    cursor: u64 = 0,
    summary_cursor: u64 = 0,
    subscribed: bool = false,
    log_level: ?lp.Diagnostics.Level = null,
    logging_disabled: bool = false,
};

allocator: std.mem.Allocator,
app: *App,
sessions: std.StringHashMapUnmanaged(*lp.ToolSession) = .empty,
peers: std.StringHashMapUnmanaged(Peer) = .empty,
active_peer_id: []const u8 = default_session_id,
borrowed: bool = false,
/// Monotonic counter backing auto-generated session ids (`s1`, `s2`, …).
session_seq: u32 = 0,
/// Whether the transport can route a request to a named session. HTTP does
/// (`Mcp-Session-Id`); over stdio the session tools are refused, since a
/// session created there could never be addressed.
multi_session: bool = false,
/// The session the request currently being handled targets. Safe as a single
/// field because every request is dispatched on one thread, one at a time;
/// the transport sets it (via `useSession`) before each dispatch. Tools and
/// resources read it rather than threading a session through every call.
active_session: *lp.ToolSession = undefined,
transport: Transport,

pub fn init(allocator: std.mem.Allocator, app: *App, writer: *std.Io.Writer) !*Self {
    const self = try allocator.create(Self);
    errdefer allocator.destroy(self);

    self.* = .{
        .allocator = allocator,
        .app = app,
        .transport = .init(allocator, writer),
    };
    errdefer self.transport.deinit();

    self.active_session = try self.createSession(default_session_id);
    return self;
}

pub fn deinit(self: *Self) void {
    var peers = self.peers.iterator();
    while (peers.next()) |kv| {
        if (kv.value_ptr.target) |target| self.allocator.free(target);
        if (kv.value_ptr.client_name) |name| self.allocator.free(name);
        self.allocator.free(kv.key_ptr.*);
    }
    self.peers.deinit(self.allocator);
    var it = self.sessions.iterator();
    while (it.next()) |kv| self.destroySession(kv.key_ptr.*, kv.value_ptr.*);
    self.sessions.deinit(self.allocator);

    self.transport.deinit();
    self.allocator.destroy(self);
}

/// Create the session named `id`, or return the existing one. The `id` is
/// duped, so the caller keeps ownership of its slice. Sessions are
/// heap-allocated and never moved: `Browser` registers self-pointers.
pub fn createSession(self: *Self, id: []const u8) !*lp.ToolSession {
    if (self.borrowed) return error.ObserverReadOnly;
    if (self.peers.get(id)) |p| if (p.target != null) return error.ObserverReadOnly;
    if (self.sessions.get(id)) |existing| return existing;

    const owned_id = try self.allocator.dupe(u8, id);
    errdefer self.allocator.free(owned_id);

    const entry = try self.allocator.create(lp.ToolSession);
    errdefer self.allocator.destroy(entry);

    try entry.init(self.app);
    errdefer entry.deinit();

    // Only the default session is backed by the on-disk cookie file; named
    // sessions start clean so agents stay isolated by default.
    if (isDefault(id)) {
        if (self.app.config.cookieFile()) |cookie_path| {
            lp.cookies.loadFromFile(entry.session, cookie_path);
        }
    }

    try self.sessions.put(self.allocator, owned_id, entry);
    entry.exitIsolate();
    return entry;
}

fn isDefault(id: []const u8) bool {
    return std.mem.eql(u8, id, default_session_id);
}

/// Tear down the session named `id`. Returns false if no such session, or if
/// it is the default (which lives for the whole process).
pub fn closeSession(self: *Self, id: []const u8) bool {
    if (isDefault(id)) return false;
    if (self.peers.get(id)) |p| if (p.target != null) {
        return self.removePeer(id);
    };
    const kv = self.sessions.fetchRemove(id) orelse return false;
    if (self.active_session == kv.value) self.active_session = self.defaultSession();
    _ = self.removePeer(id);
    self.destroySession(kv.key, kv.value);
    return true;
}

fn removePeer(self: *Self, id: []const u8) bool {
    const kv = self.peers.fetchRemove(id) orelse return false;
    if (kv.value.target) |target| self.allocator.free(target);
    if (kv.value.client_name) |name| self.allocator.free(name);
    if (std.mem.eql(u8, self.active_peer_id, id)) self.active_peer_id = default_session_id;
    self.allocator.free(kv.key);
    return true;
}

fn destroySession(self: *Self, id: []const u8, entry: *lp.ToolSession) void {
    if (self.borrowed) {
        self.allocator.free(id);
        return;
    }
    if (isDefault(id)) {
        if (self.app.config.cookieJarFile()) |cookie_jar_path| {
            lp.cookies.saveToFile(&entry.session.cookie_jar, cookie_jar_path);
        }
    }

    entry.enterIsolate();
    entry.deinit();
    self.allocator.free(id);
    self.allocator.destroy(entry);
}

/// The session an un-scoped (stdio, or header-less HTTP) request targets.
pub fn defaultSession(self: *Self) *lp.ToolSession {
    return self.sessions.get(default_session_id).?;
}

/// Point subsequent tool/resource dispatch at the session named `id`, creating
/// it on first use. A null or empty `id` selects the default.
pub fn useSession(self: *Self, id: ?[]const u8) !*lp.ToolSession {
    const wanted = id orelse "";
    const key = if (wanted.len == 0) default_session_id else wanted;
    const connection = try self.peer(key);
    self.active_peer_id = self.peers.getKey(key).?;
    self.active_session = if (connection.target) |target|
        self.sessions.get(target) orelse return error.SessionClosed
    else if (self.borrowed)
        self.defaultSession()
    else
        try self.createSession(key);
    return self.active_session;
}

pub fn peer(self: *Self, id: []const u8) !*Peer {
    if (self.peers.getPtr(id)) |existing| return existing;
    const key = try self.allocator.dupe(u8, id);
    errdefer self.allocator.free(key);
    try self.peers.put(self.allocator, key, .{});
    return self.peers.getPtr(key).?;
}

pub fn isObserver(self: *Self) bool {
    return self.borrowed or (if (self.peers.get(self.active_peer_id)) |p| p.target != null else false);
}

pub fn observeSession(self: *Self, arena: std.mem.Allocator, target: []const u8) ![]const u8 {
    if (!self.sessions.contains(target)) return error.SessionClosed;
    const id = try self.nextSessionId(arena);
    const p = try self.peer(id);
    p.target = try self.allocator.dupe(u8, target);
    return id;
}

pub fn initBorrowed(allocator: std.mem.Allocator, app: *App, writer: *std.Io.Writer, entry: *lp.ToolSession) !*Self {
    const self = try allocator.create(Self);
    errdefer allocator.destroy(self);
    self.* = .{ .allocator = allocator, .app = app, .transport = .init(allocator, writer), .borrowed = true, .multi_session = true, .active_session = entry };
    const key = try allocator.dupe(u8, default_session_id);
    errdefer allocator.free(key);
    try self.sessions.put(allocator, key, entry);
    return self;
}

/// A session id that is not currently in use, formatted into `arena`.
pub fn nextSessionId(self: *Self, arena: std.mem.Allocator) ![]const u8 {
    while (true) {
        self.session_seq += 1;
        const candidate = try arena.print("s{d}", .{self.session_seq});
        if (!self.sessions.contains(candidate) and !self.peers.contains(candidate)) return candidate;
    }
}

/// Pump every live session's pending transfers and return the shortest time
/// the caller may block before pumping again. See `Session.idleSlice`.
pub fn idle(self: *Self) u31 {
    var wait: u31 = std.math.maxInt(u31);
    var it = self.sessions.valueIterator();
    while (it.next()) |entry| {
        // Pumping may resume JS (e.g. a completed script fetch), so it needs
        // the session's isolate current.
        entry.*.enterIsolate();
        wait = @min(wait, entry.*.session.idleSlice());
        entry.*.exitIsolate();
    }
    if (!self.multi_session) self.sendNotifications(self.allocator, self.active_peer_id, null, false) catch {};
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
    const p = try self.peer(self.active_peer_id);
    if (req.params) |params| if (params == .object) {
        if (params.object.get("clientInfo")) |info| if (info == .object) {
            if (info.object.get("name")) |name| if (name == .string and name.string.len <= 128) {
                const safe_name = try self.allocator.dupe(u8, name.string);
                if (p.client_name) |old| self.allocator.free(old);
                p.client_name = safe_name;
            };
        };
    };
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
    const session = if (p.target) |target| (self.sessions.get(target) orelse return).session else (self.sessions.get(id) orelse self.defaultSession()).session;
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
