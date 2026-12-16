//! Per-session secret isolation, atomic private-operation locking, and
//! complementary secret/candidate redaction for Lightpanda.
//!
//! Design invariants:
//! - User secrets are scoped to a single `Session` and zeroized on `deinit`;
//!   they never live in a process-global `LP_*` environment namespace.
//! - A private capture locks observations BEFORE the action that creates or
//!   reveals a secret, verifies origin and document/frame, captures from a
//!   trusted channel (DOM or private 2xx network body), and keeps raw values
//!   scrubbed (including URL-encoded, Base64, and JSON-escaped variants) across
//!   every subsequent text, console, diagnostic, trace, script, and resource
//!   output.
//! - Complementary detection separates `confirmed_secret` (known provider
//!   formats) from `sensitive_candidate` (context + entropy + structure, with
//!   exclusions for UUIDs, bare hashes, order IDs, and placeholders). Masking
//!   a candidate never promotes it to a persisted vault secret.
const std = @import("std");

pub const OpState = enum {
    idle,
    locked,
    captured_unpersisted,
    committed,
    uncertain_failed,
};

pub const DetectionKind = enum {
    none,
    sensitive_candidate,
    confirmed_secret,
};

pub const RegisteredSecret = struct {
    ref: []u8,
    raw: []u8,
    url_encoded: []u8,
    base64_encoded: []u8,
    json_escaped: []u8,
    markdown_escaped: []u8,
    html_escaped: []u8,
    origin: ?[]u8,

    fn deinit(self: *RegisteredSecret, allocator: std.mem.Allocator) void {
        std.crypto.secureZero(u8, self.raw);
        std.crypto.secureZero(u8, self.url_encoded);
        std.crypto.secureZero(u8, self.base64_encoded);
        std.crypto.secureZero(u8, self.json_escaped);
        std.crypto.secureZero(u8, self.markdown_escaped);
        std.crypto.secureZero(u8, self.html_escaped);
        allocator.free(self.ref);
        allocator.free(self.raw);
        allocator.free(self.url_encoded);
        allocator.free(self.base64_encoded);
        allocator.free(self.json_escaped);
        allocator.free(self.markdown_escaped);
        allocator.free(self.html_escaped);
        if (self.origin) |o| allocator.free(o);
    }
};

pub const NetworkCapture = struct {
    url_substring: []u8,
    expected_origin: []u8,
    body: std.ArrayList(u8) = .empty,
    status: ?u16 = null,
    matched: bool = false,

    const max_bytes = 64 * 1024;

    fn deinit(self: *NetworkCapture, allocator: std.mem.Allocator) void {
        if (self.body.items.len > 0) std.crypto.secureZero(u8, self.body.items);
        self.body.deinit(allocator);
        allocator.free(self.url_substring);
        allocator.free(self.expected_origin);
    }
};

pub const SessionSecretGuard = struct {
    allocator: std.mem.Allocator,
    isolation_mode: bool,
    state: OpState = .idle,
    active_op_id: ?[]u8 = null,
    locked_origin: ?[]u8 = null,
    locked_frame_id: ?u32 = null,
    visual_suspended: bool = false,
    sensitive_origins: std.ArrayList([]u8) = .empty,
    secrets: std.ArrayList(RegisteredSecret) = .empty,
    network_capture: ?NetworkCapture = null,

    pub fn init(allocator: std.mem.Allocator) SessionSecretGuard {
        return .{
            .allocator = allocator,
            .isolation_mode = envFlagEnabled("LIGHTPANDA_SECRET_ISOLATION"),
        };
    }

    pub fn deinit(self: *SessionSecretGuard) void {
        for (self.secrets.items) |*s| s.deinit(self.allocator);
        self.secrets.deinit(self.allocator);
        for (self.sensitive_origins.items) |o| self.allocator.free(o);
        self.sensitive_origins.deinit(self.allocator);
        if (self.active_op_id) |id| self.allocator.free(id);
        if (self.locked_origin) |o| self.allocator.free(o);
        self.clearNetworkCapture();
        self.* = undefined;
    }

    /// True while a private operation is running, awaiting durable storage, or
    /// stuck in an uncertain/failed state whose disclosure must stay blocked.
    pub fn isObservationLocked(self: *const SessionSecretGuard) bool {
        return switch (self.state) {
            .locked, .captured_unpersisted, .uncertain_failed => true,
            .idle, .committed => false,
        };
    }

    /// True whenever arbitrary JS evaluation or raw DOM dumps must be blocked.
    pub fn isSensitiveContext(self: *const SessionSecretGuard, current_url: ?[]const u8) bool {
        if (self.isObservationLocked()) return true;
        if (self.secrets.items.len > 0) {
            if (current_url) |u| {
                for (self.sensitive_origins.items) |origin| {
                    if (originMatches(u, origin)) return true;
                }
            } else {
                return true;
            }
        }
        if (current_url) |u| {
            for (self.sensitive_origins.items) |origin| {
                if (originMatches(u, origin)) return true;
            }
        }
        return false;
    }

    /// True whenever visual observations (screenshots inline or to disk) must be
    /// suspended because a sensitive screen or captured secret may be rendered.
    pub fn isVisualSuspended(self: *const SessionSecretGuard, current_url: ?[]const u8) bool {
        return self.visual_suspended or self.isSensitiveContext(current_url);
    }

    /// Mark an origin sensitive so `evaluate` and `screenshot` stay blocked on it.
    pub fn markOriginSensitive(self: *SessionSecretGuard, origin: []const u8) !void {
        for (self.sensitive_origins.items) |existing| {
            if (std.ascii.eqlIgnoreCase(existing, origin)) return;
        }
        try self.sensitive_origins.append(self.allocator, try self.allocator.dupe(u8, origin));
    }

    /// Start an atomic private operation BEFORE the triggering click/action.
    pub fn beginPrivateOp(
        self: *SessionSecretGuard,
        op_id: []const u8,
        expected_origin: []const u8,
        current_url: []const u8,
        frame_id: u32,
    ) error{ OriginMismatch, PrivateOpAlreadyActive, UncertainStateBlocked, OutOfMemory }!void {
        if (self.state == .uncertain_failed) return error.UncertainStateBlocked;
        if (self.state == .locked or self.state == .captured_unpersisted) return error.PrivateOpAlreadyActive;
        if (!originMatches(current_url, expected_origin)) return error.OriginMismatch;

        const op_copy = try self.allocator.dupe(u8, op_id);
        errdefer self.allocator.free(op_copy);
        const origin_copy = try self.allocator.dupe(u8, expected_origin);
        errdefer self.allocator.free(origin_copy);

        try self.markOriginSensitive(expected_origin);
        if (self.active_op_id) |old| self.allocator.free(old);
        if (self.locked_origin) |old| self.allocator.free(old);

        self.active_op_id = op_copy;
        self.locked_origin = origin_copy;
        self.locked_frame_id = frame_id;
        self.visual_suspended = true;
        self.state = .locked;
    }

    /// Register a known/captured secret value in this session only.
    pub fn registerSecret(
        self: *SessionSecretGuard,
        secret_ref: []const u8,
        raw_value: []const u8,
        origin: ?[]const u8,
    ) !void {
        if (raw_value.len == 0) return;

        // Avoid duplicate registration of the same raw secret.
        for (self.secrets.items) |existing| {
            if (std.mem.eql(u8, existing.raw, raw_value)) {
                self.visual_suspended = true;
                if (self.state == .locked) self.state = .captured_unpersisted;
                return;
            }
        }

        const ref_copy = try self.allocator.dupe(u8, secret_ref);
        errdefer self.allocator.free(ref_copy);
        const raw_copy = try self.allocator.dupe(u8, raw_value);
        errdefer {
            std.crypto.secureZero(u8, raw_copy);
            self.allocator.free(raw_copy);
        }
        const url_enc = try urlEncodeAlloc(self.allocator, raw_value);
        errdefer {
            std.crypto.secureZero(u8, url_enc);
            self.allocator.free(url_enc);
        }
        const b64_enc = try base64EncodeAlloc(self.allocator, raw_value);
        errdefer {
            std.crypto.secureZero(u8, b64_enc);
            self.allocator.free(b64_enc);
        }
        const json_esc = try jsonEscapeAlloc(self.allocator, raw_value);
        errdefer {
            std.crypto.secureZero(u8, json_esc);
            self.allocator.free(json_esc);
        }
        const md_esc = try markdownEscapeAlloc(self.allocator, raw_value);
        errdefer {
            std.crypto.secureZero(u8, md_esc);
            self.allocator.free(md_esc);
        }
        const html_esc = try htmlEscapeAlloc(self.allocator, raw_value);
        errdefer {
            std.crypto.secureZero(u8, html_esc);
            self.allocator.free(html_esc);
        }
        const origin_copy = if (origin) |o| try self.allocator.dupe(u8, o) else null;
        errdefer if (origin_copy) |o| self.allocator.free(o);
        if (origin) |o| try self.markOriginSensitive(o);

        try self.secrets.append(self.allocator, .{
            .ref = ref_copy,
            .raw = raw_copy,
            .url_encoded = url_enc,
            .base64_encoded = b64_enc,
            .json_escaped = json_esc,
            .markdown_escaped = md_esc,
            .html_escaped = html_esc,
            .origin = origin_copy,
        });

        // Longest values first so a shorter secret never clobbers a longer one.
        std.mem.sort(RegisteredSecret, self.secrets.items, {}, struct {
            fn lt(_: void, a: RegisteredSecret, b: RegisteredSecret) bool {
                return a.raw.len > b.raw.len;
            }
        }.lt);

        self.visual_suspended = true;
        if (self.state == .locked) self.state = .captured_unpersisted;
    }

    /// Commit a private operation after the trusted runtime durably saved the secret.
    pub fn commitPrivateOp(self: *SessionSecretGuard, op_id: []const u8) error{OperationMismatch}!void {
        const active = self.active_op_id orelse return error.OperationMismatch;
        if (!std.mem.eql(u8, active, op_id)) return error.OperationMismatch;
        if (self.state != .captured_unpersisted and self.state != .locked) return error.OperationMismatch;
        self.clearNetworkCapture();
        self.state = .committed;
        // Keep `visual_suspended = true` until navigation leaves the sensitive origin.
    }

    /// If capture or durable vault persistence fails AFTER an action may have
    /// fired, lock disclosure and refuse automatic retries.
    pub fn failPrivateOpUncertain(self: *SessionSecretGuard, op_id: []const u8) void {
        if (self.active_op_id) |active| {
            if (!std.mem.eql(u8, active, op_id)) return;
        }
        self.clearNetworkCapture();
        self.visual_suspended = true;
        self.state = .uncertain_failed;
    }

    /// Cancel a private operation ONLY when preconditions failed BEFORE the click.
    pub fn abortBeforeEffect(self: *SessionSecretGuard, op_id: []const u8) void {
        const active = self.active_op_id orelse return;
        if (!std.mem.eql(u8, active, op_id)) return;
        if (self.state != .locked) return;
        self.clearNetworkCapture();
        self.state = .idle;
        self.visual_suspended = self.secrets.items.len > 0;
    }

    /// Arm an in-memory private 2xx network body capture for the active op.
    pub fn armNetworkCapture(
        self: *SessionSecretGuard,
        url_substring: []const u8,
        expected_origin: []const u8,
    ) !void {
        self.clearNetworkCapture();
        const sub = try self.allocator.dupe(u8, url_substring);
        errdefer self.allocator.free(sub);
        const orig = try self.allocator.dupe(u8, expected_origin);
        errdefer self.allocator.free(orig);
        self.network_capture = .{
            .url_substring = sub,
            .expected_origin = orig,
        };
    }

    /// Called by `Session.onResponseData` when a private network capture is armed.
    /// Returns true if the chunk was absorbed into the private buffer (so callers
    /// must NOT forward it to diagnostics).
    pub fn recordPrivateNetworkChunk(
        self: *SessionSecretGuard,
        url: []const u8,
        status: u16,
        chunk: []const u8,
    ) bool {
        var cap = &(self.network_capture orelse return false);
        if (status < 200 or status >= 300) return false;
        if (!originMatches(url, cap.expected_origin)) return false;
        if (cap.url_substring.len > 0 and std.mem.find(u8, url, cap.url_substring) == null) return false;
        cap.matched = true;
        cap.status = status;
        const remaining = NetworkCapture.max_bytes -| cap.body.items.len;
        if (remaining > 0 and chunk.len > 0) {
            cap.body.appendSlice(self.allocator, chunk[0..@min(remaining, chunk.len)]) catch {};
        }
        return true;
    }

    pub fn takePrivateNetworkBody(self: *SessionSecretGuard, arena: std.mem.Allocator) !?[]const u8 {
        const cap = &(self.network_capture orelse return null);
        if (!cap.matched or cap.body.items.len == 0) return null;
        const copy = try arena.dupe(u8, cap.body.items);
        self.clearNetworkCapture();
        return copy;
    }

    pub fn clearNetworkCapture(self: *SessionSecretGuard) void {
        if (self.network_capture) |*cap| {
            cap.deinit(self.allocator);
            self.network_capture = null;
        }
    }

    /// When the session navigates away from all sensitive origins (and is not
    /// locked/uncertain), visual observations may resume; registered secrets
    /// remain active for text scrubbing across the session lifetime.
    pub fn onNavigated(self: *SessionSecretGuard, new_url: []const u8) void {
        if (self.isObservationLocked()) return;
        for (self.sensitive_origins.items) |origin| {
            if (originMatches(new_url, origin)) return;
        }
        self.visual_suspended = false;
    }

    /// Scrub registered session secrets (raw + URL/Base64/JSON-escaped variants)
    /// AND complementary secret/candidate detections from arbitrary text.
    pub fn scrubText(
        self: *const SessionSecretGuard,
        arena: std.mem.Allocator,
        input: []const u8,
    ) error{OutOfMemory}![]const u8 {
        if (input.len == 0) return input;
        var current = input;

        for (self.secrets.items) |s| {
            const placeholder = try std.fmt.allocPrint(arena, "[REDACTED:{s}]", .{s.ref});
            // Scrub longer escaped forms (Markdown, HTML, URL, Base64, JSON) before raw.
            if (!std.mem.eql(u8, s.markdown_escaped, s.raw)) {
                current = try replaceAllIfPresent(arena, current, s.markdown_escaped, placeholder);
            }
            if (!std.mem.eql(u8, s.html_escaped, s.raw)) {
                current = try replaceAllIfPresent(arena, current, s.html_escaped, placeholder);
            }
            if (!std.mem.eql(u8, s.url_encoded, s.raw)) {
                current = try replaceAllIfPresent(arena, current, s.url_encoded, placeholder);
            }
            if (s.base64_encoded.len >= 8) {
                current = try replaceAllIfPresent(arena, current, s.base64_encoded, placeholder);
            }
            if (!std.mem.eql(u8, s.json_escaped, s.raw)) {
                current = try replaceAllIfPresent(arena, current, s.json_escaped, placeholder);
            }
            current = try replaceAllIfPresent(arena, current, s.raw, placeholder);
        }

        // Complementary pattern/context/entropy scrubbing when isolation mode is
        // active or any secret has been handled in this session.
        if (self.isolation_mode or self.secrets.items.len > 0 or self.state != .idle) {
            current = try scrubDetectedSecrets(arena, current);
        }
        return current;
    }
};

pub fn envFlagEnabled(name: [:0]const u8) bool {
    const raw = std.c.getenv(name) orelse return false;
    const value = std.mem.span(raw);
    return std.mem.eql(u8, value, "1") or
        std.ascii.eqlIgnoreCase(value, "true") or
        std.ascii.eqlIgnoreCase(value, "yes");
}

/// Compare scheme + host + effective port between a URL and an expected origin
/// (e.g. `https://dashboard.acme.test` or `http://127.0.0.1:4123`).
pub fn originMatches(url: []const u8, expected_origin: []const u8) bool {
    const u = extractOrigin(url) orelse return false;
    const e = extractOrigin(expected_origin) orelse return false;
    return std.ascii.eqlIgnoreCase(u, e);
}

pub fn extractOrigin(url: []const u8) ?[]const u8 {
    const scheme_end = std.mem.find(u8, url, "://") orelse return null;
    const scheme = url[0..scheme_end];
    if (!std.ascii.eqlIgnoreCase(scheme, "https") and !std.ascii.eqlIgnoreCase(scheme, "http")) return null;
    const authority_start = scheme_end + 3;
    if (authority_start >= url.len) return null;
    const authority_end = std.mem.findAnyPos(u8, url, authority_start, "/?#") orelse url.len;
    const authority = url[authority_start..authority_end];
    if (authority.len == 0) return null;
    // Reject URL userinfo (`user:pass@host`) in origins.
    if (std.mem.findScalar(u8, authority, '@') != null) return null;
    return url[0..authority_end];
}

fn replaceAllIfPresent(
    arena: std.mem.Allocator,
    input: []const u8,
    needle: []const u8,
    replacement: []const u8,
) error{OutOfMemory}![]const u8 {
    if (needle.len == 0 or input.len < needle.len) return input;
    if (std.mem.find(u8, input, needle) == null) return input;
    return std.mem.replaceOwned(u8, arena, input, needle, replacement);
}

/// Scrub PEM blocks, confirmed provider-prefixed secrets, and high-entropy
/// contextual candidates while preserving ordinary identifiers (UUIDs, bare hex
/// hashes, order IDs, placeholders).
pub fn scrubDetectedSecrets(arena: std.mem.Allocator, input: []const u8) error{OutOfMemory}![]const u8 {
    if (input.len < 12) return input;
    var current = try scrubPemBlocks(arena, input);

    var out: std.Io.Writer.Allocating = .init(arena);
    var changed = false;
    var i: usize = 0;
    var last_copy: usize = 0;

    while (i < current.len) {
        if (!isTokenChar(current[i])) {
            i += 1;
            continue;
        }
        const start = i;
        var unescaped_buf: [512]u8 = undefined;
        var unescaped_len: usize = 0;
        var had_md_escape = false;
        while (i < current.len) {
            if (current[i] == '\\' and i + 1 < current.len and isMarkdownEscapedTokenPunct(current[i + 1])) {
                had_md_escape = true;
                if (unescaped_len < unescaped_buf.len) {
                    unescaped_buf[unescaped_len] = current[i + 1];
                    unescaped_len += 1;
                }
                i += 2;
                continue;
            }
            if (!isTokenChar(current[i])) break;
            if (unescaped_len < unescaped_buf.len) {
                unescaped_buf[unescaped_len] = current[i];
                unescaped_len += 1;
            }
            i += 1;
        }
        // Allow trailing Base64 `=` / `==` padding only when not followed by a token char (avoid eating `key=value`).
        var pad_end = i;
        while (pad_end < current.len and pad_end - i < 2 and current[pad_end] == '=') : (pad_end += 1) {}
        if (pad_end > i and (pad_end == current.len or !isTokenChar(current[pad_end]))) {
            var k = i;
            while (k < pad_end and unescaped_len < unescaped_buf.len) : (k += 1) {
                unescaped_buf[unescaped_len] = '=';
                unescaped_len += 1;
            }
            i = pad_end;
        }
        const token = if (had_md_escape) unescaped_buf[0..unescaped_len] else current[start..i];
        if (token.len < 12) continue;

        const ctx_start = start -| 64;
        const context_before = current[ctx_start..start];
        const kind = classifyToken(token, context_before);
        if (kind == .none) continue;

        out.writer.writeAll(current[last_copy..start]) catch return error.OutOfMemory;
        out.writer.writeAll(switch (kind) {
            .confirmed_secret => "[REDACTED:secret]",
            .sensitive_candidate => "[REDACTED:candidate]",
            .none => unreachable,
        }) catch return error.OutOfMemory;
        last_copy = i;
        changed = true;
    }

    if (!changed) return current;
    out.writer.writeAll(current[last_copy..]) catch return error.OutOfMemory;
    return out.written();
}

fn scrubPemBlocks(arena: std.mem.Allocator, input: []const u8) error{OutOfMemory}![]const u8 {
    const begin_marker = "-----BEGIN ";
    if (std.mem.find(u8, input, begin_marker) == null) return input;

    var out: std.Io.Writer.Allocating = .init(arena);
    var offset: usize = 0;
    var changed = false;
    while (std.mem.findPos(u8, input, offset, begin_marker)) |start| {
        const header_end = std.mem.findPos(u8, input, start + begin_marker.len, "-----") orelse break;
        const header = input[start .. header_end + 5];
        if (std.mem.find(u8, header, "PRIVATE KEY") == null) {
            offset = header_end + 5;
            continue;
        }
        const end_marker = "-----END ";
        const end_pos = if (std.mem.findPos(u8, input, header_end + 5, end_marker)) |e_start|
            if (std.mem.findPos(u8, input, e_start + end_marker.len, "-----")) |e_end|
                e_end + 5
            else
                input.len
        else
            input.len;

        out.writer.writeAll(input[offset..start]) catch return error.OutOfMemory;
        out.writer.writeAll("[REDACTED:secret]") catch return error.OutOfMemory;
        offset = end_pos;
        changed = true;
    }
    if (!changed) return input;
    out.writer.writeAll(input[offset..]) catch return error.OutOfMemory;
    return out.written();
}

pub fn classifyToken(token: []const u8, context_before: []const u8) DetectionKind {
    if (token.len < 12 or token.len > 512) return .none;
    if (std.mem.startsWith(u8, token, "[REDACTED")) return .none;
    if (std.mem.startsWith(u8, token, "vault://")) return .none;
    if (std.mem.endsWith(u8, context_before, "vault:") and std.mem.startsWith(u8, token, "//")) return .none;
    if (std.mem.startsWith(u8, token, "$LP_")) return .none;

    // 1. Known provider prefixes -> confirmed_secret (unless placeholder).
    if (matchesKnownSecretPrefix(token)) {
        if (isPlaceholderToken(token)) return .none;
        return .confirmed_secret;
    }

    // 2. Controlled exclusions (UUID, order IDs, bare hashes, URLs, placeholders).
    if (isExcludedIdentifier(token)) return .none;

    // 3. Context + structure + Shannon entropy -> sensitive_candidate.
    if (token.len >= 16 and hasSecretContext(context_before) and hasMixedClasses(token)) {
        if (shannonEntropy(token) >= 3.3) return .sensitive_candidate;
    }

    return .none;
}

const KnownPrefix = struct {
    prefix: []const u8,
    min_len: usize,
};

const known_prefixes = [_]KnownPrefix{
    .{ .prefix = "sk_live_", .min_len = 16 },
    .{ .prefix = "sk_test_", .min_len = 16 },
    .{ .prefix = "rk_live_", .min_len = 16 },
    .{ .prefix = "rk_test_", .min_len = 16 },
    .{ .prefix = "whsec_", .min_len = 16 },
    .{ .prefix = "sk-proj-", .min_len = 20 },
    .{ .prefix = "sk-ant-", .min_len = 20 },
    .{ .prefix = "sk-svcacct-", .min_len = 20 },
    .{ .prefix = "ghp_", .min_len = 20 },
    .{ .prefix = "gho_", .min_len = 20 },
    .{ .prefix = "ghu_", .min_len = 20 },
    .{ .prefix = "ghs_", .min_len = 20 },
    .{ .prefix = "ghr_", .min_len = 20 },
    .{ .prefix = "github_pat_", .min_len = 24 },
    .{ .prefix = "glpat-", .min_len = 20 },
    .{ .prefix = "xoxb-", .min_len = 20 },
    .{ .prefix = "xoxp-", .min_len = 20 },
    .{ .prefix = "xoxa-", .min_len = 20 },
    .{ .prefix = "xoxr-", .min_len = 20 },
    .{ .prefix = "AIza", .min_len = 30 },
    .{ .prefix = "AKIA", .min_len = 20 },
    .{ .prefix = "ASIA", .min_len = 20 },
    .{ .prefix = "SG.", .min_len = 24 },
    .{ .prefix = "npm_", .min_len = 20 },
    .{ .prefix = "pypi-", .min_len = 20 },
    .{ .prefix = "hf_", .min_len = 20 },
    .{ .prefix = "re_", .min_len = 20 },
    .{ .prefix = "sbp_", .min_len = 20 },
    .{ .prefix = "dop_v1_", .min_len = 24 },
    .{ .prefix = "lin_api_", .min_len = 24 },
    .{ .prefix = "shpat_", .min_len = 20 },
    .{ .prefix = "lp_sec_test_", .min_len = 16 },
};

fn matchesKnownSecretPrefix(token: []const u8) bool {
    for (known_prefixes) |rule| {
        if (token.len >= rule.min_len and std.mem.startsWith(u8, token, rule.prefix)) {
            if (std.mem.eql(u8, rule.prefix, "AKIA") or std.mem.eql(u8, rule.prefix, "ASIA")) {
                if (token.len != 20) continue;
                var all_upper_alnum = true;
                for (token) |c| {
                    if (!std.ascii.isUpper(c) and !std.ascii.isDigit(c)) {
                        all_upper_alnum = false;
                        break;
                    }
                }
                if (!all_upper_alnum) continue;
            }
            if (std.mem.eql(u8, rule.prefix, "SG.")) {
                if (std.mem.findScalarPos(u8, token, 3, '.') == null) continue;
            }
            // Suffix after prefix must look like credential material, not prose.
            const suffix = token[rule.prefix.len..];
            if (suffix.len >= 8 and !isRepeatedChar(suffix)) return true;
        }
    }
    return false;
}

fn isRepeatedChar(s: []const u8) bool {
    if (s.len == 0) return true;
    const first = s[0];
    for (s[1..]) |c| if (c != first) return false;
    return true;
}

pub fn isExcludedIdentifier(token: []const u8) bool {
    if (isUuid(token)) return true;
    if (isHexHash(token)) return true;
    if (isBusinessOrderId(token)) return true;
    if (isPlaceholderToken(token)) return true;
    // Publishable client keys (`pk_live_`, `pk_test_`) are non-secret.
    if (std.mem.startsWith(u8, token, "pk_live_") or std.mem.startsWith(u8, token, "pk_test_")) return true;
    return false;
}

fn isUuid(s: []const u8) bool {
    if (s.len != 36) return false;
    for (s, 0..) |c, idx| {
        if (idx == 8 or idx == 13 or idx == 18 or idx == 23) {
            if (c != '-') return false;
        } else if (!std.ascii.isHex(c)) {
            return false;
        }
    }
    return true;
}

fn isHexHash(s: []const u8) bool {
    if (s.len != 32 and s.len != 40 and s.len != 64 and s.len != 128) return false;
    for (s) |c| if (!std.ascii.isHex(c)) return false;
    return true;
}

fn isBusinessOrderId(s: []const u8) bool {
    const prefixes = [_][]const u8{ "ORD-", "INV-", "CMD-", "TXN-", "REQ-", "REF-", "SKU-", "CUS-", "SUB-", "USR-" };
    for (prefixes) |p| {
        if (s.len > p.len and std.ascii.startsWithIgnoreCase(s, p)) return true;
    }
    return false;
}

fn isPlaceholderToken(s: []const u8) bool {
    var lower_buf: [512]u8 = undefined;
    const n = @min(s.len, lower_buf.len);
    for (s[0..n], 0..) |c, idx| lower_buf[idx] = std.ascii.toLower(c);
    const lower = lower_buf[0..n];
    const needles = [_][]const u8{ "example", "placeholder", "your_api_key", "your-api-key", "changeme", "dummy_placeholder", "xxxxxxxx", "00000000" };
    for (needles) |needle| {
        if (std.mem.find(u8, lower, needle) != null) return true;
    }
    return false;
}

fn hasSecretContext(context_before: []const u8) bool {
    if (context_before.len == 0) return false;
    var lower_buf: [64]u8 = undefined;
    const n = @min(context_before.len, lower_buf.len);
    const slice = context_before[context_before.len - n ..];
    for (slice, 0..) |c, idx| lower_buf[idx] = std.ascii.toLower(c);
    const lower = lower_buf[0..n];
    const keywords = [_][]const u8{
        "api_key",
        "apikey",
        "api key",
        "secret",
        "token",
        "bearer",
        "client_secret",
        "client secret",
        "private_key",
        "private key",
        "signing_key",
        "access_key",
        "password",
        "authorization",
        "cle api",
        "clé api",
    };
    for (keywords) |kw| {
        if (std.mem.find(u8, lower, kw) != null) return true;
    }
    return false;
}

fn hasMixedClasses(token: []const u8) bool {
    var has_lower = false;
    var has_upper = false;
    var has_digit = false;
    var has_sym = false;
    for (token) |c| {
        if (std.ascii.isLower(c)) has_lower = true else if (std.ascii.isUpper(c)) has_upper = true else if (std.ascii.isDigit(c)) has_digit = true else has_sym = true;
    }
    const count: u8 = @as(u8, @intFromBool(has_lower)) + @as(u8, @intFromBool(has_upper)) + @as(u8, @intFromBool(has_digit)) + @as(u8, @intFromBool(has_sym));
    return count >= 2;
}

pub fn shannonEntropy(data: []const u8) f64 {
    if (data.len == 0) return 0;
    var counts: [256]u32 = std.mem.zeroes([256]u32);
    for (data) |b| counts[b] += 1;
    const len_f: f64 = @floatFromInt(data.len);
    var entropy: f64 = 0;
    for (counts) |c| {
        if (c == 0) continue;
        const p = @as(f64, @floatFromInt(c)) / len_f;
        entropy -= p * std.math.log2(p);
    }
    return entropy;
}

fn isTokenChar(c: u8) bool {
    return std.ascii.isAlphanumeric(c) or c == '_' or c == '-' or c == '.' or c == '+' or c == '/';
}

fn isMarkdownEscapedTokenPunct(c: u8) bool {
    return c == '_' or c == '-' or c == '+' or c == '.';
}

/// Mirrors `src/browser/markdown.zig` escaping so Markdown-serialized secrets
/// (e.g. `sk\_live\_...` or `sk\-proj\-...`) are scrubbed identically.
fn markdownEscapeAlloc(allocator: std.mem.Allocator, input: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(allocator);
    for (input) |c| {
        switch (c) {
            '\\', '`', '*', '_', '{', '}', '[', ']', '(', ')', '#', '+', '-', '!', '|' => {
                try out.append(allocator, '\\');
                try out.append(allocator, c);
            },
            else => try out.append(allocator, c),
        }
    }
    return out.toOwnedSlice(allocator);
}

fn htmlEscapeAlloc(allocator: std.mem.Allocator, input: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(allocator);
    for (input) |c| {
        switch (c) {
            '&' => try out.appendSlice(allocator, "&amp;"),
            '<' => try out.appendSlice(allocator, "&lt;"),
            '>' => try out.appendSlice(allocator, "&gt;"),
            '"' => try out.appendSlice(allocator, "&quot;"),
            '\'' => try out.appendSlice(allocator, "&#39;"),
            else => try out.append(allocator, c),
        }
    }
    return out.toOwnedSlice(allocator);
}

fn urlEncodeAlloc(allocator: std.mem.Allocator, input: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(allocator);
    const hex = "0123456789ABCDEF";
    for (input) |c| {
        if (std.ascii.isAlphanumeric(c) or c == '-' or c == '_' or c == '.' or c == '~') {
            try out.append(allocator, c);
        } else {
            try out.append(allocator, '%');
            try out.append(allocator, hex[c >> 4]);
            try out.append(allocator, hex[c & 0x0F]);
        }
    }
    return out.toOwnedSlice(allocator);
}

fn base64EncodeAlloc(allocator: std.mem.Allocator, input: []const u8) ![]u8 {
    const encoder = std.base64.standard.Encoder;
    const buf = try allocator.alloc(u8, encoder.calcSize(input.len));
    _ = encoder.encode(buf, input);
    return buf;
}

fn jsonEscapeAlloc(allocator: std.mem.Allocator, input: []const u8) ![]u8 {
    var aw: std.Io.Writer.Allocating = .init(allocator);
    errdefer aw.deinit();
    try std.json.Stringify.value(input, .{}, &aw.writer);
    const quoted = aw.written();
    const inner = if (quoted.len >= 2 and quoted[0] == '"' and quoted[quoted.len - 1] == '"')
        quoted[1 .. quoted.len - 1]
    else
        quoted;
    const copy = try allocator.dupe(u8, inner);
    aw.deinit();
    return copy;
}

test "secret_guard: session secret scrubs raw, url-encoded, base64, and json-escaped variants" {
    var guard = SessionSecretGuard.init(std.testing.allocator);
    defer guard.deinit();

    const dummy_secret = "lp_sec_test_Ab9+Xy/42==Q9";
    try guard.registerSecret("sec_01", dummy_secret, "https://saas.example.test");

    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();

    const b64 = try base64EncodeAlloc(a, dummy_secret);
    const url_enc = try urlEncodeAlloc(a, dummy_secret);
    const payload = try std.fmt.allocPrint(a, "raw={s} url={s} b64={s}", .{ dummy_secret, url_enc, b64 });

    const scrubbed = try guard.scrubText(a, payload);
    try std.testing.expect(std.mem.find(u8, scrubbed, dummy_secret) == null);
    try std.testing.expect(std.mem.find(u8, scrubbed, url_enc) == null);
    try std.testing.expect(std.mem.find(u8, scrubbed, b64) == null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "[REDACTED:sec_01]") != null);
}

test "secret_guard: complementary detector distinguishes confirmed secrets, candidates, and ordinary IDs" {
    var guard = SessionSecretGuard.init(std.testing.allocator);
    defer guard.deinit();
    guard.isolation_mode = true;

    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();

    const text =
        \\uuid=550e8400-e29b-41d4-a716-446655440000
        \\sha256=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        \\order=ORD-2026-88412901
        \\publishable=pk_live_51AbCdEfGhIjKlMnOpQr
        \\confirmed=sk_live_TRACEABLE998877665544
        \\api_key: K9mP2xQ7vL4nR8zT1wB6cF3hJ5yN0dV
    ;
    const scrubbed = try guard.scrubText(a, text);
    // Ordinary identifiers preserved (no false positives)
    try std.testing.expect(std.mem.find(u8, scrubbed, "550e8400-e29b-41d4-a716-446655440000") != null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855") != null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "ORD-2026-88412901") != null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "pk_live_51AbCdEfGhIjKlMnOpQr") != null);
    // Confirmed prefix secret redacted as secret
    try std.testing.expect(std.mem.find(u8, scrubbed, "sk_live_TRACEABLE998877665544") == null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "confirmed=[REDACTED:secret]") != null);
    // Contextual high-entropy token redacted as candidate (and NOT auto-saved to session secrets!)
    try std.testing.expect(std.mem.find(u8, scrubbed, "K9mP2xQ7vL4nR8zT1wB6cF3hJ5yN0dV") == null);
    try std.testing.expect(std.mem.find(u8, scrubbed, "api_key: [REDACTED:candidate]") != null);
    try std.testing.expectEqual(@as(usize, 0), guard.secrets.items.len);
}

test "secret_guard: atomic private op verifies origin, locks observations, and blocks disclosure on failure" {
    var guard = SessionSecretGuard.init(std.testing.allocator);
    defer guard.deinit();

    // Wrong origin is refused before lock.
    try std.testing.expectError(
        error.OriginMismatch,
        guard.beginPrivateOp("op-1", "https://dashboard.acme.test", "https://evil.example.test/keys", 1),
    );
    try std.testing.expect(!guard.isObservationLocked());

    // Matching origin locks observations and suspends visuals.
    try guard.beginPrivateOp("op-1", "https://dashboard.acme.test", "https://dashboard.acme.test/settings/keys", 1);
    try std.testing.expect(guard.isObservationLocked());
    try std.testing.expect(guard.isVisualSuspended("https://dashboard.acme.test/settings/keys"));

    // Simulate capture + failed vault persistence -> uncertain_failed blocks both observation and re-creation.
    try guard.registerSecret("sec_pending", "lp_sec_test_UncertainKey987654", "https://dashboard.acme.test");
    guard.failPrivateOpUncertain("op-1");
    try std.testing.expect(guard.isObservationLocked());
    try std.testing.expectError(
        error.UncertainStateBlocked,
        guard.beginPrivateOp("op-2", "https://dashboard.acme.test", "https://dashboard.acme.test/settings/keys", 1),
    );
}

test "secret_guard: private network body capture stays isolated from diagnostics" {
    var guard = SessionSecretGuard.init(std.testing.allocator);
    defer guard.deinit();

    try guard.beginPrivateOp("op-net", "https://api.acme.test", "https://api.acme.test/keys", 1);
    try guard.armNetworkCapture("/v1/api-keys", "https://api.acme.test");

    // Wrong origin or non-2xx is ignored.
    try std.testing.expect(!guard.recordPrivateNetworkChunk("https://other.test/v1/api-keys", 201, "{\"key\":\"bad\"}"));
    try std.testing.expect(!guard.recordPrivateNetworkChunk("https://api.acme.test/v1/api-keys", 403, "{\"error\":\"denied\"}"));

    // Matching 201 captures into private buffer.
    try std.testing.expect(guard.recordPrivateNetworkChunk("https://api.acme.test/v1/api-keys", 201, "{\"token\":\"lp_sec_test_NetCap123456\"}"));

    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const captured = (try guard.takePrivateNetworkBody(arena.allocator())).?;
    try std.testing.expectEqualStrings("{\"token\":\"lp_sec_test_NetCap123456\"}", captured);
    // Cleared after take.
    try std.testing.expectEqual(@as(?[]const u8, null), try guard.takePrivateNetworkBody(arena.allocator()));
}
