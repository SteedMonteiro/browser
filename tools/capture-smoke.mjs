// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { connect, recordVideo, screenshot } from './capture.mjs';

const binary = resolve(process.argv[2] ?? 'zig-out/bin/lightpanda');
const dir = await mkdtemp(join(tmpdir(), 'lightpanda-native-smoke-'));
const site = createServer((_request, response) => {
  response.writeHead(200, { 'content-type': 'text/html' });
  response.end('<style>body{margin:0;display:flex;height:40px}.box{width:40px;height:40px}#first{background:#ff0000}#second{background:#0000ff}</style><div class="box" id="first"></div><div class="box" id="second"></div>');
});
await new Promise(resolveListen => site.listen(0, '127.0.0.1', resolveListen));
// Reserve a free local port, then release it just before launching our daemon.
const portFinder = createServer();
await new Promise(resolveListen => portFinder.listen(0, '127.0.0.1', resolveListen));
const port = portFinder.address().port;
await new Promise(resolveClose => portFinder.close(resolveClose));
const child = spawn(binary, ['serve', '--host', '127.0.0.1', '--port', String(port), '--log-level', 'warn'], {
  env: { ...process.env, LIGHTPANDA_DISABLE_TELEMETRY: 'true' }, stdio: ['ignore', 'ignore', 'pipe'],
});
let diagnostics = '', spawnError;
child.stderr.on('data', data => { diagnostics = (diagnostics + data).slice(-4096); });
child.on('error', error => { spawnError = error; });
const closed = new Promise(resolveClose => child.once('close', resolveClose));
let browser;
try {
  const deadline = Date.now() + 30000;
  while (true) {
    if (spawnError) throw spawnError;
    if (child.exitCode !== null) throw new Error(`Browser exited: ${diagnostics}`);
    try {
      const ready = await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(500) });
      if (ready.ok) break;
    } catch { /* server is still starting */ }
    if (Date.now() > deadline) throw new Error(`Browser startup timed out: ${diagnostics}`);
    await delay(25);
  }
  browser = await connect(`ws://127.0.0.1:${port}`);
  const { targetId } = await browser.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await browser.send('Target.attachToTarget', { targetId, flatten: true });
  const cdp = { send: (method, params) => browser.send(method, params, sessionId) };
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 80, height: 40, deviceScaleFactor: 1, mobile: false });
  await cdp.send('Page.navigate', { url: `http://127.0.0.1:${site.address().port}/` });
  await delay(100);
  const png = join(dir, 'page.png');
  await screenshot(cdp, { path: png, fullPage: false });
  const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', png, '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
  assert.equal(decoded.status, 0, decoded.stderr.toString());
  assert.deepEqual(decoded.stdout.subarray((2 * 80 + 2) * 3, (2 * 80 + 2) * 3 + 3), Buffer.from([255, 0, 0]));
  assert.deepEqual(decoded.stdout.subarray((2 * 80 + 70) * 3, (2 * 80 + 70) * 3 + 3), Buffer.from([0, 0, 255]));
  const changed = await cdp.send('Runtime.evaluate', {
    expression: "document.getElementById('first').style.backgroundColor = '#00ff00'",
    returnByValue: true,
  });
  assert.equal(changed.exceptionDetails, undefined);
  await screenshot(cdp, { path: join(dir, 'changed.png'), fullPage: false });
  const updated = spawnSync('ffmpeg', ['-v', 'error', '-i', join(dir, 'changed.png'), '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
  assert.equal(updated.status, 0, updated.stderr.toString());
  assert.deepEqual(updated.stdout.subarray((2 * 80 + 2) * 3, (2 * 80 + 2) * 3 + 3), Buffer.from([0, 255, 0]));
  const translated = await cdp.send('Runtime.evaluate', {
    expression: "const box = document.getElementById('first'); box.style.transform = 'translateX(20px)'; ({x:box.getBoundingClientRect().x,offset:box.offsetLeft,width:box.offsetWidth})",
    returnByValue: true,
  });
  assert.equal(translated.exceptionDetails, undefined);
  assert.deepEqual(translated.result.value, { x: 20, offset: 0, width: 40 });
  await screenshot(cdp, { path: join(dir, 'translated.png'), fullPage: false });
  const pixels = spawnSync('ffmpeg', ['-v', 'error', '-i', join(dir, 'translated.png'), '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
  assert.equal(pixels.status, 0, pixels.stderr.toString());
  assert.deepEqual(pixels.stdout.subarray((2 * 80 + 2) * 3, (2 * 80 + 2) * 3 + 3), Buffer.from([255, 255, 255]));
  assert.deepEqual(pixels.stdout.subarray((2 * 80 + 22) * 3, (2 * 80 + 22) * 3 + 3), Buffer.from([0, 255, 0]));
  for (const extension of ['mp4', 'webm', 'gif']) {
    const path = join(dir, `page.${extension}`);
    const recording = await recordVideo(cdp, { path, fps: 5, duration: 0.4 });
    assert.equal(recording.frames, 3);
    assert.ok((await readFile(path)).length > 0);
    const probe = spawnSync('ffprobe', ['-v', 'error', '-show_streams', '-of', 'json', path]);
    assert.equal(probe.status, 0, probe.stderr.toString());
    const stream = JSON.parse(probe.stdout).streams[0];
    assert.equal(stream.width, 80);
    assert.equal(stream.height, 40);
  }
  await browser.send('Target.closeTarget', { targetId });
  console.log('Native CSS flex/color/translation pixels, layout offsets, live changes and PNG, MP4, WebM, GIF exports verified.');
} finally {
  browser?.close();
  child.kill('SIGTERM');
  const force = setTimeout(() => child.kill('SIGKILL'), 5000);
  await closed;
  clearTimeout(force);
  await new Promise(resolveClose => site.close(resolveClose));
  await rm(dir, { recursive: true, force: true });
}
