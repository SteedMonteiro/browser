// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later
// Headless PCM graph shared by the time-domain analyser and WAV recorder.
const std = @import("std");
const lp = @import("lightpanda");
const js = @import("../js/js.zig");
const Frame = @import("../Frame.zig");
const Page = @import("../Page.zig");
const PageGroup = @import("../PageGroup.zig");
const Factory = @import("../Factory.zig");
const EventTarget = @import("EventTarget.zig");
const Event = @import("Event.zig");
const Blob = @import("Blob.zig");
const BlobEvent = @import("event/BlobEvent.zig");
const ErrorEvent = @import("event/ErrorEvent.zig");
const DOMException = @import("DOMException.zig");
const Performance = @import("Performance.zig");
const RATE: u32 = 48000;
const PCM_QUOTA: usize = 128 * 1024 * 1024;
const OBJECT_LIMIT = 4096;
const Sample = [2]f32;
const silent: Sample = .{ 0, 0 };

pub fn registerTypes() []const type {
    return &.{ AudioContext, AudioNode, AudioParam, OscillatorNode, AnalyserNode, AudioDestinationNode, MediaStreamAudioSourceNode, MediaStreamAudioDestinationNode, MediaStream, MediaStreamTrack, MediaDevices, MediaRecorder };
}

const Held = union(enum) {
    context: *AudioContext,
    node: *AudioNode,
    param: *AudioParam,
    stream: *MediaStream,
    track: *MediaStreamTrack,
    devices: *MediaDevices,
    recorder: *MediaRecorder,
};

// Native wrappers stay pinned until Page finalizers retire. Shutdown frees PCM,
// clears borrowed realm/frame pointers, and leaves harmless closed wrappers.
pub const Owner = struct {
    page: *Page,
    frame: ?*Frame,
    closed: bool = false,
    held: std.ArrayList(Held) = .empty,
    contexts: std.ArrayList(*AudioContext) = .empty,
    nodes: std.ArrayList(*AudioNode) = .empty,
    tracks: std.ArrayList(*MediaStreamTrack) = .empty,
    recorders: std.ArrayList(*MediaRecorder) = .empty,
    event_queues: std.ArrayList(*NotificationQueue) = .empty,
    pending_events: usize = 0,
    allocated_pcm: usize = 0,
    last_us: u64,
    remainder: u64 = 0,
    cursor: u64 = 0,
    flushing: bool = false,
    pump_queued: bool = false,
    next_id: u32 = 0,

    pub fn get(exec: *js.Execution) !*Owner {
        const frame = switch (exec.js.global) {
            .frame => |frame| frame,
            .worker => return error.NotSupported,
        };
        if (frame.window._closed) return error.InvalidStateError;
        if (frame._audio) |owner| return owner;
        if (frame.page.group._audio_owners.items.len >= 64) return error.QuotaExceeded;
        const self = try frame.page.arena.create(Owner);
        self.* = .{ .page = frame.page, .frame = frame, .last_us = Performance.highResTimestamp() };
        try frame.page.group._audio_owners.append(frame.page.arena, self);
        frame._audio = self;
        return self;
    }
    fn allocator(self: *Owner) std.mem.Allocator {
        return self.page.session.browser.allocator;
    }
    fn hold(self: *Owner, value: Held) !void {
        if (self.held.items.len >= OBJECT_LIMIT) return error.QuotaExceeded;
        try self.held.append(self.page.arena, value);
        switch (value) {
            inline else => |object| object.acquireRef(),
        }
    }
    fn id(self: *Owner) ![]const u8 {
        self.next_id += 1;
        const frame = self.frame orelse return error.InvalidStateError;
        return std.fmt.allocPrint(self.page.arena, "audio-{d}-{d}-{d}", .{ frame._frame_id, frame._loader_id, self.next_id });
    }
    fn reserve(self: *Owner, bytes: usize) !void {
        if (bytes > PCM_QUOTA - self.allocated_pcm) return error.QuotaExceeded;
        self.allocated_pcm += bytes;
    }
    fn hasWork(self: *Owner) bool {
        if (self.closed) return false;
        for (self.tracks.items) |track| if (!track.ended and track.destination.context.state == .running) return true;
        for (self.recorders.items) |recorder| if (recorder.state == .recording) return true;
        for (self.nodes.items) |node| if (node._type == .analyser and node.context.state == .running and node.inputs.items.len != 0) return true;
        return false;
    }
    fn ensurePump(self: *Owner) !void {
        if (self.pump_queued or !self.hasWork()) return;
        const frame = self.frame orelse return;
        self.pump_queued = true;
        errdefer self.pump_queued = false;
        try frame.js.scheduler.add(self, pump, 10, .{ .name = "audio.pcm", .blocks_done = false, .finalizer = cancelled });
    }
    fn cancelled(ptr: *anyopaque) void {
        const self: *Owner = @ptrCast(@alignCast(ptr));
        self.pump_queued = false;
    }
    fn pump(ptr: *anyopaque) !?u32 {
        const self: *Owner = @ptrCast(@alignCast(ptr));
        errdefer self.pump_queued = false;
        try self.flush();
        if (self.hasWork()) return 10;
        self.pump_queued = false;
        return null;
    }
    fn flush(self: *Owner) !void {
        if (self.closed or self.flushing) return;
        self.flushing = true;
        defer self.flushing = false;
        const now = Performance.highResTimestamp();
        const elapsed = now -| self.last_us;
        self.last_us = now;
        const scaled: u128 = @as(u128, elapsed) * RATE + self.remainder;
        const frames128 = scaled / 1000000;
        self.remainder = @intCast(scaled % 1000000);
        // Bound one catch-up drain after a blocked event loop; never silently
        // replace lost history with samples synthesized from the final state.
        if (frames128 > RATE * 60) {
            for (self.recorders.items) |recorder| if (recorder.state != .inactive) try recorder.finish(error.QuotaExceeded);
            for (self.contexts.items) |context| if (context.state == .running) {
                context.frames +|= @intCast(@min(frames128, std.math.maxInt(u64)));
            };
            return;
        }
        const frames: usize = @intCast(frames128);
        if (!self.hasWork()) {
            for (self.contexts.items) |context| if (context.state == .running) {
                context.frames +|= @intCast(frames);
            };
            return;
        }
        for (0..frames) |_| {
            self.cursor +%= 1;
            for (self.contexts.items) |context| if (context.state == .running) {
                context.frames +|= 1;
            };
            for (self.tracks.items) |track| if (!track.ended) {
                _ = track.sample();
            };
            for (self.nodes.items) |node| if (node._type == .analyser and node.context.state == .running) {
                _ = node.sample();
            };
            for (self.recorders.items) |recorder| {
                if (recorder.state != .recording) continue;
                recorder.appendSample(recorder.stream.sample()) catch |err| try recorder.finish(err);
            }
        }
    }
    pub fn detachContext(self: *Owner, ctx: *js.Context) void {
        if (self.closed) return;
        for (self.event_queues.items) |queue| if (queue.context == ctx) queue.close();
        for (self.recorders.items) |recorder| if (recorder.js_context == ctx) {
            recorder.discard();
            recorder.js_context = null;
        };
        for (self.contexts.items) |context| if (context.js_context == ctx) {
            context.state = .closed;
            context.js_context = null;
            for (self.tracks.items) |track| if (track.destination.context == context) {
                track.ended = true;
            };
            for (self.nodes.items) |node| if (node.context == context and node._type == .analyser) node._type.analyser.freeRing();
        };
        for (self.recorders.items) |recorder| if (recorder.state != .inactive and !recorder.stream.active()) {
            recorder.finish(null) catch |err| lp.log.debug(.browser, "audio ended", .{ .err = err });
        };
    }
    pub fn shutdown(self: *Owner) void {
        if (self.closed) return;
        self.closed = true;
        self.frame = null;
        for (self.event_queues.items) |queue| queue.close();
        for (self.contexts.items) |context| {
            context.state = .closed;
            context.js_context = null;
        }
        for (self.tracks.items) |track| track.ended = true;
        for (self.recorders.items) |recorder| {
            recorder.discard();
            recorder.js_context = null;
        }
        for (self.nodes.items) |node| if (node._type == .analyser) node._type.analyser.freeRing();
    }
    pub fn deinit(self: *Owner) void {
        self.shutdown();
        for (self.held.items) |value| switch (value) {
            inline else => |object| object.releaseRef(self.page.group),
        };
        self.held = .empty;
    }
};

pub const AudioContext = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    owner: *Owner,
    js_context: ?*js.Context,
    state: enum { running, suspended, closed } = .running,
    frames: u64 = 0,
    destination: ?*AudioDestinationNode = null,
    const Options = struct { sampleRate: ?f64 = null };
    pub fn init(options: ?Options, exec: *js.Execution) !*AudioContext {
        if (options) |opts| if (opts.sampleRate) |rate| if (rate != RATE) return error.NotSupported;
        const owner = try Owner.get(exec);
        try owner.flush();
        const self = try exec.page.factory.eventTargetWithAllocator(exec.page.arena, AudioContext{ ._proto = undefined, .owner = owner, .js_context = exec.js });
        try owner.hold(.{ .context = self });
        try owner.contexts.append(owner.page.arena, self);
        self.destination = try self.makeNode(AudioDestinationNode, .{ ._proto = undefined }, .destination);
        return self;
    }
    pub fn acquireRef(self: *AudioContext) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *AudioContext, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *AudioContext, group: *PageGroup) void {
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *AudioContext) *EventTarget {
        return self._proto;
    }
    fn requireOpen(self: *AudioContext) !void {
        if (self.state == .closed or self.owner.closed or self.js_context == null) return error.InvalidStateError;
    }
    fn makeNode(self: *AudioContext, comptime T: type, value: T, comptime tag: std.meta.Tag(AudioNode.Type)) !*T {
        try self.requireOpen();
        const result = try Factory.chainedWithAllocator(self.owner.page.arena, .{ EventTarget{ ._type = .audio_graph_node }, AudioNode{ ._proto = undefined, ._type = undefined, .context = self }, value });
        result._proto._type = @unionInit(AudioNode.Type, @tagName(tag), result);
        try self.owner.hold(.{ .node = result._proto });
        try self.owner.nodes.append(self.owner.page.arena, result._proto);
        return result;
    }
    fn createOscillator(self: *AudioContext) !*OscillatorNode {
        try self.owner.flush();
        const node = try self.makeNode(OscillatorNode, .{ ._proto = undefined }, .oscillator);
        const param = try self.owner.page.arena.create(AudioParam);
        param.* = .{ .oscillator = node };
        try self.owner.hold(.{ .param = param });
        node.frequency = param;
        return node;
    }
    fn createAnalyser(self: *AudioContext) !*AnalyserNode {
        const node = try self.makeNode(AnalyserNode, .{ ._proto = undefined }, .analyser);
        try node.resize(2048);
        return node;
    }
    fn createMediaStreamDestination(self: *AudioContext) !*MediaStreamAudioDestinationNode {
        try self.owner.flush();
        const node = try self.makeNode(MediaStreamAudioDestinationNode, .{ ._proto = undefined, .stream = undefined }, .stream_destination);
        const track = try self.owner.page.factory.eventTargetWithAllocator(self.owner.page.arena, MediaStreamTrack{ ._proto = undefined, .owner = self.owner, .destination = node._proto, .id = try self.owner.id() });
        try self.owner.hold(.{ .track = track });
        try self.owner.tracks.append(self.owner.page.arena, track);
        node.stream = try MediaStream.create(self.owner, &.{track});
        try self.owner.ensurePump();
        return node;
    }
    fn createMediaStreamSource(self: *AudioContext, stream: *MediaStream) !*MediaStreamAudioSourceNode {
        if (stream.owner != self.owner or stream.tracks.len != 1) return error.NotSupported;
        return self.makeNode(MediaStreamAudioSourceNode, .{ ._proto = undefined, .stream = stream }, .stream_source);
    }
    fn getDestination(self: *AudioContext) *AudioDestinationNode {
        return self.destination.?;
    }
    fn getSampleRate(_: *const AudioContext) u32 {
        return RATE;
    }
    fn getCurrentTime(self: *AudioContext) !f64 {
        try self.owner.flush();
        return @as(f64, @floatFromInt(self.frames)) / RATE;
    }
    fn getState(self: *const AudioContext) []const u8 {
        return @tagName(self.state);
    }
    fn @"suspend"(self: *AudioContext, exec: *js.Execution) !js.Promise {
        try self.requireOpen();
        try self.owner.flush();
        self.state = .suspended;
        try Notification.queue(self.owner, .{ .context = self }, exec.js, .statechange, null, null);
        return exec.js.local.?.resolvePromise({});
    }
    fn @"resume"(self: *AudioContext, exec: *js.Execution) !js.Promise {
        try self.requireOpen();
        try self.owner.flush();
        self.state = .running;
        try self.owner.ensurePump();
        try Notification.queue(self.owner, .{ .context = self }, exec.js, .statechange, null, null);
        return exec.js.local.?.resolvePromise({});
    }
    fn close(self: *AudioContext, exec: *js.Execution) !js.Promise {
        if (self.state != .closed) {
            try self.owner.flush();
            self.state = .closed;
            for (self.owner.tracks.items) |track| if (track.destination.context == self) try track.end();
            for (self.owner.nodes.items) |node| if (node.context == self and node._type == .analyser) node._type.analyser.freeRing();
            if (!self.owner.closed) try Notification.queue(self.owner, .{ .context = self }, exec.js, .statechange, null, null);
        }
        return exec.js.local.?.resolvePromise({});
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(AudioContext);
        pub const Meta = struct {
            pub const name = "AudioContext";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const constructor = bridge.constructor(AudioContext.init, .{});
        pub const createOscillator = bridge.function(AudioContext.createOscillator, .{});
        pub const createAnalyser = bridge.function(AudioContext.createAnalyser, .{});
        pub const createMediaStreamDestination = bridge.function(AudioContext.createMediaStreamDestination, .{});
        pub const createMediaStreamSource = bridge.function(AudioContext.createMediaStreamSource, .{});
        pub const destination = bridge.accessor(getDestination, null, .{});
        pub const sampleRate = bridge.accessor(getSampleRate, null, .{});
        pub const currentTime = bridge.accessor(getCurrentTime, null, .{});
        pub const state = bridge.accessor(getState, null, .{});
        pub const @"suspend" = bridge.function(AudioContext.@"suspend", .{});
        pub const @"resume" = bridge.function(AudioContext.@"resume", .{});
        pub const close = bridge.function(AudioContext.close, .{});
        pub const onstatechange = EventTarget.handlerAccessor(AudioContext, "statechange");
    };
};

pub const AudioNode = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    _type: Type,
    context: *AudioContext,
    inputs: std.ArrayList(*AudioNode) = .empty,
    stamp: u64 = std.math.maxInt(u64),
    cached: Sample = silent,
    pub const Type = union(enum) {
        oscillator: *OscillatorNode,
        analyser: *AnalyserNode,
        destination: *AudioDestinationNode,
        stream_source: *MediaStreamAudioSourceNode,
        stream_destination: *MediaStreamAudioDestinationNode,
    };
    pub fn acquireRef(self: *AudioNode) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *AudioNode, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *AudioNode, group: *PageGroup) void {
        if (self._type == .analyser) self._type.analyser.freeRing();
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *AudioNode) *EventTarget {
        return self._proto;
    }
    fn dependsOn(self: *AudioNode, candidate: *AudioNode, depth: usize) bool {
        if (self == candidate or depth == 64) return true;
        for (self.inputs.items) |input| if (input.dependsOn(candidate, depth + 1)) return true;
        if (self._type == .stream_source) {
            for (self._type.stream_source.stream.tracks) |track| if (track.destination.dependsOn(candidate, depth + 1)) return true;
        }
        return false;
    }
    fn connect(self: *AudioNode, destination: *AudioNode, output: ?u32, input: ?u32) !*AudioNode {
        try self.context.requireOpen();
        try destination.context.requireOpen();
        if (self.context != destination.context) return error.InvalidAccess;
        if ((output orelse 0) != 0 or (input orelse 0) != 0) return error.IndexSizeError;
        if (self._type == .destination or self._type == .stream_destination or destination._type == .oscillator or destination._type == .stream_source) return error.InvalidAccess;
        if (self.dependsOn(destination, 0)) return error.NotSupported;
        try self.context.owner.flush();
        for (destination.inputs.items) |source| if (source == self) return destination;
        if (destination.inputs.items.len == 64) return error.QuotaExceeded;
        try destination.inputs.append(self.context.owner.page.arena, self);
        try self.context.owner.ensurePump();
        return destination;
    }
    fn disconnect(self: *AudioNode, destination: ?*AudioNode) !void {
        const owner = self.context.owner;
        try owner.flush();
        var found = false;
        for (owner.nodes.items) |node| {
            if (destination) |wanted| if (node != wanted) continue;
            var i: usize = 0;
            while (i < node.inputs.items.len) {
                if (node.inputs.items[i] == self) {
                    _ = node.inputs.swapRemove(i);
                    found = true;
                } else i += 1;
            }
        }
        if (destination != null and !found and !owner.closed and self.context.state != .closed) return error.InvalidAccess;
    }
    fn sample(self: *AudioNode) Sample {
        const owner = self.context.owner;
        if (self.stamp == owner.cursor) return self.cached;
        self.stamp = owner.cursor;
        self.cached = silent;
        if (owner.closed or self.context.state != .running) return silent;
        self.cached = switch (self._type) {
            .oscillator => |oscillator| oscillator.sample(),
            .stream_source => |source| source.stream.sample(),
            else => blk: {
                var mixed = silent;
                for (self.inputs.items) |input| {
                    const value = input.sample();
                    mixed[0] += value[0];
                    mixed[1] += value[1];
                }
                if (self._type == .analyser) self._type.analyser.push((mixed[0] + mixed[1]) * 0.5);
                break :blk mixed;
            },
        };
        return self.cached;
    }
    fn getContext(self: *const AudioNode) *AudioContext {
        return self.context;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(AudioNode);
        pub const Meta = struct {
            pub const name = "AudioNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const connect = bridge.function(AudioNode.connect, .{});
        pub const disconnect = bridge.function(AudioNode.disconnect, .{});
        pub const context = bridge.accessor(getContext, null, .{});
    };
};

pub const AudioParam = struct {
    _rc: lp.RC = .{},
    oscillator: *OscillatorNode,
    value: f64 = 440,
    pub fn acquireRef(self: *AudioParam) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *AudioParam, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(_: *AudioParam, _: *PageGroup) void {}
    fn getValue(self: *const AudioParam) f64 {
        return self.value;
    }
    fn setValue(self: *AudioParam, value: f64) !void {
        if (!std.math.isFinite(value)) return error.TypeError;
        if (@abs(value) > RATE / 2) return error.NotSupported;
        const context = self.oscillator._proto.context;
        try context.requireOpen();
        try context.owner.flush();
        self.oscillator.advancePhase();
        self.value = value;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(AudioParam);
        pub const Meta = struct {
            pub const name = "AudioParam";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const value = bridge.accessor(getValue, setValue, .{});
        pub const defaultValue = bridge.property(@as(f64, 440), .{ .template = false });
    };
};

pub const OscillatorNode = struct {
    pub const Proto = AudioNode;
    _proto: *AudioNode,
    frequency: *AudioParam = undefined,
    started: bool = false,
    start_frame: u64 = 0,
    stop_frame: ?u64 = null,
    phase_frame: u64 = 0,
    phase: f64 = 0,
    fn getFrequency(self: *const OscillatorNode) *AudioParam {
        return self.frequency;
    }
    fn getType(_: *const OscillatorNode) []const u8 {
        return "sine";
    }
    fn setType(_: *OscillatorNode, value: []const u8) !void {
        if (!std.mem.eql(u8, value, "sine")) return error.NotSupported;
    }
    fn timeFrame(time: f64) !u64 {
        if (!std.math.isFinite(time) or time < 0) return error.RangeError;
        if (time >= @as(f64, @floatFromInt(@as(u64, std.math.maxInt(u64)) / @as(u64, RATE)))) return error.RangeError;
        return @intFromFloat(time * RATE);
    }
    fn start(self: *OscillatorNode, when: ?f64) !void {
        const context = self._proto.context;
        try context.requireOpen();
        if (self.started) return error.InvalidStateError;
        const frame = try timeFrame(when orelse 0);
        try context.owner.flush();
        self.started = true;
        self.start_frame = @max(frame, context.frames);
        self.phase_frame = self.start_frame;
        try context.owner.ensurePump();
    }
    fn stop(self: *OscillatorNode, when: ?f64) !void {
        const context = self._proto.context;
        if (!self.started) return error.InvalidStateError;
        const frame = try timeFrame(when orelse 0);
        try context.owner.flush();
        self.stop_frame = @max(frame, context.frames);
    }
    fn advancePhase(self: *OscillatorNode) void {
        if (!self.started) return;
        const frame = self._proto.context.frames;
        if (frame <= self.phase_frame) return;
        const end = if (self.stop_frame) |stop_frame| @min(frame, stop_frame) else frame;
        const delta = end -| self.phase_frame;
        self.phase = @mod(self.phase + 2 * std.math.pi * self.frequency.value * @as(f64, @floatFromInt(delta)) / RATE, 2 * std.math.pi);
        self.phase_frame = frame;
    }
    fn sample(self: *OscillatorNode) Sample {
        const frame = self._proto.context.frames;
        if (!self.started or frame < self.start_frame) return silent;
        self.advancePhase();
        if (self.stop_frame) |end| if (frame >= end) return silent;
        const value: f32 = @floatCast(@sin(self.phase));
        return .{ value, value };
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(OscillatorNode);
        pub const Meta = struct {
            pub const name = "OscillatorNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const frequency = bridge.accessor(getFrequency, null, .{});
        pub const @"type" = bridge.accessor(getType, setType, .{});
        pub const start = bridge.function(OscillatorNode.start, .{});
        pub const stop = bridge.function(OscillatorNode.stop, .{});
    };
};

pub const AnalyserNode = struct {
    pub const Proto = AudioNode;
    _proto: *AudioNode,
    fft_size: u32 = 2048,
    smoothing: f64 = 0.8,
    ring: []f32 = &.{},
    position: usize = 0,
    filled: usize = 0,
    fn freeRing(self: *AnalyserNode) void {
        if (self.ring.len == 0) return;
        const owner = self._proto.context.owner;
        owner.allocated_pcm -= self.ring.len * @sizeOf(f32);
        owner.allocator().free(self.ring);
        self.ring = &.{};
        self.position = 0;
        self.filled = 0;
    }
    fn resize(self: *AnalyserNode, size: u32) !void {
        if (size < 32 or size > 32768 or !std.math.isPowerOfTwo(size)) return error.IndexSizeError;
        const context = self._proto.context;
        try context.requireOpen();
        try context.owner.flush();
        if (size == self.ring.len) return;
        const owner = context.owner;
        const new_bytes = size * @sizeOf(f32);
        // The old ring remains valid until the replacement allocation succeeds.
        try owner.reserve(new_bytes);
        errdefer owner.allocated_pcm -= new_bytes;
        const ring = try owner.allocator().alloc(f32, size);
        @memset(ring, 0);
        const count = @min(self.filled, size);
        for (0..count) |i| ring[i] = self.ring[(self.position + self.ring.len - count + i) % self.ring.len];
        self.freeRing();
        self.ring = ring;
        self.position = count % size;
        self.filled = count;
        self.fft_size = size;
    }
    fn push(self: *AnalyserNode, value: f32) void {
        if (self.ring.len == 0) return;
        self.ring[self.position] = value;
        self.position = (self.position + 1) % self.ring.len;
        self.filled = @min(self.filled + 1, self.ring.len);
    }
    fn getFftSize(self: *const AnalyserNode) u32 {
        return self.fft_size;
    }
    fn getFrequencyBinCount(self: *const AnalyserNode) u32 {
        return self.fft_size / 2;
    }
    fn getSmoothing(self: *const AnalyserNode) f64 {
        return self.smoothing;
    }
    fn setSmoothing(self: *AnalyserNode, value: f64) !void {
        if (!std.math.isFinite(value) or value < 0 or value > 1) return error.IndexSizeError;
        self.smoothing = value;
    }
    fn getByteTimeDomainData(self: *AnalyserNode, value: js.Value) !void {
        if (!value.isUint8Array()) return error.TypeError;
        const view: js.ArrayBufferRef(.uint8) = .{ .local = value.local, .handle = value.handle };
        const array = view.slice();
        try self._proto.context.owner.flush();
        for (array[0..@min(array.len, self.fft_size)], 0..) |*item, i| {
            var sample_value: f32 = 0;
            const padding = self.fft_size - self.filled;
            if (self.ring.len != 0 and i >= padding) sample_value = self.ring[(self.position + self.ring.len - self.filled + i - padding) % self.ring.len];
            item.* = @intFromFloat(@min(255, @max(0, @floor(128 * (1 + sample_value)))));
        }
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(AnalyserNode);
        pub const Meta = struct {
            pub const name = "AnalyserNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const fftSize = bridge.accessor(getFftSize, AnalyserNode.resize, .{});
        pub const frequencyBinCount = bridge.accessor(getFrequencyBinCount, null, .{});
        pub const smoothingTimeConstant = bridge.accessor(getSmoothing, setSmoothing, .{});
        pub const getByteTimeDomainData = bridge.function(AnalyserNode.getByteTimeDomainData, .{});
    };
};

pub const AudioDestinationNode = struct {
    pub const Proto = AudioNode;
    _proto: *AudioNode,
    pub const JsApi = struct {
        pub const bridge = js.Bridge(AudioDestinationNode);
        pub const Meta = struct {
            pub const name = "AudioDestinationNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
    };
};
pub const MediaStreamAudioSourceNode = struct {
    pub const Proto = AudioNode;
    _proto: *AudioNode,
    stream: *MediaStream,
    fn getStream(self: *const MediaStreamAudioSourceNode) *MediaStream {
        return self.stream;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaStreamAudioSourceNode);
        pub const Meta = struct {
            pub const name = "MediaStreamAudioSourceNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const mediaStream = bridge.accessor(getStream, null, .{});
    };
};
pub const MediaStreamAudioDestinationNode = struct {
    pub const Proto = AudioNode;
    _proto: *AudioNode,
    stream: *MediaStream,
    fn getStream(self: *const MediaStreamAudioDestinationNode) *MediaStream {
        return self.stream;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaStreamAudioDestinationNode);
        pub const Meta = struct {
            pub const name = "MediaStreamAudioDestinationNode";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const stream = bridge.accessor(getStream, null, .{});
    };
};

pub const MediaStream = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    owner: *Owner,
    tracks: []*MediaStreamTrack,
    id: []const u8,
    pub fn init(tracks: ?[]*MediaStreamTrack, exec: *js.Execution) !*MediaStream {
        return create(try Owner.get(exec), tracks orelse &.{});
    }
    fn create(owner: *Owner, tracks: []const *MediaStreamTrack) !*MediaStream {
        if (tracks.len > 1) return error.NotSupported;
        for (tracks) |track| if (track.owner != owner) return error.NotSupported;
        const self = try owner.page.factory.eventTargetWithAllocator(owner.page.arena, MediaStream{ ._proto = undefined, .owner = owner, .tracks = try owner.page.arena.dupe(*MediaStreamTrack, tracks), .id = try owner.id() });
        try owner.hold(.{ .stream = self });
        return self;
    }
    pub fn acquireRef(self: *MediaStream) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *MediaStream, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *MediaStream, group: *PageGroup) void {
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *MediaStream) *EventTarget {
        return self._proto;
    }
    fn getTracks(self: *const MediaStream) []const *MediaStreamTrack {
        return self.tracks;
    }
    fn active(self: *const MediaStream) bool {
        if (self.owner.closed) return false;
        for (self.tracks) |track| if (!track.ended) return true;
        return false;
    }
    fn sample(self: *const MediaStream) Sample {
        var mixed = silent;
        for (self.tracks) |track| {
            const value = track.sample();
            mixed[0] += value[0];
            mixed[1] += value[1];
        }
        return mixed;
    }
    fn getId(self: *const MediaStream) []const u8 {
        return self.id;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaStream);
        pub const Meta = struct {
            pub const name = "MediaStream";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const constructor = bridge.constructor(MediaStream.init, .{});
        pub const getTracks = bridge.function(MediaStream.getTracks, .{});
        pub const getAudioTracks = bridge.function(MediaStream.getTracks, .{});
        pub const active = bridge.accessor(MediaStream.active, null, .{});
        pub const id = bridge.accessor(getId, null, .{});
    };
};

pub const MediaStreamTrack = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    owner: *Owner,
    destination: *AudioNode,
    id: []const u8,
    ended: bool = false,
    enabled: bool = true,
    pub fn acquireRef(self: *MediaStreamTrack) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *MediaStreamTrack, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *MediaStreamTrack, group: *PageGroup) void {
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *MediaStreamTrack) *EventTarget {
        return self._proto;
    }
    fn stop(self: *MediaStreamTrack) !void {
        if (self.ended) return;
        try self.owner.flush();
        try self.end();
    }
    fn end(self: *MediaStreamTrack) !void {
        if (self.ended) return;
        self.ended = true;
        // track.stop() does not fire ended; ending all tracks stops recorders.
        for (self.owner.recorders.items) |recorder| if (recorder.state != .inactive and !recorder.stream.active()) try recorder.finish(null);
    }
    fn sample(self: *const MediaStreamTrack) Sample {
        if (self.ended or !self.enabled or self.owner.closed) return silent;
        return self.destination.sample();
    }
    fn getId(self: *const MediaStreamTrack) []const u8 {
        return self.id;
    }
    fn getState(self: *const MediaStreamTrack) []const u8 {
        return if (self.ended or self.owner.closed) "ended" else "live";
    }
    fn getEnabled(self: *const MediaStreamTrack) bool {
        return self.enabled;
    }
    fn setEnabled(self: *MediaStreamTrack, enabled: bool) !void {
        try self.owner.flush();
        self.enabled = enabled;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaStreamTrack);
        pub const Meta = struct {
            pub const name = "MediaStreamTrack";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const stop = bridge.function(MediaStreamTrack.stop, .{});
        pub const readyState = bridge.accessor(getState, null, .{});
        pub const enabled = bridge.accessor(getEnabled, setEnabled, .{});
        pub const id = bridge.accessor(getId, null, .{});
        pub const kind = bridge.property("audio", .{ .template = false });
        pub const muted = bridge.property(false, .{ .template = false });
    };
};

pub const MediaDevices = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    owner: *Owner,
    pub fn init(exec: *js.Execution) !*MediaDevices {
        const owner = try Owner.get(exec);
        const self = try owner.page.factory.eventTargetWithAllocator(owner.page.arena, MediaDevices{ ._proto = undefined, .owner = owner });
        try owner.hold(.{ .devices = self });
        return self;
    }
    pub fn acquireRef(self: *MediaDevices) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *MediaDevices, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *MediaDevices, group: *PageGroup) void {
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *MediaDevices) *EventTarget {
        return self._proto;
    }
    const Constraints = struct { audio: ?js.Value = null, video: ?js.Value = null };
    fn requested(value: ?js.Value) !bool {
        const val = value orelse return false;
        if (val.isNullOrUndefined()) return false;
        if (val.isObject()) return true;
        if (!val.isBoolean()) return error.TypeError;
        return val.toZig(bool);
    }
    fn reject(exec: *js.Execution, name: []const u8, message: []const u8) !js.Promise {
        const local = exec.js.local.?;
        const resolver = local.createPromiseResolver();
        try resolver.rejectValue(try local.zigValueToJs(DOMException.init(message, name), .{}));
        return resolver.promise();
    }
    fn getUserMedia(self: *MediaDevices, constraints: Constraints, exec: *js.Execution) !js.Promise {
        const audio = try requested(constraints.audio);
        const video = try requested(constraints.video);
        if (!audio and !video) return exec.js.local.?.rejectPromise(.{ .type_error = "At least one media type is required" });
        if (self.owner.closed or self.owner.frame == null) return reject(exec, "InvalidStateError", "The document is closed");
        if (!exec.isSecureContext()) return reject(exec, "NotAllowedError", "Media capture requires a secure context");
        const permissions = &exec.session.browser.permissions;
        if ((audio and permissions.get("microphone") == .denied) or (video and permissions.get("camera") == .denied)) return reject(exec, "NotAllowedError", "Media capture permission was denied");
        // This headless runtime has no capture devices. Never substitute a
        // synthetic stream for a requested microphone/camera.
        return reject(exec, "NotFoundError", "No capture device is available");
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaDevices);
        pub const Meta = struct {
            pub const name = "MediaDevices";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const getUserMedia = bridge.function(MediaDevices.getUserMedia, .{});
    };
};

pub const MediaRecorder = struct {
    pub const Proto = EventTarget;
    _proto: *EventTarget,
    _rc: lp.RC = .{},
    owner: *Owner,
    js_context: ?*js.Context,
    stream: *MediaStream,
    state: enum { inactive, recording, paused } = .inactive,
    pcm: std.ArrayList(u8) = .empty,
    const Options = struct { mimeType: []const u8 = "" };
    pub fn init(stream: *MediaStream, options: ?Options, exec: *js.Execution) !*MediaRecorder {
        const owner = try Owner.get(exec);
        if (stream.owner != owner or stream.tracks.len > 1) return error.NotSupported;
        if (!isTypeSupported(if (options) |o| o.mimeType else "")) return error.NotSupported;
        const self = try owner.page.factory.eventTargetWithAllocator(owner.page.arena, MediaRecorder{ ._proto = undefined, .owner = owner, .js_context = exec.js, .stream = stream });
        try owner.hold(.{ .recorder = self });
        try owner.recorders.append(owner.page.arena, self);
        return self;
    }
    pub fn acquireRef(self: *MediaRecorder) void {
        self._rc.acquire();
    }
    pub fn releaseRef(self: *MediaRecorder, group: *PageGroup) void {
        self._rc.release(self, group);
    }
    pub fn deinit(self: *MediaRecorder, group: *PageGroup) void {
        self.discard();
        group.event_listeners.removeTarget(self.asEventTarget());
    }
    pub fn asEventTarget(self: *MediaRecorder) *EventTarget {
        return self._proto;
    }
    fn isTypeSupported(mime: []const u8) bool {
        const value = std.mem.trim(u8, mime, &std.ascii.whitespace);
        return value.len == 0 or std.ascii.eqlIgnoreCase(value, "audio/wav");
    }
    fn requireOpen(self: *MediaRecorder) !*js.Context {
        if (self.owner.closed) return error.InvalidStateError;
        return self.js_context orelse error.InvalidStateError;
    }
    fn reserveBytes(self: *MediaRecorder, needed: usize) !void {
        if (needed <= self.pcm.capacity) return;
        if (needed > PCM_QUOTA) return error.QuotaExceeded;
        const capacity = std.mem.alignForward(usize, needed, 64 * 1024);
        const extra = capacity - self.pcm.capacity;
        try self.owner.reserve(extra);
        errdefer self.owner.allocated_pcm -= extra;
        try self.pcm.ensureTotalCapacityPrecise(self.owner.allocator(), capacity);
    }
    fn freePCM(self: *MediaRecorder) void {
        self.owner.allocated_pcm -= self.pcm.capacity;
        self.pcm.deinit(self.owner.allocator());
        self.pcm = .empty;
    }
    fn discard(self: *MediaRecorder) void {
        self.state = .inactive;
        self.freePCM();
    }
    fn start(self: *MediaRecorder, timeslice: ?u32) !void {
        const ctx = try self.requireOpen();
        if (self.state != .inactive) return error.InvalidStateError;
        if (timeslice != null) return error.NotSupported;
        if (!self.stream.active() or self.stream.tracks.len != 1) return error.NotSupported;
        try self.owner.flush();
        errdefer self.discard();
        try self.reserveBytes(44);
        self.pcm.items.len = 44;
        @memset(self.pcm.items, 0);
        self.state = .recording;
        try Notification.queue(self.owner, .{ .recorder = self }, ctx, .start, null, null);
        try self.owner.ensurePump();
    }
    fn pause(self: *MediaRecorder) !void {
        const ctx = try self.requireOpen();
        if (self.state == .inactive) return error.InvalidStateError;
        if (self.state == .paused) return;
        try self.owner.flush();
        if (self.state == .inactive) return;
        self.state = .paused;
        try Notification.queue(self.owner, .{ .recorder = self }, ctx, .pause, null, null);
    }
    fn @"resume"(self: *MediaRecorder) !void {
        const ctx = try self.requireOpen();
        if (self.state == .inactive) return error.InvalidStateError;
        if (self.state == .recording) return;
        try self.owner.flush();
        if (self.state == .inactive) return;
        self.state = .recording;
        try Notification.queue(self.owner, .{ .recorder = self }, ctx, .@"resume", null, null);
        try self.owner.ensurePump();
    }
    fn stop(self: *MediaRecorder) !void {
        if (self.state == .inactive) return;
        _ = try self.requireOpen();
        try self.owner.flush();
        if (self.state != .inactive) try self.finish(null);
    }
    fn appendSample(self: *MediaRecorder, sample: Sample) !void {
        const end = self.pcm.items.len;
        const needed = std.math.add(usize, end, 4) catch return error.QuotaExceeded;
        try self.reserveBytes(needed);
        self.pcm.items.len = needed;
        for (sample, 0..) |value, channel| {
            const clipped = @min(1, @max(-1, value));
            const integer: i16 = @intFromFloat(@round(clipped * (if (clipped < 0) @as(f32, 32768) else @as(f32, 32767))));
            std.mem.writeInt(i16, self.pcm.items[end + channel * 2 ..][0..2], integer, .little);
        }
    }
    fn finish(self: *MediaRecorder, failure: ?anyerror) !void {
        if (self.state == .inactive) return;
        self.state = .inactive;
        defer self.freePCM();
        const ctx = self.js_context orelse return;
        if (self.owner.closed) return;
        const data_bytes = self.pcm.items.len - 44;
        const file_size = self.pcm.items.len - 8;
        if (file_size > std.math.maxInt(u32)) return error.QuotaExceeded;
        const bytes = self.pcm.items;
        @memcpy(bytes[0..4], "RIFF");
        std.mem.writeInt(u32, bytes[4..8], @intCast(file_size), .little);
        @memcpy(bytes[8..16], "WAVEfmt ");
        std.mem.writeInt(u32, bytes[16..20], 16, .little);
        std.mem.writeInt(u16, bytes[20..22], 1, .little);
        std.mem.writeInt(u16, bytes[22..24], 2, .little);
        std.mem.writeInt(u32, bytes[24..28], RATE, .little);
        std.mem.writeInt(u32, bytes[28..32], RATE * 4, .little);
        std.mem.writeInt(u16, bytes[32..34], 4, .little);
        std.mem.writeInt(u16, bytes[34..36], 16, .little);
        @memcpy(bytes[36..40], "data");
        std.mem.writeInt(u32, bytes[40..44], @intCast(data_bytes), .little);
        const blob = try Blob.initFromBytes(bytes, "audio/wav", &ctx.execution);
        blob.acquireRef();
        defer blob.releaseRef(self.owner.page.group);
        if (failure) |err| try Notification.queue(self.owner, .{ .recorder = self }, ctx, .@"error", null, err);
        try Notification.queue(self.owner, .{ .recorder = self }, ctx, .dataavailable, blob, null);
        try Notification.queue(self.owner, .{ .recorder = self }, ctx, .stop, null, null);
    }
    fn getState(self: *const MediaRecorder) []const u8 {
        return @tagName(self.state);
    }
    fn getMimeType(_: *const MediaRecorder) []const u8 {
        return "audio/wav";
    }
    fn getStream(self: *const MediaRecorder) *MediaStream {
        return self.stream;
    }
    pub const JsApi = struct {
        pub const bridge = js.Bridge(MediaRecorder);
        pub const Meta = struct {
            pub const name = "MediaRecorder";
            pub const prototype_chain = bridge.prototypeChain();
            pub var class_id: bridge.ClassId = undefined;
        };
        pub const constructor = bridge.constructor(MediaRecorder.init, .{});
        pub const isTypeSupported = bridge.function(MediaRecorder.isTypeSupported, .{ .static = true });
        pub const start = bridge.function(MediaRecorder.start, .{});
        pub const pause = bridge.function(MediaRecorder.pause, .{});
        pub const @"resume" = bridge.function(MediaRecorder.@"resume", .{});
        pub const stop = bridge.function(MediaRecorder.stop, .{});
        pub const state = bridge.accessor(getState, null, .{});
        pub const mimeType = bridge.accessor(getMimeType, null, .{});
        pub const stream = bridge.accessor(getStream, null, .{});
        pub const onstart = EventTarget.handlerAccessor(MediaRecorder, "start");
        pub const onpause = EventTarget.handlerAccessor(MediaRecorder, "pause");
        pub const onresume = EventTarget.handlerAccessor(MediaRecorder, "resume");
        pub const ondataavailable = EventTarget.handlerAccessor(MediaRecorder, "dataavailable");
        pub const onstop = EventTarget.handlerAccessor(MediaRecorder, "stop");
        pub const onerror = EventTarget.handlerAccessor(MediaRecorder, "error");
    };
};

const Notification = struct {
    owner: *Owner,
    target: Target,
    arena: *lp.Arena,
    kind: Kind,
    blob: ?*Blob,
    failure: ?anyerror,
    next: ?*Notification = null,
    const Kind = enum { start, pause, @"resume", dataavailable, stop, @"error", statechange };
    const Target = union(enum) { recorder: *MediaRecorder, context: *AudioContext };
    fn context(target: Target) ?*js.Context {
        return switch (target) {
            inline else => |object| object.js_context,
        };
    }
    fn queue(owner: *Owner, target: Target, _: *js.Context, kind: Kind, blob: ?*Blob, failure: ?anyerror) !void {
        if (owner.closed) return;
        const ctx = context(target) orelse return;
        if (owner.pending_events >= OBJECT_LIMIT) return error.QuotaExceeded;
        const events = try NotificationQueue.get(owner, ctx);
        const arena = try owner.page.getArena(.tiny, "audio.event");
        errdefer arena.release();
        const self = try arena.create(Notification);
        self.* = .{ .owner = owner, .target = target, .arena = arena, .kind = kind, .blob = blob, .failure = failure };
        switch (target) {
            inline else => |object| object.acquireRef(),
        }
        errdefer switch (target) {
            inline else => |object| object.releaseRef(owner.page.group),
        };
        if (blob) |value| value.acquireRef();
        errdefer if (blob) |value| value.releaseRef(owner.page.group);
        try events.schedule();
        owner.pending_events += 1;
        events.append(self);
    }
    fn deinit(self: *Notification) void {
        self.owner.pending_events -= 1;
        if (self.blob) |blob| blob.releaseRef(self.owner.page.group);
        switch (self.target) {
            inline else => |object| object.releaseRef(self.owner.page.group),
        }
        self.arena.release();
    }
    fn deliver(self: *Notification, ctx: *js.Context) !void {
        if (self.owner.closed or context(self.target) != ctx) return;
        const page = self.owner.page;
        const frame = self.owner.frame orelse return;
        const event = switch (self.kind) {
            .dataavailable => (try BlobEvent.initTrusted(self.blob.?, page)).asEvent(),
            .@"error" => blk: {
                var scope: js.Local.Scope = undefined;
                ctx.localScope(&scope);
                defer scope.deinit();
                const name = if (self.failure.? == error.QuotaExceeded) "QuotaExceededError" else "UnknownError";
                const value = try scope.local.zigValueToJs(DOMException.init("Audio capture failed", name), .{});
                const global = try value.persist();
                errdefer global.release();
                break :blk (try ErrorEvent.initTrusted(comptime .wrap("error"), .{ .@"error" = global, .message = "Audio capture failed" }, page)).asEvent();
            },
            else => try Event.initTrusted(try lp.String.init(page.arena, @tagName(self.kind), .{}), null, page),
        };
        event.acquireRef();
        defer event.releaseRef(page.group);
        const target = switch (self.target) {
            inline else => |object| object.asEventTarget(),
        };
        try frame._event_manager.base.dispatchDirect(ctx, target, event, page, .{ .context = "audio.event" });
    }
};

// One retrying task per realm keeps native events in their original FIFO order.
const NotificationQueue = struct {
    owner: *Owner,
    context: ?*js.Context,
    head: ?*Notification = null,
    tail: ?*Notification = null,
    scheduled: bool = false,

    fn get(owner: *Owner, ctx: *js.Context) !*NotificationQueue {
        for (owner.event_queues.items) |queue| if (queue.context == ctx) return queue;
        if (owner.event_queues.items.len >= OBJECT_LIMIT) return error.QuotaExceeded;
        const self = try owner.page.arena.create(NotificationQueue);
        self.* = .{ .owner = owner, .context = ctx };
        try owner.event_queues.append(owner.page.arena, self);
        return self;
    }
    fn schedule(self: *NotificationQueue) !void {
        if (self.scheduled) return;
        const ctx = self.context orelse return error.InvalidStateError;
        self.scheduled = true;
        errdefer self.scheduled = false;
        try ctx.scheduler.add(self, run, 0, .{ .name = "audio.events", .finalizer = cancelled });
    }
    fn append(self: *NotificationQueue, notification: *Notification) void {
        if (self.tail) |tail| tail.next = notification else self.head = notification;
        self.tail = notification;
    }
    fn pop(self: *NotificationQueue) ?*Notification {
        const notification = self.head orelse return null;
        self.head = notification.next;
        if (self.head == null) self.tail = null;
        return notification;
    }
    fn cancel(self: *NotificationQueue) void {
        self.scheduled = false;
        while (self.pop()) |notification| notification.deinit();
    }
    fn close(self: *NotificationQueue) void {
        self.context = null;
        self.cancel();
    }
    fn cancelled(ptr: *anyopaque) void {
        const self: *NotificationQueue = @ptrCast(@alignCast(ptr));
        self.cancel();
    }
    fn run(ptr: *anyopaque) !?u32 {
        const self: *NotificationQueue = @ptrCast(@alignCast(ptr));
        if (self.owner.closed or self.context == null) {
            self.cancel();
            return null;
        }
        const ctx = self.context.?;
        if (ctx.global.session().script_execution_disabled) return 10;
        if (self.pop()) |notification| {
            // Pop before page callbacks: teardown can cancel the remaining queue.
            defer notification.deinit();
            notification.deliver(ctx) catch |err| lp.log.debug(.browser, "audio event", .{ .err = err });
        }
        if (self.head != null) return 1;
        self.scheduled = false;
        return null;
    }
};
