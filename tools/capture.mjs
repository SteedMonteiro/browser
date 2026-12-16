// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import { spawn } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { mkdir, mkdtemp, link, open, rm, writeFile } from 'node:fs/promises';
import { dirname, extname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const sleep = (ms, signal) => new Promise(resolve => {
  if (signal?.aborted || ms <= 0) return resolve();
  const done = () => { clearTimeout(timer); signal?.removeEventListener('abort', done); resolve(); };
  const timer = setTimeout(done, ms);
  signal?.addEventListener('abort', done, { once: true });
});

async function bounded(task, milliseconds, operation, signal, extendDeadline) {
  let timer, abort;
  try {
    return await Promise.race([task, new Promise((_, reject) => {
      let extended = false;
      const expire = () => {
        const remaining = extendDeadline?.() - performance.now();
        if (remaining > 0) {
          extended = true;
          timer = setTimeout(expire, Math.min(milliseconds, remaining));
        } else reject(new Error(extended ? `${operation} timed out at its navigation deadline` : `${operation} timed out after ${milliseconds}ms`));
      };
      timer = setTimeout(expire, milliseconds);
      abort = () => reject(signal.reason ?? new Error(`${operation} aborted`));
      if (signal?.aborted) abort();
      else signal?.addEventListener('abort', abort, { once: true });
    })]);
  } finally { clearTimeout(timer); signal?.removeEventListener('abort', abort); }
}

async function capture(cdp, fullPage = false, timeout = 3000, signal, extendDeadline) {
  signal?.throwIfAborted();
  const { data } = await bounded(cdp.send('Page.captureScreenshot', {
    format: 'png', captureBeyondViewport: fullPage,
  }), timeout, 'Native frame capture', signal, extendDeadline);
  const png = Buffer.from(data, 'base64');
  if (png.length < 24 || !png.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex'))) {
    throw new Error('The browser returned an invalid PNG');
  }
  return png;
}

/** Works with a Puppeteer/Playwright CDP session. Existing files are preserved. */
export async function screenshot(cdp, { path, fullPage = true }) {
  const png = await capture(cdp, fullPage);
  await mkdir(dirname(resolve(path)), { recursive: true });
  await writeFile(path, png, { flag: 'wx' });
}

function encoding(extension) {
  // Per-frame palettes stream without buffering the whole GIF or dithering UI colors.
  return extension === '.gif'
    ? ['-filter_complex', '[0:v]split[frames][palette];[palette]palettegen=stats_mode=single[colors];[frames][colors]paletteuse=new=1:dither=none', '-c:v', 'gif', '-loop', '0']
    : ['-vf', 'pad=ceil(iw/2)*2:ceil(ih/2)*2', ...(extension === '.mp4'
      ? ['-c:v', 'libx264', '-preset', 'veryfast', '-crf', '23', '-movflags', '+faststart']
      : ['-c:v', 'libvpx-vp9', '-deadline', 'realtime', '-cpu-used', '8', '-crf', '32', '-b:v', '0']), '-pix_fmt', 'yuv420p'];
}

/** Encode bounded native tool checkpoints without replaying or waiting in real time. */
export async function encodeFrames({ directory, count, path, fps = 5, ffmpeg = 'ffmpeg', signal }) {
  const extension = extname(path ?? '').toLowerCase();
  if (!['.mp4', '.webm', '.gif'].includes(extension)) throw new Error('Recording path must end in .mp4, .webm or .gif');
  if (!Number.isInteger(count) || count < 1 || count > 128) throw new Error('Checkpoint count must be between 1 and 128');
  if (!Number.isFinite(fps) || fps < 1 || fps > 60) throw new Error('fps must be between 1 and 60');
  signal?.throwIfAborted();
  let first;
  for (let index = 1; index <= count; index++) {
    const file = await open(join(directory, `${String(index).padStart(6, '0')}.png`));
    const png = Buffer.alloc(24);
    try {
      const { bytesRead } = await file.read(png, 0, 24, 0);
      if (bytesRead < 24 || png.subarray(0, 8).toString('hex') !== '89504e470d0a1a0a') throw new Error('Invalid checkpoint PNG');
    } finally { await file.close(); }
    first ??= png;
    if (!png.subarray(16, 24).equals(first.subarray(16, 24))) throw new Error('The viewport size changed during recording');
    signal?.throwIfAborted();
  }
  await mkdir(dirname(resolve(path)), { recursive: true });
  const temporary = await mkdtemp(join(dirname(resolve(path)), '.lightpanda-video-'));
  const output = join(temporary, `video${extension}`);
  const encoder = spawn(ffmpeg, ['-hide_banner', '-loglevel', 'error', '-nostdin', '-xerror', '-y', '-framerate', String(fps), '-start_number', '1', '-i', '%06d.png', '-frames:v', String(count), '-an', ...encoding(extension), output], { cwd: resolve(directory), stdio: ['ignore', 'ignore', 'pipe'] });
  let diagnostics = '', spawnError;
  encoder.stderr.on('data', chunk => { diagnostics = (diagnostics + chunk).slice(-8192); });
  const closed = new Promise(resolve => { encoder.once('error', error => { spawnError = error; }); encoder.once('close', resolve); });
  const cancel = () => encoder.kill('SIGKILL');
  signal?.addEventListener('abort', cancel, { once: true });
  try {
    const code = await bounded(closed, 30000, 'Checkpoint encoding');
    signal?.throwIfAborted();
    if (code !== 0) throw new Error(spawnError ? `Cannot start FFmpeg: ${spawnError.message}` : `FFmpeg exited with ${code}: ${diagnostics.trim()}`);
    await link(output, resolve(path));
    return { frames: count, duration: count / fps, width: first.readUInt32BE(16), height: first.readUInt32BE(20), mode: 'tool-checkpoints' };
  } finally {
    signal?.removeEventListener('abort', cancel);
    if (encoder.exitCode === null && encoder.signalCode === null) {
      encoder.kill('SIGKILL');
      await bounded(closed, 1000, 'FFmpeg shutdown').catch(() => encoder.unref());
    }
    await rm(temporary, { recursive: true, force: true });
  }
}

/**
 * Sample the native viewport into MP4, WebM or GIF. Only one CDP capture and one
 * encoder write run at a time. Missed intervals hold the preceding image,
 * preserving wall-clock duration without building a queue of PNGs.
 * Completion or abort appends one final viewport sample before bounded
 * finalization, so the last encoded frame represents the completed run. This
 * adds at most one frame period to the clip. A stalled owned encoder is
 * terminated; the caller's browser page remains open.
 */
export async function recordVideo(cdp, { path, fps = 10, duration = 10, ffmpeg = 'ffmpeg', frameTimeout = 30000, signal } = {}) {
  if (!Number.isFinite(fps) || fps < 1 || fps > 60) throw new Error('fps must be between 1 and 60');
  if (!Number.isFinite(duration) || duration <= 0) throw new Error('duration must be positive (seconds)');
  if (!Number.isFinite(frameTimeout) || frameTimeout < 1 || frameTimeout > 120000) throw new Error('frameTimeout must be between 1 and 120000 milliseconds');
  const extension = extname(path ?? '').toLowerCase();
  if (!['.mp4', '.webm', '.gif'].includes(extension)) throw new Error('Recording path must end in .mp4, .webm or .gif');
  signal?.throwIfAborted();
  const started = performance.now();
  const initialDeadline = started + 30_000;
  if (typeof cdp.on !== 'function' || typeof cdp.off !== 'function') {
    throw new Error('Recording needs CDP notifications from the same page session');
  }
  let frameId, loaderId, frameUrl, revision = 0, ready = false, observing = false, initial = true;
  let pendingLoader, navigationDeadline;
  const seenLoaders = new Set();
  const initialStop = new AbortController();
  const abortInitial = () => initialStop.abort(signal.reason);
  const detached = () => initialStop.abort(new Error('Recording CDP session detached'));
  const armNavigation = () => {
    if (!initial) navigationDeadline ??= performance.now() + 30_000;
  };
  const starting = event => {
    if (!observing || !frameId || event.frameId !== frameId || !event.loaderId
      || seenLoaders.has(event.loaderId)) return;
    seenLoaders.add(event.loaderId);
    pendingLoader = event.loaderId;
    revision++; ready = false;
    armNavigation();
  };
  const navigated = ({ frame }) => {
    if (!frame || frame.parentId || !frame.id || !frame.loaderId || (frameId && frame.id !== frameId)) return;
    if (seenLoaders.has(frame.loaderId) && pendingLoader !== frame.loaderId) return;
    seenLoaders.add(frame.loaderId);
    frameId = frame.id; loaderId = frame.loaderId; frameUrl = frame.url;
    pendingLoader = undefined;
    revision++; ready = false;
    armNavigation();
  };
  const hasDocument = () => frameUrl && !/^about:blank(?:[?#]|$)/.test(frameUrl);
  const lifecycle = event => {
    // Enabling lifecycle notifications can replay old milestones, even for a
    // waiting about:blank frame. Only matching, observed main-document events count.
    if (observing && !pendingLoader && hasDocument() && event.name === 'DOMContentLoaded'
      && event.frameId === frameId && event.loaderId === loaderId) ready = true;
  };
  cdp.on('Page.frameStartedNavigating', starting);
  cdp.on('Page.frameNavigated', navigated);
  cdp.on('Page.lifecycleEvent', lifecycle);
  cdp.on('Inspector.detached', detached);
  signal?.addEventListener('abort', abortInitial, { once: true });
  const remaining = () => {
    const ms = initialDeadline - performance.now();
    if (ms <= 0) throw new Error('Initial document capture timed out after 30000ms');
    return ms;
  };
  const command = (method, params) => {
    initialStop.signal.throwIfAborted();
    return bounded(cdp.send(method, params), Math.min(3000, remaining()), `Recording ${method}`, initialStop.signal);
  };
  try {
    // Resolve identity/readiness before the first PNG so an already-loaded
    // document enters steady mode immediately on its first successful capture.
    // These commands do not await a future navigation or move the film clock.
    await command('Page.enable');
    await command('Page.setLifecycleEventsEnabled', { enabled: true });
    const before = revision;
    const { frameTree } = await command('Page.getFrameTree');
    if (revision === before && frameTree?.frame) {
      const frame = frameTree.frame;
      frameId = frame.id; loaderId = frame.loaderId; frameUrl = frame.url;
      if (loaderId) seenLoaders.add(loaderId);
    }
    observing = true;
    const current = revision;
    const state = await command('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true });
    if (revision === current && !pendingLoader && hasDocument()
      && ['interactive', 'complete'].includes(state.result?.value)) ready = true;
    const firstRevision = revision, firstReady = ready;
    const first = await capture(cdp, false, remaining(), initialStop.signal);
    if (firstReady && revision === firstRevision) initial = false;
    const width = first.readUInt32BE(16);
    const height = first.readUInt32BE(20);
    await mkdir(dirname(resolve(path)), { recursive: true });
    const temporary = await mkdtemp(join(dirname(resolve(path)), '.lightpanda-video-'));
    const output = join(temporary, `video${extension}`);
    const encoder = spawn(ffmpeg, [
      '-hide_banner', '-loglevel', 'error', '-nostdin', '-y',
      '-f', 'image2pipe', '-framerate', String(fps), '-vcodec', 'png', '-i', 'pipe:0',
      '-an', ...encoding(extension), output,
    ], { stdio: ['pipe', 'ignore', 'pipe'] });
    let diagnostics = '';
    encoder.stderr.on('data', chunk => { diagnostics = (diagnostics + chunk.toString()).slice(-8192); });
    // Observe errors immediately, even when FFmpeg fails between captures.
    encoder.stdin.on('error', () => {});
    let spawnError;
    const closed = new Promise(resolve => {
      encoder.once('error', error => { spawnError = error; });
      encoder.once('close', code => resolve(code));
    });
    const write = png => bounded(new Promise((resolve, reject) =>
      encoder.stdin.write(png, error => error ? reject(error) : resolve())
    ), 2000, 'FFmpeg input');
    const terminate = async () => {
      encoder.stdin.destroy();
      if (encoder.exitCode === null && encoder.signalCode === null) encoder.kill('SIGTERM');
      try { await bounded(closed, 1000, 'FFmpeg shutdown'); }
      catch {
        encoder.kill('SIGKILL');
        await bounded(closed, 1000, 'FFmpeg forced shutdown').catch(() => {
          // Do not retain Node handles if the OS has not reaped the killed child.
          encoder.stderr.destroy();
          encoder.unref();
        });
      }
    };
    const period = 1000 / fps;
    const total = Math.ceil(duration * fps);
    let frames = 0;
    let previous = first;
    const sample = async () => {
      const generation = revision;
      const mainReady = ready;
      // Extend the same pending capture when a main navigation starts; never issue a second screenshot.
      // The frame deadline remains bounded; navigation can extend it only to
      // the separately bounded main-document deadline.
      const documentDeadline = () => initialStop.signal.aborted ? undefined : navigationDeadline;
      if (navigationDeadline !== undefined && performance.now() >= navigationDeadline)
        throw new Error('Navigated main document capture timed out after 30000ms');
      const timeout = initial ? remaining() : Math.min(frameTimeout, Math.max(0, (documentDeadline() ?? Infinity) - performance.now()));
      const png = await capture(cdp, false, timeout, initial ? initialStop.signal : undefined, initial ? undefined : documentDeadline);
      if (navigationDeadline !== undefined && performance.now() >= navigationDeadline)
        throw new Error('Navigated main document capture timed out after 30000ms');
      // Only a capture begun after this document's DCL may restore steady-frame deadlines.
      if (mainReady && generation === revision && !pendingLoader) {
        initial = false;
        navigationDeadline = undefined;
      }
      if (png.readUInt32BE(16) !== width || png.readUInt32BE(20) !== height) {
        throw new Error('The viewport size changed during recording');
      }
      return png;
    };
    try {
      while (frames < total && (frames === 0 || !signal?.aborted)) {
        await write(previous);
        frames++;
        if (frames === total) break;
        await sleep(started + frames * period - performance.now(), signal);
        if (signal?.aborted) break;
        const current = await sample();
        const due = Math.min(total, Math.floor((performance.now() - started) / period));
        // Repeat the previous sample for intervals spent capturing/encoding.
        while (frames < due && !signal?.aborted) { await write(previous); frames++; }
        previous = current;
      }
      // Abort may arrive between low-FPS samples or during an in-flight capture.
      // Capture after sampling stops, while the caller still owns the open page;
      // serialize this final sample through the same bounded encoder write.
      await write(await sample());
      frames++;
      if (initial) throw new Error('Recording ended before the first main document capture');
      if (navigationDeadline !== undefined) throw new Error('Recording ended before the navigated main document capture');
      encoder.stdin.end();
      const code = await bounded(closed, 5000, 'FFmpeg finalization');
      if (code !== 0) throw new Error(spawnError?.message ?? `FFmpeg exited with ${code}: ${diagnostics.trim()}`);
      // Publish only a finalized file. link() fails if the destination exists.
      await link(output, resolve(path));
      return { frames, duration: frames / fps, width, height };
    } catch (error) {
      await terminate();
      if (spawnError) throw new Error(`Cannot start FFmpeg: ${spawnError.message}`, { cause: error });
      throw error;
    } finally {
      await rm(temporary, { recursive: true, force: true });
    }
  } finally {
    initialStop.abort();
    signal?.removeEventListener('abort', abortInitial);
    cdp.off('Page.frameStartedNavigating', starting);
    cdp.off('Page.frameNavigated', navigated);
    cdp.off('Page.lifecycleEvent', lifecycle);
    cdp.off('Inspector.detached', detached);
  }
}

/** Minimal CDP transport, using Node's built-in WebSocket (Node 22+). */
export async function connect(endpoint, timeout = 30000) {
  const socket = new WebSocket(endpoint);
  const pending = new Map();
  const listeners = new Map();
  let sequence = 0;
  const fail = error => {
    for (const { reject, timer } of pending.values()) { clearTimeout(timer); reject(error); }
    pending.clear();
    for (const subscription of listeners.values()) {
      if (subscription.method === 'Inspector.detached') for (const listener of subscription.callbacks) listener({});
    }
    listeners.clear();
  };
  socket.addEventListener('close', () => fail(new Error('CDP connection closed')));
  socket.addEventListener('error', () => fail(new Error('CDP connection failed')));
  socket.addEventListener('message', event => {
    let message;
    try { message = JSON.parse(event.data); } catch { return; }
    if (message.method) {
      const subscription = listeners.get(JSON.stringify([message.sessionId, message.method]));
      if (subscription) for (const listener of [...subscription.callbacks]) listener(message.params ?? {});
      return;
    }
    const request = pending.get(message.id);
    if (!request) return;
    clearTimeout(request.timer);
    pending.delete(message.id);
    if (message.error) request.reject(new Error(message.error.message));
    else request.resolve(message.result ?? {});
  });
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => { socket.close(); reject(new Error('CDP connection timed out')); }, timeout);
    const done = (error) => { clearTimeout(timer); error ? reject(error) : resolve(); };
    socket.addEventListener('open', () => done(), { once: true });
    socket.addEventListener('error', () => done(new Error('Cannot connect to CDP')), { once: true });
    socket.addEventListener('close', () => done(new Error('CDP connection closed before opening')), { once: true });
  });
  return {
    send(method, params = {}, sessionId) {
      if (socket.readyState !== WebSocket.OPEN) return Promise.reject(new Error('CDP connection is not open'));
      const id = ++sequence;
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => { pending.delete(id); reject(new Error(`${method} timed out`)); }, timeout);
        pending.set(id, { resolve, reject, timer });
        try { socket.send(JSON.stringify({ id, method, params, sessionId })); }
        catch (error) { clearTimeout(timer); pending.delete(id); reject(error); }
      });
    },
    on(method, listener, sessionId) {
      const key = JSON.stringify([sessionId, method]);
      let subscription = listeners.get(key);
      if (!subscription) listeners.set(key, subscription = { method, callbacks: new Set() });
      subscription.callbacks.add(listener);
    },
    off(method, listener, sessionId) {
      const key = JSON.stringify([sessionId, method]);
      const subscription = listeners.get(key);
      subscription?.callbacks.delete(listener);
      if (subscription?.callbacks.size === 0) listeners.delete(key);
    },
    close() { fail(new Error('CDP connection closed')); socket.close(); },
  };
}

async function main() {
  const { values } = parseArgs({ options: {
    url: { type: 'string' }, ws: { type: 'string', default: 'ws://127.0.0.1:9222' },
    screenshot: { type: 'string' }, video: { type: 'string' }, gif: { type: 'string' },
    fps: { type: 'string', default: '10' }, duration: { type: 'string', default: '10' },
    width: { type: 'string', default: '1280' }, height: { type: 'string', default: '720' },
    'wait-ms': { type: 'string', default: '500' }, ffmpeg: { type: 'string', default: 'ffmpeg' },
    help: { type: 'boolean' },
  } });
  if (values.help) {
    console.log('node tools/capture.mjs --url URL [--screenshot page.png] [--video page.mp4|page.webm] [--gif page.gif]\n  --ws ws://127.0.0.1:9222 --fps 10 --duration 10 --width 1280 --height 720 --wait-ms 500 --ffmpeg ffmpeg');
    return;
  }
  if (!values.url || (!values.screenshot && !values.video && !values.gif)) throw new Error('--url and --screenshot, --video or --gif are required');
  if (values.gif && extname(values.gif).toLowerCase() !== '.gif') throw new Error('--gif path must end in .gif');
  const width = Number(values.width), height = Number(values.height), wait = Number(values['wait-ms']);
  if (![width, height].every(n => Number.isInteger(n) && n > 0 && n <= 8192)) throw new Error('Viewport dimensions must be integers between 1 and 8192');
  if (!Number.isFinite(wait) || wait < 0) throw new Error('--wait-ms must be non-negative');
  const connection = await connect(values.ws);
  const stop = new AbortController();
  const interrupt = () => stop.abort();
  process.once('SIGINT', interrupt);
  let targetId;
  try {
    ({ targetId } = await connection.send('Target.createTarget', { url: 'about:blank' }));
    const { sessionId } = await connection.send('Target.attachToTarget', { targetId, flatten: true });
    const cdp = {
      send: (method, params) => connection.send(method, params, sessionId),
      on: (method, listener) => connection.on(method, listener, sessionId),
      off: (method, listener) => connection.off(method, listener, sessionId),
    };
    await cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Page.enable');
    const navigation = await cdp.send('Page.navigate', { url: values.url });
    if (navigation.errorText) throw new Error(navigation.errorText);
    // readyState is polled on the same session; wait-ms then allows late JS.
    const deadline = performance.now() + 30000;
    while (!stop.signal.aborted) {
      const state = await cdp.send('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true });
      if (state.result?.value === 'complete') break;
      if (performance.now() > deadline) throw new Error('Page load timed out');
      await sleep(50, stop.signal);
    }
    await sleep(wait, stop.signal);
    if (stop.signal.aborted) return;
    if (values.screenshot) { await screenshot(cdp, { path: values.screenshot }); console.log(`Saved ${values.screenshot}`); }
    for (const path of [values.video, values.gif].filter(Boolean)) {
      if (stop.signal.aborted) break;
      const result = await recordVideo(cdp, { path, fps: Number(values.fps), duration: Number(values.duration), ffmpeg: values.ffmpeg, signal: stop.signal });
      console.log(`Saved ${path} (${result.frames} frames, ${result.duration.toFixed(2)}s)`);
    }
  } finally {
    process.removeListener('SIGINT', interrupt);
    if (targetId) await connection.send('Target.closeTarget', { targetId }).catch(() => {});
    connection.close();
  }
}

if (process.argv[1] && existsSync(process.argv[1]) && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main().catch(error => { console.error(error.message); process.exitCode = 1; });
}
