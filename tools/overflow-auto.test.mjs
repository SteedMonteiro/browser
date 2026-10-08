// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

// Opt-in real native raster regression. Puppeteer is supplied by the consumer;
// neither its installation nor the compiled engine source is changed here.
const executable = process.env.QA_LIGHTPANDA_EXECUTABLE;
const puppeteerModule = process.env.QA_PUPPETEER_MODULE;

function fixture(layout, axis, overflow) {
  const horizontal = axis === 'x';
  const sizing = layout === 'flex'
    ? `display:flex;flex-direction:${horizontal ? 'row' : 'column'}`
    : `display:grid;${horizontal ? 'grid-template-columns:1fr 120px' : 'grid-template-rows:1fr 80px'}`;
  const aside = horizontal ? 'width:120px;flex:0 0 120px' : 'height:80px;flex:0 0 80px';
  return `<!doctype html><style>*{box-sizing:border-box}body{margin:0}</style>
    <main style="width:390px;height:240px;${sizing}">
      <section style="flex:1 1 auto;overflow-${axis}:${overflow};background:#00ff00">
        <div style="width:${horizontal ? 700 : 390}px;height:${horizontal ? 240 : 600}px;background:#00ff00"></div>
      </section>
      <aside style="${aside};background:#0000ff"></aside>
    </main>`;
}

async function unusedPort() {
  const socket = createServer();
  await new Promise(resolve => socket.listen(0, '127.0.0.1', resolve));
  const port = socket.address().port;
  await new Promise(resolve => socket.close(resolve));
  return port;
}

test('native overflow auto keeps fixed flex/grid siblings visible on both axes', {
  skip: !executable || !puppeteerModule,
  timeout: 30000,
}, async t => {
  const { default: puppeteer } = await import(pathToFileURL(puppeteerModule).href);
  const output = process.env.QA_OVERFLOW_OUTPUT_DIR ?? await mkdtemp(join(tmpdir(), 'lightpanda-overflow-'));
  await mkdir(output, { recursive: true });
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://fixture');
    response.writeHead(200, { 'Content-Type': 'text/html' });
    response.end(fixture(url.searchParams.get('layout'), url.searchParams.get('axis'), url.searchParams.get('overflow')));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const port = await unusedPort();
  const child = spawn(executable, ['serve', '--host', '127.0.0.1', '--port', String(port)], { stdio: ['ignore', 'pipe', 'pipe'] });
  let logs = '';
  const append = data => { logs = (logs + data).slice(-8192); };
  child.stdout.on('data', append);
  child.stderr.on('data', append);
  const alive = () => child.exitCode === null && child.signalCode === null;
  let browser;
  const results = [];
  try {
    const deadline = Date.now() + 5000;
    while (true) {
      assert(alive(), `owned native daemon exited: ${logs}`);
      try {
        const response = await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(200) });
        if (response.ok) break;
      } catch {}
      assert(Date.now() < deadline, `owned native daemon not ready: ${logs}`);
      await delay(25);
    }
    browser = await puppeteer.connect({ browserURL: `http://127.0.0.1:${port}`, defaultViewport: null, protocolTimeout: 5000 });
    const page = await browser.newPage();
    await page.setViewport({ width: 390, height: 240 });
    const cdp = await page.createCDPSession();
    for (const layout of ['flex', 'grid']) {
      for (const axis of ['x', 'y']) {
        await t.test(`${layout} overflow-${axis}: auto shrinks; visible retains intrinsic size`, async () => {
          for (const overflow of ['visible', 'auto', 'hidden', 'scroll']) {
            await page.goto(`http://127.0.0.1:${server.address().port}/?layout=${layout}&axis=${axis}&overflow=${overflow}`, { waitUntil: 'load', timeout: 5000 });
            const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
            const png = Buffer.from(data, 'base64');
            const width = png.readUInt32BE(16), height = png.readUInt32BE(20);
            assert.deepEqual([width, height], [390, 240]);
            const name = `${layout}-${axis}-${overflow}.png`;
            const path = join(output, name);
            await writeFile(path, png);
            const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', path, '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-'], { maxBuffer: 2 * 1024 * 1024, timeout: 3000 });
            assert.equal(decoded.status, 0, decoded.stderr.toString());
            const [x, y] = axis === 'x' ? [300, 120] : [100, 200];
            const offset = (y * width + x) * 3;
            const pixel = [...decoded.stdout.subarray(offset, offset + 3)];
            assert.deepEqual(pixel, overflow === 'visible' ? [0, 255, 0] : [0, 0, 255], `${layout}/${axis}/${overflow}: fixed sibling raster at ${x},${y}`);
            results.push({ layout, axis, overflow, width, height, pixel, screenshot: name });
          }
        });
      }
    }
    await cdp.detach();
    await page.close();
  } finally {
    browser?.disconnect();
    if (alive()) {
      child.kill('SIGTERM');
      await Promise.race([once(child, 'exit'), delay(1000)]);
      if (alive()) { child.kill('SIGKILL'); await once(child, 'exit'); }
    }
    await new Promise(resolve => server.close(resolve));
    await writeFile(join(output, 'results.json'), JSON.stringify({ executable, results, logs }, null, 2));
  }
});
