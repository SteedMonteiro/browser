// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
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
