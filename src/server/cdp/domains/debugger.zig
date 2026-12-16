// Copyright (C) 2023-2024  Lightpanda (Selecy SAS)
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
const CDP = @import("../CDP.zig");

// V8 owns breakpoint conditions, frames, exception policy and stepping.
pub fn processMessage(cmd: *CDP.Command) !void {
    const action = std.meta.stringToEnum(enum {
        enable,
        disable,
        getPossibleBreakpoints,
        getScriptSource,
        getStackTrace,
        getWasmBytecode,
        disassembleWasmModule,
        nextWasmDisassemblyChunk,
        removeBreakpoint,
        searchInContent,
        setAsyncCallStackDepth,
        setBlackboxExecutionContexts,
        setBlackboxPatterns,
        setBlackboxedRanges,
        setBreakpointsActive,
        setScriptSource,
        setSkipAllPauses,
        setPauseOnExceptions,
        // pause
        pause,
        pauseOnAsyncCall,
        @"resume",
        stepInto,
        stepOver,
        stepOut,
        continueToLocation,
        restartFrame,
        evaluateOnCallFrame,
        setReturnValue,
        setVariableValue,
        setBreakpoint,
        setBreakpointByUrl,
        setBreakpointOnFunctionCall,
        setInstrumentationBreakpoint,
    }, cmd.input.action) orelse return error.UnknownMethod;

    _ = action;
    return sendInspector(cmd);
}

fn sendInspector(cmd: *CDP.Command) !void {
    const target = try cmd.target();

    // the result to return is handled directly by the inspector.
    try target.callInspector(cmd);
}

const testing = @import("../testing.zig");

test "cdp.debugger: enable returns a debuggerId" {
    var ctx = try testing.context();
    defer ctx.deinit();

    _ = try ctx.loadBrowserContext(.{ .id = "BID-DBG", .url = "hi.html", .target_id = "FID-00000DBG01".* });
    try ctx.processMessage(.{ .id = 1, .method = "Debugger.enable" });

    var i: usize = 0;
    const result = blk: while (try ctx.getSentMessage(i)) |msg| : (i += 1) {
        const id = msg.object.get("id") orelse continue;
        if (id == .integer and id.integer == 1) break :blk msg.object.get("result").?;
    } else return error.NoResult;
    const debugger_id = result.object.get("debuggerId") orelse return error.NoDebuggerId;
    try testing.expectEqual(true, debugger_id == .string and debugger_id.string.len > 0);

    try ctx.processMessage(.{ .id = 2, .method = "Debugger.disable" });
    try ctx.expectSentResult(null, .{ .id = 2 });
}

test "cdp.debugger: scriptParsed is sent to the session that enabled it" {
    var ctx = try testing.context();
    defer ctx.deinit();

    const bc = try ctx.loadBrowserContext(.{ .id = "BID-DBG2", .url = "hi.html", .target_id = "FID-00000DBG02".*, .session_id = "SID-PRIMARY" });
    _ = try bc.attachSession(try testing.firstTarget(bc), "SID-AUX", null, &bc.cdp.link);

    try ctx.processMessage(.{ .id = 10, .method = "Debugger.enable", .sessionId = "SID-AUX" });
    try ctx.processMessage(.{ .id = 11, .method = "Runtime.evaluate", .sessionId = "SID-AUX", .params = .{ .expression = "1 + 1\n//# sourceURL=dbg-test.js" } });
    try ctx.expectSentEvent("Debugger.scriptParsed", .{ .url = "dbg-test.js" }, .{ .session_id = "SID-AUX" });

    try ctx.processMessage(.{ .id = 12, .method = "Debugger.setSkipAllPauses", .sessionId = "SID-AUX", .params = .{ .skip = true } });
    try ctx.expectSentResult(null, .{ .id = 12, .session_id = "SID-AUX" });
}

test "cdp.debugger: a debugger statement handles resume from the inbox" {
    var ctx = try testing.context();
    defer ctx.deinit();

    _ = try ctx.loadBrowserContext(.{ .id = "BID-DBG3", .url = "hi.html", .target_id = "FID-00000DBG03".*, .session_id = "SID-PRIMARY" });
    try ctx.processMessage(.{ .id = 20, .method = "Debugger.enable" });
    const arena = try testing.base.test_app.arena_pool.acquire(.tiny, "debugger resume");
    const raw = try arena.dupe(u8, "{\"id\":22,\"method\":\"Debugger.resume\",\"sessionId\":\"SID-PRIMARY\"}");
    ctx.inbox.push(arena, .{ .cdp = .{ .raw = raw, .input = .{ .id = 22, .method = "Debugger.resume", .sessionId = "SID-PRIMARY" }, .link = &ctx.cdp().link } });
    try ctx.processMessage(.{ .id = 21, .method = "Runtime.evaluate", .params = .{ .expression = "debugger; 40 + 2", .returnByValue = true } });
    try ctx.expectSentEvent("Debugger.paused", .{ .reason = "other" }, .{ .session_id = "SID-PRIMARY" });
    try ctx.expectSentEvent("Debugger.resumed", null, .{ .session_id = "SID-PRIMARY" });
    try ctx.expectSentResult(null, .{ .id = 22, .session_id = "SID-PRIMARY" });
    try ctx.expectSentResult(.{ .result = .{ .type = "number", .value = 42 } }, .{ .id = 21, .session_id = "SID-PRIMARY" });
}

test "cdp.debugger: conditional breakpoint can be armed and removed" {
    var ctx = try testing.context();
    defer ctx.deinit();
    _ = try ctx.loadBrowserContext(.{ .id = "BID-DBG4", .url = "hi.html", .target_id = "FID-00000DBG04".* });
    try ctx.processMessage(.{ .id = 30, .method = "Debugger.enable" });
    try ctx.processMessage(.{ .id = 31, .method = "Debugger.setBreakpointByUrl", .params = .{ .url = "conditional.js", .lineNumber = 2, .condition = "value === 42" } });
    try ctx.expectSentResult(.{ .breakpointId = "1:2:0:conditional.js" }, .{ .id = 31 });
    try ctx.processMessage(.{ .id = 32, .method = "Debugger.removeBreakpoint", .params = .{ .breakpointId = "1:2:0:conditional.js" } });
    try ctx.expectSentResult(null, .{ .id = 32 });
    try ctx.processMessage(.{ .id = 33, .method = "Debugger.setPauseOnExceptions", .params = .{ .state = "all" } });
    try ctx.expectSentResult(null, .{ .id = 33 });
}
