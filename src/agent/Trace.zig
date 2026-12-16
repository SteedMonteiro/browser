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

//! `--trace`: one JSON line per model call and tool call, then a summary.

const std = @import("std");
const zenai = @import("zenai");
const lp = @import("lightpanda");

const ToolResult = lp.tools.ToolResult;

const Trace = @This();

file: std.Io.File,
offset: u64 = 0,
// Model calls report from `ModelCall`'s helper thread.
mutex: std.Io.Mutex = .init,
line: std.Io.Writer.Allocating,
started_ms: u64,
model_started_ms: u64 = 0,
model_calls: u32 = 0,
tool_calls: u32 = 0,
capture_dir: ?[]const u8 = null,
capture_final_only: bool = false,
capture_count: u16 = 0,
last_frame_id: ?u32 = null,
with_results: bool,

pub fn captureTo(self: *Trace, path: []const u8, final_only: bool) !void {
    try std.Io.Dir.cwd().createDirPath(lp.io, path);
    self.capture_dir = path;
    self.capture_final_only = final_only;
}

const Capture = struct { path: ?[]const u8 = null, frameId: ?u32 = null, err: ?[]const u8 = null, truncated: bool = false };

fn captureFrame(self: *Trace, a: std.mem.Allocator, frame: ?*lp.Frame) ?Capture {
    const directory = self.capture_dir orelse return null;
    const f = frame orelse return null;
    if (self.capture_count == 128) return .{ .frameId = f._frame_id, .truncated = true };
    f._session.browser.env.isolate.enter();
    defer f._session.browser.env.isolate.exit();
    const path = a.print("{s}/{d:0>6}.png", .{ directory, self.capture_count + 1 }) catch return .{ .err = "OutOfMemory" };
    const state = lp.RenderTree.resolve(a, f.document.asNode(), .{}, f) catch |err| return .{ .err = @errorName(err) };
    var prepared = lp.screenshot.preparePng(a, state, .fromViewport(f.getViewport(), false, .layout), f) catch |err| return .{ .err = @errorName(err) };
    _ = lp.tools.writePng(&prepared, path) catch |err| return .{ .err = @errorName(err) };
    self.capture_count += 1;
    return .{ .path = path, .frameId = f._frame_id };
}

/// One final bounded journal/snapshot, including incidents after the last tool.
pub fn browser(self: *Trace, session: *lp.Session, registry: *lp.NodeRegistry) void {
    var arena: std.heap.ArenaAllocator = .init(self.line.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    session.browser.env.isolate.enter();
    defer session.browser.env.isolate.exit();
    const diagnostics = session.diagnostics.read(a, .{ .limit = 128, .maxBytes = 65536, .minLevel = .warning }) catch return;
    const observer = session.tool_observer;
    session.tool_observer = null;
    defer session.tool_observer = observer;
    var args: std.json.ObjectMap = .empty;
    if (self.last_frame_id) |id| if (session.findFrameByFrameId(id) != null) {
        args.put(a, "frameId", .{ .integer = id }) catch return;
    };
    const result = lp.tools.call(a, session, registry, "snapshot", .{ .object = args }, .{ .source = .script }) catch null;
    const frame = if (self.last_frame_id) |id| session.findFrameByFrameId(id) else session.currentFrame();
    const capture = if (self.capture_final_only) self.captureFrame(a, frame) else null;
    self.write(.{ .type = "browser", .t = self.elapsed(), .diagnostics = diagnostics, .snapshot = if (result) |r| r.text else null, .capture = capture, .captureMode = if (self.capture_final_only) "final" else "tool-checkpoints", .captureLimit = 128, .captureCount = self.capture_count });
}
pub fn create(allocator: std.mem.Allocator, path: []const u8, with_results: bool) !Trace {
    const file = try std.Io.Dir.cwd().createFile(lp.io, path, .{ .truncate = true });
    return .{ .file = file, .line = .init(allocator), .started_ms = now(), .with_results = with_results };
}

pub fn deinit(self: *Trace) void {
    self.line.deinit();
    self.file.close(lp.io);
}

pub fn run(self: *Trace, provider: []const u8, model: []const u8, task: ?[]const u8) void {
    self.write(.{ .type = "run", .t = self.elapsed(), .provider = provider, .model = model, .task_bytes = if (task) |t| t.len else 0 });
}

pub fn modelStarted(self: *Trace) void {
    self.model_started_ms = now();
}

pub fn modelCall(self: *Trace, phase: []const u8, result: *const zenai.provider.GenerateResult) void {
    self.model_calls += 1;
    self.write(.{
        .type = "model",
        .t = self.elapsed(),
        .step = self.model_calls,
        .phase = phase,
        .ms = now() - self.model_started_ms,
        .tokens = Tokens.of(result.usage),
        .finish = @tagName(result.finish_reason),
        .tool_calls = if (result.tool_calls) |calls| calls.len else 0,
    });
}

pub fn toolCall(self: *Trace, name: []const u8, arguments: ?std.json.Value, result: *const ToolResult, ms: u64, frame: ?*lp.Frame) void {
    var arena: std.heap.ArenaAllocator = .init(self.line.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    if (frame) |f| self.last_frame_id = f._frame_id;
    const capture = if (!self.capture_final_only and !std.mem.eql(u8, name, "screenshot")) self.captureFrame(a, frame) else null;
    const safe_args = if (arguments) |args| lp.redact.value(a, args, 0) catch null else null;
    const page = if (frame) |f| lp.tools.pageState(f) else null;
    self.tool_calls += 1;
    self.write(.{
        .type = "tool",
        .t = self.elapsed(),
        .step = self.tool_calls,
        .name = name,
        .args = safe_args,
        .ms = ms,
        .result_bytes = result.text.len,
        .result = if (self.with_results) result.text else null,
        .@"error" = result.is_error,
        .errorMessage = if (result.is_error) lp.redact.text(a, @import("../string.zig").truncateUtf8(result.text, 2048)) catch "[unavailable]" else null,
        .navigated = result.navigated,
        .page = if (page) |p| .{ .url = lp.redact.url(a, p.url) catch "[redacted]", .httpStatus = p.httpStatus } else null,
        .operationId = result.operation_id,
        .actor = result.actor,
        .verification = result.verification,
        .diagnostics = result.diagnostics,
        .capture = capture,
    });
}

pub fn end(self: *Trace, usage: zenai.provider.Usage) void {
    self.write(.{
        .type = "end",
        .t = self.elapsed(),
        .model_calls = self.model_calls,
        .tool_calls = self.tool_calls,
        .tokens = Tokens.of(usage),
    });
}

/// Shared with the `$usage` line so both use the same names and meanings.
pub const Tokens = struct {
    input: i32,
    cached: i32,
    cache_creation: i32,
    output: i32,

    pub fn of(u: zenai.provider.Usage) Tokens {
        return .{
            .input = u.inputTokens(),
            .cached = u.cached_tokens orelse 0,
            .cache_creation = u.cache_creation_tokens orelse 0,
            .output = u.completion_tokens orelse 0,
        };
    }
};

fn now() u64 {
    return lp.datetime.milliTimestamp(.boot);
}

fn elapsed(self: *const Trace) u64 {
    return now() - self.started_ms;
}

/// Written as each step ends, so an interrupted run still leaves a usable file.
fn write(self: *Trace, record: anytype) void {
    self.mutex.lockUncancelable(lp.io);
    defer self.mutex.unlock(lp.io);
    self.line.clearRetainingCapacity();
    std.json.Stringify.value(record, .{ .emit_null_optional_fields = false }, &self.line.writer) catch return;
    self.line.writer.writeByte('\n') catch return;
    self.file.writePositionalAll(lp.io, self.line.written(), self.offset) catch return;
    self.offset += self.line.written().len;
}

const testing = @import("../testing.zig");

test "Trace writes one JSON line per step and redacts input values" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const path = try testing.tmpPath(&tmp, "trace.jsonl");

    var trace: Trace = try .create(std.testing.allocator, path, false);
    trace.run("openai", "gpt-test", "find courts");

    var response: zenai.provider.GenerateResult = .init(std.testing.allocator);
    defer response.deinit();
    response.finish_reason = .tool_call;
    response.usage = .{ .prompt_tokens = 30, .cached_tokens = 70, .completion_tokens = 5 };
    trace.modelStarted();
    trace.modelCall("turn", &response);

    const args = try std.json.parseFromSlice(std.json.Value, std.testing.allocator,
        \\{"selector":"#pw","value":"$LP_PASSWORD"}
    , .{});
    defer args.deinit();
    trace.toolCall("fill", args.value, &.{ .text = "Filled." }, 12, null);
    trace.end(response.usage);
    trace.deinit();

    const written = try std.Io.Dir.cwd().readFileAlloc(lp.io, path, std.testing.allocator, .limited(4096));
    defer std.testing.allocator.free(written);
    var lines = std.mem.splitScalar(u8, std.mem.trimEnd(u8, written, "\n"), '\n');
    const expected_types = [_][]const u8{ "run", "model", "tool", "end" };
    var records: [expected_types.len]std.json.Parsed(std.json.Value) = undefined;
    for (&records, expected_types) |*record, expected| {
        record.* = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, lines.next().?, .{});
        try std.testing.expectEqualStrings(expected, record.value.object.get("type").?.string);
    }
    defer for (&records) |*record| record.deinit();
    try std.testing.expect(lines.next() == null);

    const tokens = records[1].value.object.get("tokens").?.object;
    try std.testing.expectEqual(100, tokens.get("input").?.integer);
    try std.testing.expectEqual(70, tokens.get("cached").?.integer);

    const tool = records[2].value.object;
    try std.testing.expectEqualStrings("[redacted]", tool.get("args").?.object.get("value").?.string);
    try std.testing.expectEqual(7, tool.get("result_bytes").?.integer);
    try std.testing.expect(tool.get("result") == null);
    try std.testing.expect(tool.get("page") == null);

    try std.testing.expectEqual(1, records[3].value.object.get("model_calls").?.integer);
}

test "Trace final-only capture and semantic journal are bounded and release allocations" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const path = try testing.tmpPath(&tmp, "trace.jsonl");
    const directory = try testing.tmpPath(&tmp, "frames");
    const png_path = try testing.tmpPath(&tmp, "frames/000001.png");
    var trace: Trace = try .create(testing.allocator, path, false);
    defer trace.deinit();
    try trace.captureTo(directory, true);

    var ts: lp.ToolSession = undefined;
    try ts.init(testing.test_app);
    defer ts.deinit();
    ts.browser.setViewportOverride(.{ .width = 32, .height = 24 });
    const page = try ts.session.createPage();
    try page.navigate("about:blank", .{});
    var runner = ts.session.runner(.{});
    try runner.waitForFrame(page.frame_id, 2000, .{ .until = .done });
    const frame = ts.session.currentFrame().?;
    trace.toolCall("evaluate", null, &.{ .text = "ok" }, 0, frame);
    try testing.expectEqual(0, trace.capture_count);
    trace.browser(ts.session, &ts.registry);
    try testing.expectEqual(1, trace.capture_count);

    const png = try std.Io.Dir.cwd().readFileAlloc(lp.io, png_path, testing.allocator, .limited(32768));
    defer testing.allocator.free(png);
    try testing.expectEqualSlices(u8, &.{ 137, 80, 78, 71, 13, 10, 26, 10 }, png[0..8]);
    const written = try std.Io.Dir.cwd().readFileAlloc(lp.io, path, testing.allocator, .limited(65536));
    defer testing.allocator.free(written);
    try testing.expect(std.mem.find(u8, written, "\"type\":\"browser\"") != null);
    try testing.expect(std.mem.find(u8, written, "\"snapshot\":") != null);
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    trace.capture_count = 128;
    try testing.expect(trace.captureFrame(arena.allocator(), frame).?.truncated);
}

test "Trace writes result text only when asked" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const path = try testing.tmpPath(&tmp, "trace.jsonl");

    var trace: Trace = try .create(std.testing.allocator, path, true);
    trace.toolCall("markdown", null, &.{ .text = "# Title" }, 3, null);
    trace.deinit();

    const written = try std.Io.Dir.cwd().readFileAlloc(lp.io, path, std.testing.allocator, .limited(4096));
    defer std.testing.allocator.free(written);
    const record = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, std.mem.trimEnd(u8, written, "\n"), .{});
    defer record.deinit();
    try std.testing.expectEqualStrings("# Title", record.value.object.get("result").?.string);
}
