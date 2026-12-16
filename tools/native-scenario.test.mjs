// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { runScenarios } from './scenario.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const binary = resolve(process.env.LP_TEST_BINARY ?? join(root, 'zig-out/bin/lightpanda'));
const native = existsSync(binary);
const media = spawnSync('ffmpeg', ['-version']).status === 0;

async function fixture(t) {
  const directory = await mkdtemp(join(tmpdir(), 'native scenario '));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const server = http.createServer((req, res) => {
    if (req.url === '/api/error') { res.writeHead(500); res.end('expected failure'); return; }
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(`<!doctype html><style>body{margin:0;height:160px;background:#800000}</style><input id="name"><button id="save" onclick="document.querySelector('p').textContent='saved';document.body.style.backgroundColor='#008000'">Save</button><p>pending</p>`);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  const url = `http://127.0.0.1:${server.address().port}/`;
  return { directory, url };
}

async function cli(directory, source, extra = [], script = join(root, 'tools/scenario.mjs'), browser = binary) {
  const path = join(directory, 'saved script.js');
  await writeFile(path, source);
  const output = join(directory, `run-${(await readdir(directory)).length}`);
  const child = spawn(process.execPath, [script, path, ...(browser ? ['--browser', browser] : []), '--output', output, '--width', '320', '--height', '160', '--json', ...extra], { cwd: directory, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.on('data', b => { stdout += b; }); child.stderr.on('data', b => { stderr += b; });
  const timer = setTimeout(() => child.kill('SIGKILL'), 15000);
  const code = await new Promise(resolve => child.once('close', resolve)); clearTimeout(timer);
  assert.equal(await readFile(path, 'utf8'), source, 'original saved source must remain unchanged');
  assert.ok(existsSync(join(output, 'summary.json')), `missing report (exit ${code}): ${stdout}\n${stderr}`);
  const summary = JSON.parse(await readFile(join(output, 'summary.json'), 'utf8'));
  const caseDirectory = join(output, '1-saved-script.js');
  return { code, summary, stdout, stderr, output, caseDirectory };
}

const save = url => `const page = new Page();\nawait page.goto(${JSON.stringify(url)});\nfor (const value of ['first', 'Demo']) page.fill({selector:'#name',value});\npage.click({selector:'#save'});\n`;
const verify = `page.verify({script:"document.querySelector('p').textContent === 'saved'",timeout:500});\n`;

test('native options reject invalid media/status/URL before browser startup', async () => {
  await assert.rejects(runScenarios({ scenarios: ['saved.js'], expectedHttpErrors: [200] }), /HTTP status/);
  await assert.rejects(runScenarios({ scenarios: ['saved.js'], url: 'file:///tmp/page' }), /HTTP/);
  await assert.rejects(runScenarios({ scenarios: ['saved.js', 'qa.json'] }), /separate invocations/);
});

test('saved scripts run unchanged, including loops; native predicates prove the outcome without media or QA', { skip: !native }, async t => {
  const { directory, url } = await fixture(t);
  const run = await cli(directory, save(url) + verify, ['--ffmpeg', '/missing/ffmpeg']);
  assert.equal(run.code, 0, run.stdout + run.stderr);
  assert.equal(run.summary.status, 'passed');
  assert.equal(run.summary.cases[0].assertions, 1);
  assert.equal(run.summary.cases[0].totalSteps, 5);
  assert.ok(!(await readdir(run.caseDirectory)).includes('frames'));
  assert.match(await readFile(join(run.caseDirectory, 'observed-ui.json'), 'utf8'), /saved/);
  assert.doesNotMatch(await readFile(join(run.caseDirectory, 'trace.jsonl'), 'utf8'), /"value":"Demo"/);
  await assert.rejects(runScenarios({ scenarios: [join(directory, 'saved script.js')], output: run.output, browser: binary }), /EEXIST/);
});

test('a completed saved script without predicates is recorded, never labelled verified', { skip: !native }, async t => {
  const { directory, url } = await fixture(t);
  const run = await cli(directory, save(url));
  assert.equal(run.code, 0, run.stdout + run.stderr);
  assert.equal(run.summary.status, 'recorded');
  assert.match(run.summary.cases[0].verification, /not asserted/);
});

test('native application and API errors fail despite a passed predicate; declared HTTP negatives work', { skip: !native }, async t => {
  const { directory, url } = await fixture(t);
  let run = await cli(directory, save(url) + `page.evaluate({script:"window.reportError(new Error('native application crash'))"});\n` + verify);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /native application crash/);
  const errorSource = save(url) + `page.evaluate({script:"fetch('/api/error').then(()=>{window.done=true})"});\npage.verify({script:"window.done === true",timeout:1000});\n`;
  run = await cli(directory, errorSource);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /HTTP 500/);
  run = await cli(directory, errorSource, ['--expect-http-error', '500']);
  assert.equal(run.code, 0, run.stdout + run.stderr);
  assert.equal(run.summary.status, 'passed');
});

test('source errors and stalled native scripts leave failed reports and terminate', { skip: !native }, async t => {
  const { directory, url } = await fixture(t);
  let run = await cli(directory, save(url) + `throw new Error('saved script failed');`);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.equal(run.summary.status, 'failed');
  run = await cli(directory, save(url) + `page.verify({selector:'#missing',timeout:1});`);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.ok(run.summary.cases[0].steps.some(step => step.status === 'failed'));
  assert.match(JSON.stringify(run.summary.cases[0].steps), /Expected selector did not appear/);
  const start = Date.now();
  run = await cli(directory, 'while(true) {}', ['--timeout-ms', '300']);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /timed out/);
  assert.ok(Date.now() - start < 5000);
  run = await cli(directory, save(url) + `while(true) page.evaluate('0');`);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /trace exceeds 4 MiB/);
});

test('native multi-page checkpoints capture the controlled frame and the final UI', { skip: !native || !media }, async t => {
  const { directory, url } = await fixture(t);
  const source = `const page = new Page(), other = new Page();\nawait Promise.all([page.goto(${JSON.stringify(url)}),other.goto(${JSON.stringify(url)})]);\npage.click({selector:'#save'});\n` + verify;
  const run = await cli(directory, source, ['--record', 'gif', '--screenshots']);
  assert.equal(run.code, 0, run.stdout + run.stderr);
  const records = (await readFile(join(run.caseDirectory, 'trace.jsonl'), 'utf8')).trim().split('\n').map(JSON.parse);
  const tools = records.filter(r => r.type === 'tool');
  assert.equal(new Set(tools.filter(r => r.name === 'goto').map(r => r.capture.frameId)).size, 2);
  assert.equal(tools.at(-1).capture.frameId, tools.find(r => r.name === 'click').capture.frameId);
  const report = JSON.parse(await readFile(join(run.caseDirectory, 'script-report.json')));
  assert.equal(report.recording.mode, 'tool-checkpoints');
  assert.equal(report.recording.frames, 4);
  const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', join(run.caseDirectory, 'recording.gif'), '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1'], { maxBuffer: 8 * 1024 * 1024 });
  assert.equal(decoded.status, 0, decoded.stderr.toString());
  const offset = decoded.stdout.length - 320 * 160 * 3;
  assert.ok(decoded.stdout[offset + 1] > 100 && decoded.stdout[offset] < 30, 'last frame must be the green controlled page');
  assert.deepEqual(await readFile(join(run.caseDirectory, 'solution.png')), await readFile(join(run.caseDirectory, 'frames/000004.png')));
});

test('a screenshot alone captures once; capture limits and encoder failures cannot publish a success', { skip: !native }, async t => {
  const { directory, url } = await fixture(t);
  let run = await cli(directory, save(url) + verify, ['--screenshots', '--ffmpeg', '/missing/ffmpeg']);
  assert.equal(run.code, 0, run.stdout + run.stderr);
  assert.equal((await readdir(join(run.caseDirectory, 'frames'))).length, 1);
  run = await cli(directory, 'const page = new Page();', ['--screenshots']);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /No final page/);
  run = await cli(directory, save(url) + verify, ['--record', 'mp4', '--ffmpeg', '/missing/ffmpeg']);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /Cannot start FFmpeg/);
  assert.ok(!(await readdir(run.caseDirectory)).includes('recording.mp4'));
  run = await cli(directory, save(url) + `for(let i=0;i<128;i++) page.evaluate('0');\n` + verify, ['--record', 'mp4', '--ffmpeg', '/missing/ffmpeg']);
  assert.equal(run.code, 1, run.stdout + run.stderr);
  assert.match(JSON.stringify(run.summary), /capture limit reached/);
  assert.equal((await readdir(join(run.caseDirectory, 'frames'))).length, 128);
});

test('packaged command executes saved scripts using adjacent native modules and binary', { skip: !native, timeout: 20000 }, async t => {
  const { directory, url } = await fixture(t);
  const output = join(directory, 'bundle');
  const built = spawnSync(process.execPath, [join(root, 'tools/build-qa.mjs'), '--skip-build', '--output', output], { cwd: root, encoding: 'utf8' });
  assert.equal(built.status, 0, built.stdout + built.stderr);
  const manifest = JSON.parse(await readFile(join(output, 'lightpanda-build.json'), 'utf8'));
  for (const name of ['lightpanda-scenario.mjs', 'native-scenario.mjs']) {
    assert.equal(createHash('sha256').update(await readFile(join(output, name))).digest('hex'), manifest.files[name]);
  }
  const run = await cli(directory, save(url) + verify, ['--screenshots'], join(output, 'lightpanda-scenario.mjs'), null);
  assert.equal(run.code, 0, run.stdout + run.stderr);
  assert.equal(run.summary.status, 'passed');
});

// Consumer-provided QA launcher keeps this opt-in proof on its verified native
// artifact; neither canvas pixels nor axe/Lighthouse judgments are substituted.
test('native canvas raster and text make good and bad contrast applicable', {
  skip: !process.env.QA_NATIVE_BROWSER_HELPER || !process.env.QA_AXE_SOURCE || !process.env.QA_LIGHTPANDA_EXECUTABLE,
  timeout: 60000,
}, async t => {
  const require = createRequire(import.meta.url);
  const {launchAuditBrowser, auditAccessibility} = require(process.env.QA_NATIVE_BROWSER_HELPER);
  const browser = await launchAuditBrowser();
  t.after(() => browser.close());
  const page = await browser.createPage();
  const output = process.env.QA_CANVAS_OUTPUT_DIR ?? await mkdtemp(join(tmpdir(), 'native-canvas-'));
  await import('node:fs/promises').then(fs => fs.mkdir(output, {recursive: true}));
  await page.setViewport({width: 390, height: 844, deviceScaleFactor: 1});
  await page.setContent('<!doctype html><style>.rule{outline:4px dashed red}.important{outline:2px solid red!important}</style><body style="color:rgb(17,34,51)"><a id="default">default</a><a id="explicit" style="outline:2px solid #123456">explicit</a><div style="outline:5px dotted blue"><a id="inherit" style="outline:inherit">inherit</a></div><a id="auto" style="outline:auto">auto</a><a id="cascade" class="rule" style="outline-color:blue">cascade</a><a id="important" class="important" style="outline:6px dotted black">important</a></body>');
  const outlines = await page.evaluate(() => Object.fromEntries(
    ['default', 'explicit', 'inherit', 'auto', 'cascade', 'important'].map(id => {
      const style = getComputedStyle(document.getElementById(id));
      return [id, ['outline-color', 'outline-style', 'outline-width'].map(key => style.getPropertyValue(key))];
    }),
  ));
  assert.deepEqual(outlines, {
    default: ['rgb(17, 34, 51)', 'none', '3px'], explicit: ['rgb(18, 52, 86)', 'solid', '2px'],
    inherit: ['rgb(0, 0, 255)', 'dotted', '5px'], auto: ['auto', 'auto', '3px'],
    cascade: ['rgb(0, 0, 255)', 'dashed', '4px'], important: ['rgb(255, 0, 0)', 'solid', '2px'],
  });
  await page.setContent('<!doctype html><title>Native canvas control</title><canvas width="64" height="32"></canvas>');
  const pixels = await page.evaluate(() => {
    const c = document.querySelector('canvas'), x = c.getContext('2d');
    const pixel = (a, b) => Array.from(x.getImageData(a, b, 1, 1).data);
    x.fillStyle = '#ff0000'; x.fillRect(0, 0, 10, 10);
    const red = pixel(1, 1), empty = pixel(20, 20);
    x.clearRect(2, 2, 2, 2); const cleared = pixel(2, 2), retained = pixel(1, 1);
    c.width = c.width; x.globalAlpha = .5; x.fillStyle = '#ff0000'; x.fillRect(0, 0, 10, 10);
    const alpha = pixel(1, 1);
    c.width = c.width; x.save(); x.beginPath(); x.rect(0, 0, 8, 8); x.clip();
    x.fillStyle = '#ff0000'; x.fillRect(0, 0, 20, 20);
    x.save(); x.beginPath(); x.rect(0, 0, 2, 2); x.clip();
    x.fillStyle = '#0000ff'; x.fillRect(0, 0, 20, 20);
    const inner = pixel(1, 1), outer = pixel(4, 4), outside = pixel(10, 10);
    x.restore(); x.fillStyle = '#00ff00'; x.fillRect(4, 4, 1, 1);
    const restoredOuter = pixel(4, 4), stillClipped = pixel(10, 10);
    x.restore(); x.fillStyle = '#ff0000'; x.fillRect(10, 10, 1, 1); const restoredAll = pixel(10, 10);
    const resets = [];
    for (const dimension of ['width', 'height']) {
      x.beginPath(); x.rect(0, 0, 1, 1); x.clip(); x.globalAlpha = .5;
      c[dimension] = c[dimension];
      const empty = pixel(10, 10), alpha = x.globalAlpha, fillStyle = x.fillStyle;
      x.fillRect(10, 10, 1, 1); resets.push({empty, alpha, fillStyle, drawn: pixel(10, 10)});
    }
    c.width = 200; c.height = 80; x.font = '30px Arial'; x.textBaseline = 'top'; x.fillText('A', 0, 0);
    const text = x.getImageData(0, 0, 200, 80).data;
    let alphaPixels = 0; for (let i = 3; i < text.length; i += 4) if (text[i]) alphaPixels++;
    return {red, empty, cleared, retained, alpha, inner, outer, outside, restoredOuter, stillClipped, restoredAll, resets,
      textWidth: x.measureText('A').width, alphaPixels};
  });
  assert.deepEqual(pixels.red, [255, 0, 0, 255]);
  assert.deepEqual(pixels.empty, [0, 0, 0, 0]);
  assert.deepEqual(pixels.cleared, [0, 0, 0, 0]);
  assert.deepEqual(pixels.retained, pixels.red);
  assert.deepEqual(pixels.alpha.slice(0, 3), [255, 0, 0]);
  assert.ok([127, 128].includes(pixels.alpha[3]), 'premultiplied alpha permits one-byte quantization');
  assert.deepEqual(pixels.inner, [0, 0, 255, 255]);
  assert.deepEqual(pixels.outer, pixels.red);
  assert.deepEqual(pixels.outside, [0, 0, 0, 0]);
  assert.deepEqual(pixels.restoredOuter, [0, 255, 0, 255]);
  assert.deepEqual(pixels.stillClipped, [0, 0, 0, 0]);
  assert.deepEqual(pixels.restoredAll, pixels.red);
  for (const reset of pixels.resets) assert.deepEqual(reset, {
    empty: [0, 0, 0, 0], alpha: 1, fillStyle: '#000000', drawn: [0, 0, 0, 255],
  });
  assert.ok(pixels.textWidth > 0 && pixels.alphaPixels > 0, 'real fallback font must draw visible text');
  await writeFile(join(output, 'pixels.json'), JSON.stringify(pixels, null, 2));
  const axeSource = await readFile(process.env.QA_AXE_SOURCE, 'utf8');
  for (const [id, color, score] of [['good', '#000', 1], ['bad', '#eee', 0]]) {
    await page.setContent(`<!doctype html><html lang="en"><title>Native contrast</title><body style="background:#fff"><p id="${id}" style="font-size:16px;color:${color};background:#fff">Native text contrast control <a href="#target" style="color:inherit;text-decoration:underline">ordinary link</a></p></body></html>`);
    await page.evaluate(source => (0, eval)(source), axeSource);
    const axe = await page.evaluate(async () => JSON.parse(JSON.stringify(await window.axe.run(document, {
      runOnly: {type: 'rule', values: ['color-contrast']},
    }))));
    const audit = await auditAccessibility(page, browser.auditBrowser);
    await writeFile(join(output, `${id}-axe.json`), JSON.stringify(axe, null, 2));
    await writeFile(join(output, `${id}-lighthouse.json`), JSON.stringify(audit, null, 2));
    assert.ok(!audit.runtimeError);
    assert.notEqual(audit.lhr.audits['link-in-text-block'].scoreDisplayMode, 'error');
    assert.notEqual(audit.accessibilityScore, null);
    assert.equal(audit.lhr.audits['color-contrast'].score, score);
    assert.ok(axe[id === 'good' ? 'passes' : 'violations'].some(rule => rule.id === 'color-contrast' && rule.nodes.length));
    assert.ok(!axe.inapplicable.some(rule => rule.id === 'color-contrast'), 'unavailable contrast cannot pass');
  }
});


test('native SVG paint export preserves CSS variables, inherited currentColor and important cascade', {
  skip: !process.env.QA_NATIVE_BROWSER_HELPER || !process.env.QA_LIGHTPANDA_EXECUTABLE,
  timeout: 30000,
}, async t => {
  const {launchAuditBrowser} = createRequire(import.meta.url)(process.env.QA_NATIVE_BROWSER_HELPER);
  const browser = await launchAuditBrowser();
  t.after(() => browser.close());
  const page = await browser.createPage();
  await page.setViewport({width: 80, height: 80, deviceScaleFactor: 1});
  const output = process.env.QA_CANVAS_OUTPUT_DIR ?? await mkdtemp(join(tmpdir(), 'native-svg-'));
  await import('node:fs/promises').then(fs => fs.mkdir(output, {recursive: true}));
  async function capture(id, paint, {theme = '#fff', inline = '', rule = '', group = false} = {}) {
    const path = '<rect x="4" y="4" width="32" height="32"/>';
    await page.setContent(`<!doctype html><style>:root{--base:${theme};--paint:var(--base)}body{margin:0;background:#000;color:var(--paint)}${rule}</style><svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 40 40" fill="none" stroke="${paint}" stroke-width="2" style="${inline}">${group ? `<g>${path}</g>` : path}</svg>`);
    const before = await page.$eval('svg', element => element.outerHTML);
    const png = Buffer.from(await page.screenshot({type: 'png'}));
    assert.equal(png.readUInt32BE(16), 80);
    assert.equal(png.readUInt32BE(20), 80);
    assert.equal(await page.$eval('svg', element => element.outerHTML), before, 'capture must not mutate source DOM');
    await writeFile(join(output, `svg-${id}.png`), png);
    return png;
  }
  const empty = await capture('empty', 'none');
  const white = await capture('white-literal', '#fff');
  assert.notDeepEqual(white, empty, 'literal control must draw visible geometry');
  for (const theme of ['#fff', '#00ff00']) {
    const id = theme === '#fff' ? 'white' : 'green';
    const literal = await capture(`${id}-literal`, theme);
    assert.notDeepEqual(literal, empty, 'positive control cannot be blank');
    assert.deepEqual(await capture(`${id}-nested-variable`, 'var(--paint)', {theme}), literal);
    assert.deepEqual(await capture(`${id}-currentColor`, 'currentColor', {theme}), literal);
    assert.deepEqual(await capture(`${id}-inherited`, 'var(--paint)', {theme, group: true}), literal);
  }
  const blue = await capture('blue-literal', '#00f');
  const red = await capture('red-literal', '#f00');
  assert.deepEqual(await capture('inline-important', '#fff', {inline: 'stroke:#00f!important', rule: 'svg{stroke:#f00}'}), blue);
  assert.deepEqual(await capture('stylesheet-important', '#fff', {inline: 'stroke:#00f', rule: 'svg{stroke:#f00!important}'}), red);
});
