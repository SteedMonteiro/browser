// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, link, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test, { before, after } from 'node:test';
import { assessReport, runScenarios } from './scenario.mjs';

for (const mode of ['stdin', 'eval', 'file']) test(`scenario module imports from Node ${mode} without running CLI`, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'scenario-import-'));
  try {
    const source = `const module = await import(${JSON.stringify(new URL('./scenario.mjs', import.meta.url).href)}); if (typeof module.runScenarios !== 'function' || typeof module.assessReport !== 'function') throw Error('Missing scenario exports'); console.log('import-only');`;
    const file = join(dir, 'import.mjs');
    if (mode === 'file') await writeFile(file, source);
    const args = mode === 'file' ? [file] : mode === 'eval' ? ['--input-type=module', '--eval', source] : ['--input-type=module', '-'];
    const result = spawnSync(process.execPath, args, { encoding: 'utf8', input: mode === 'stdin' ? source : undefined });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, '');
    assert.equal(result.stdout, 'import-only\n');
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('scenario CLI help is unchanged through a symlink', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'scenario-symlink-'));
  try {
    const target = fileURLToPath(new URL('./scenario.mjs', import.meta.url)), alias = join(dir, 'scenario-alias.mjs');
    await symlink(target, alias);
    const direct = spawnSync(process.execPath, [target, '--help'], { encoding: 'utf8' });
    const linked = spawnSync(process.execPath, [alias, '--help'], { encoding: 'utf8' });
    assert.equal(direct.status, 0, direct.stderr);
    assert.match(direct.stdout, /Native scripts:/);
    assert.equal(linked.status, 0, linked.stderr);
    assert.equal(linked.stdout, direct.stdout);
    assert.equal(linked.stderr, direct.stderr);
  } finally { await rm(dir, { recursive: true, force: true }); }
});

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const qaRoot = resolve(process.env.LP_TEST_QA_ROOT ?? join(root, '..', 'qa'));
const binary = resolve(process.env.LP_TEST_BINARY ?? join(root, 'zig-out/bin/lightpanda'));
const native = existsSync(binary) && existsSync(join(qaRoot, 'packages/qa-studio/dist/puppeteer/index.js'));
const media = spawnSync('ffmpeg', ['-version']).status === 0 && spawnSync('ffprobe', ['-version']).status === 0;
let directory, executable;

before(async () => {
  if (!native) return;
  await mkdir(join(root, '.lp-cache'), { recursive: true });
  directory = await mkdtemp(join(root, '.lp-cache', 'scenario-test-'));
  const bundle = join(directory, 'bundle');
  await mkdir(bundle);
  executable = join(bundle, 'lightpanda');
  await link(binary, executable);
  await copyFile(join(root, 'tools/capture.mjs'), join(bundle, 'lightpanda-capture.mjs'));
  await copyFile(join(root, 'tools/scenario.mjs'), join(bundle, 'lightpanda-scenario.mjs'));
  await copyFile(join(root, 'tools/native-scenario.mjs'), join(bundle, 'native-scenario.mjs'));
  const hash = async path => createHash('sha256').update(await readFile(path)).digest('hex');
  await writeFile(join(bundle, 'lightpanda-build.json'), JSON.stringify({ schemaVersion: 1, engine: 'lightpanda', platform: process.platform, arch: process.arch, rendering: 'native-css',
    version: spawnSync(binary, ['version'], { encoding: 'utf8' }).stdout.trim(), files: {
      lightpanda: await hash(executable),
      'lightpanda-capture.mjs': await hash(join(bundle, 'lightpanda-capture.mjs')),
      'lightpanda-scenario.mjs': await hash(join(bundle, 'lightpanda-scenario.mjs')),
      'native-scenario.mjs': await hash(join(bundle, 'native-scenario.mjs')),
    } }));
});
after(async () => { if (directory) await rm(directory, { recursive: true, force: true }); });

function report(overrides = {}) {
  return { scenarioId: 'demo:save', status: 'passed', steps: [{ stepId: 'save', label: 'Save', status: 'passed', assertions: [{ status: 'passed', assertion: { type: 'visible' } }] }], requests: [], consoleErrors: [], renderErrors: [], ...overrides };
}

test('unexpected UI/API failures cannot pass, even when all scenario assertions pass', () => {
  assert.equal(assessReport(report()).status, 'passed');
  assert.equal(assessReport(report({ renderErrors: ['Uncaught application failure'] })).status, 'failed');
  assert.equal(assessReport(report({ requests: [{ method: 'POST', path: '/api/save', status: 500 }] })).status, 'failed');
  assert.equal(assessReport(report(), { records: [{ kind: 'request', failure: 'Connection refused' }] }).status, 'failed');
  assert.equal(assessReport(report(), { recordingError: 'Encoder failed' }).status, 'failed');
  assert.equal(assessReport(report({ steps: [] })).status, 'failed');
  assert.equal(assessReport(report(), { records: [{ kind: 'request', resourceType: 'image', status: 404 }] }).status, 'passed');
});

test('declared negative API scenarios stay compatible; a different failure remains unexpected', () => {
  const expected = report({ steps: [{ status: 'passed', assertions: [{ status: 'passed', assertion: { type: 'request-made', request: { method: 'POST', path: '/api/:id', status: 409 } } }] }], requests: [{ method: 'POST', path: '/api/42?private=yes', status: 409 }] });
  assert.equal(assessReport(expected).status, 'passed');
  assert.equal(assessReport({ ...expected, requests: [{ method: 'DELETE', path: '/api/42', status: 409 }] }).status, 'failed');
  expected.steps[0].assertions[0].assertion.request.count = 0;
  assert.equal(assessReport(expected).status, 'failed');
});

test('automatic summaries are bounded and scrub known credentials', () => {
  const name = 'LP_SCENARIO_SECRET_TEST';
  process.env[name] = 'private-scenario-secret';
  try {
    const result = assessReport(report({ consoleErrors: Array.from({ length: 100 }, (_, i) => `${i} private-scenario-secret https://user:pass@example.test/?token=private-query password=hidden`) }));
    assert.equal(result.issueCount, 100);
    assert.equal(result.issues.length, 8);
    assert.doesNotMatch(JSON.stringify(result), /private-scenario-secret|private-query|user:pass|password=hidden/);
  } finally { delete process.env[name]; }
});

test('invalid run options fail before QA or browser startup', async () => {
  await assert.rejects(runScenarios({ scenarios: ['a.json'], url: 'file:///tmp/a' }), /HTTP/);
  await assert.rejects(runScenarios({ scenarios: [], url: 'http://localhost/' }), /at least one/);
  await assert.rejects(runScenarios({ scenarios: ['a.json'], url: 'http://localhost/', record: 'avi' }), /mp4/);
  await assert.rejects(runScenarios({ scenarios: ['a.json'], url: 'http://localhost/', record: '' }), /mp4/);
  await assert.rejects(runScenarios({ scenarios: ['a.json'], url: 'http://localhost/', fps: 0 }), /fps/);
  await assert.rejects(runScenarios({ scenarios: ['a.json'], url: 'http://localhost/', timeoutMs: Infinity }), /timeout/);
});

async function fixture(t, { apiStatus = 200, crash = false } = {}) {
  const server = http.createServer((req, res) => {
    if (req.url === '/api/save') { res.writeHead(apiStatus, { 'content-type': 'application/json' }); res.end('{"ok":true}'); return; }
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end(`<!doctype html><style>body{margin:0;height:160px;background:#800000}input,button,p{margin:8px;font-size:16px}</style><input data-testid="name"><button data-testid="save" onclick="${crash ? "window.reportError(new Error('unexpected application crash'));" : ''}fetch('/api/save').then(r=>r.text()).then(()=>{document.querySelector('p').textContent='saved';document.body.style.backgroundColor='#008000'})">Save</button><p data-testid="status">pending</p>`);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  return `http://127.0.0.1:${server.address().port}/`;
}

async function project({ expectedStatus = 200, expectedText = 'saved', requestAssertion = true } = {}) {
  const project = await mkdtemp(join(directory, 'project-'));
  const scenario = { schemaVersion: 3, kind: 'scenario', id: 'demo:save', feature: 'demo', title: 'Save a real UI change',
    problem: { actor: 'operator', situation: 'The item is pending.', trigger: 'The operator saves the pending item.', observed: 'No saved confirmation.' },
    solvedWhen: [{ id: 'saved', description: 'A saved confirmation appears after the API responds.' }],
    start: { path: '/', seed: 'demo:pending', dataMode: 'live' }, integrationSeam: 'The real UI sends an HTTP request and renders its result.', timeoutMs: 500,
    flow: [
      { id: 'problem', label: 'Observe the pending item', action: 'expect', assertions: [{ type: 'visible', target: { testId: 'name' } }], checkpoint: { phase: 'problem' } },
      { id: 'name', label: '<img src=x onerror=alert(1)>', action: 'fill', target: { testId: 'name' }, value: 'Demo value' },
      { id: 'shared', include: 'demo/save' },
      { id: 'solution', label: 'Verify the saved result', action: 'expect', assertions: [{ type: 'text-contains', target: { testId: 'status' }, expected: expectedText }, ...(requestAssertion ? [{ type: 'request-made', request: { method: 'GET', path: '/api/save', status: expectedStatus } }] : [])], checkpoint: { phase: 'solution', proves: ['saved'] } },
    ] };
  await writeFile(join(project, 'save.scenario.json'), JSON.stringify(scenario));
  await writeFile(join(project, 'save.subscenario.json'), JSON.stringify({ schemaVersion: 3, kind: 'subscenario', id: 'demo/save', title: 'Save the item', preconditions: ['The form is ready'], produces: ['A save request'], flow: [{ id: 'save', label: 'Save', action: 'click', target: { testId: 'save' } }] }));
  return project;
}

async function cli(project, url, extra = [], { script = join(root, 'tools/scenario.mjs'), browser = executable } = {}) {
  const env = { ...process.env, LIGHTPANDA_DISABLE_CORE_DUMP: 'true' };
  for (const name of ['QA_SCENARIO_ID', 'QA_SCENARIO_FEATURE', 'QA_SCENARIO_MODE']) delete env[name];
  const child = spawn(process.execPath, [script, 'save.scenario.json', '--root', project, '--url', url, '--qa-root', qaRoot, ...(browser ? ['--browser', browser] : []), '--subscenarios', '*.subscenario.json', '--output', 'run', '--width', '320', '--height', '160', '--json', ...extra], {
    cwd: root, stdio: ['ignore', 'pipe', 'pipe'], env,
  });
  let stdout = '', stderr = '';
  child.stdout.on('data', data => { stdout = (stdout + data).slice(-65536); });
  child.stderr.on('data', data => { stderr = (stderr + data).slice(-65536); });
  const timer = setTimeout(() => child.kill('SIGKILL'), 20000);
  const code = await new Promise((resolve, reject) => { child.once('error', reject); child.once('close', resolve); });
  clearTimeout(timer);
  const result = stdout.split('\n').filter(Boolean).map(line => { try { return JSON.parse(line); } catch { return {}; } }).findLast(v => v.kind === 'lightpanda-scenario-summary');
  return { code, stdout, stderr, result, summary: existsSync(join(project, 'run/summary.json')) ? JSON.parse(await readFile(join(project, 'run/summary.json'), 'utf8')) : undefined };
}

test('one command executes real Scenario v3 includes with readable text evidence and no media', { skip: !native, timeout: 25000 }, async t => {
  const url = await fixture(t), path = await project();
  const run = await cli(path, url, ['--ffmpeg', '/does-not-exist']);
  assert.equal(run.code, 0, run.stderr + run.stdout);
  assert.equal(run.summary.status, 'passed');
  assert.equal(run.summary.cases[0].totalSteps, 4);
  assert.equal(run.summary.cases[0].passedSteps, 4);
  const files = await readdir(join(path, 'run/demo-save'));
  assert.equal(files.some(name => /\.(png|gif|mp4|webm)$/.test(name)), false);
  const ui = JSON.parse(await readFile(join(path, 'run/demo-save/observed-ui.json'), 'utf8'));
  assert.equal(ui.complete, false);
  assert.ok(ui.controls.some(control => control.text?.includes('saved')));
  const visibilityOnly = ui.controls.find(control => control.target.testId === 'name');
  assert.equal('enabled' in visibilityOnly, false);
  assert.equal('text' in visibilityOnly, false);
  assert.equal(ui.controls.some(control => 'value' in control), false);
  const viewer = await readFile(join(path, 'run/index.html'), 'utf8');
  assert.match(viewer, /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.doesNotMatch(viewer, /<img src=x|<script/);
  assert.ok(run.stdout.length < 8192);
  const rerun = await cli(path, url);
  assert.equal(rerun.code, 1);
  assert.equal(JSON.parse(await readFile(join(path, 'run/summary.json'), 'utf8')).status, 'passed');
});

test('a successful UI with unexpected API/JavaScript failures exits nonzero; declared negatives pass', { skip: !native, timeout: 25000 }, async t => {
  const url = await fixture(t, { apiStatus: 500, crash: true });
  const first = await cli(await project({ expectedStatus: 500 }), url);
  assert.equal(first.code, 1, first.stderr + first.stdout);
  assert.equal(first.summary.cases[0].passedSteps, 4);
  assert.match(JSON.stringify(first.result), /unexpected application crash/);
  const negativeUrl = await fixture(t, { apiStatus: 500 });
  const negative = await cli(await project({ expectedStatus: 500 }), negativeUrl);
  assert.equal(negative.code, 0, negative.stderr + negative.stdout);
  const unexpected = await cli(await project({ requestAssertion: false }), negativeUrl);
  assert.equal(unexpected.code, 1);
  assert.equal(unexpected.summary.status, 'failed');
  assert.equal(unexpected.summary.cases[0].passedSteps, 4);
  assert.match(JSON.stringify(unexpected.result), /HTTP 500/);
});

test('a scenario records its own actions and final state as GIF and checkpoint PNGs', { skip: !native || !media, timeout: 25000 }, async t => {
  const url = await fixture(t), path = await project();
  const run = await cli(path, url, ['--record', 'gif', '--screenshots', '--pace-ms', '100']);
  assert.equal(run.code, 0, run.stderr + run.stdout);
  const recording = join(path, 'run/demo-save/recording.gif');
  assert.equal((await readFile(recording)).subarray(0, 6).toString(), 'GIF89a');
  const info = spawnSync('ffprobe', ['-v', 'error', '-count_frames', '-show_streams', '-of', 'json', recording], { encoding: 'utf8' });
  assert.equal(info.status, 0, info.stderr);
  const stream = JSON.parse(info.stdout).streams[0];
  assert.equal(stream.width, 320);
  assert.equal(stream.height, 160);
  assert.ok(Number(stream.nb_read_frames) >= 2);
  const png = await readFile(join(path, 'run/demo-save/solution.png'));
  assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  const viewer = await readFile(join(path, 'run/index.html'), 'utf8');
  assert.match(viewer, /<img loading="lazy"[^>]+recording\.gif/);
  assert.match(viewer, /<img loading="lazy"[^>]+solution\.png/);
  const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', recording, '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1'], { maxBuffer: 8 * 1024 * 1024 });
  assert.equal(decoded.status, 0, decoded.stderr.toString());
  const last = decoded.stdout.subarray(-320 * 160 * 3);
  assert.deepEqual(last.subarray((150 * 320 + 310) * 3, (150 * 320 + 310) * 3 + 3), Buffer.from([0, 128, 0]));
});

test('failed assertions and encoder failures remain failures with durable reports', { skip: !native, timeout: 25000 }, async t => {
  const url = await fixture(t);
  const failed = await cli(await project({ expectedText: 'impossible confirmation' }), url);
  assert.equal(failed.code, 1);
  assert.equal(failed.summary.cases[0].status, 'failed');
  assert.ok(failed.summary.cases[0].steps.some(step => step.status === 'failed'));
  const brokenMedia = await cli(await project(), url, ['--record', 'gif', '--ffmpeg', '/does-not-exist', '--pace-ms', '0']);
  assert.equal(brokenMedia.code, 1);
  assert.equal(brokenMedia.summary.cases[0].passedSteps, 4);
  assert.match(JSON.stringify(brokenMedia.result), /recording|FFmpeg/);
});

test('an empty scenario selection cannot produce a green result', { skip: !native, timeout: 25000 }, async t => {
  const path = await project(), url = await fixture(t);
  await rm(join(path, 'save.scenario.json'));
  const run = await cli(path, url);
  assert.equal(run.code, 1);
  assert.equal(run.summary.status, 'failed');
  assert.match(run.result.error, /No Scenario|no .*matched/i);
});

test('preparation hooks are cancelled within the run deadline and leave a failed report', { skip: !native, timeout: 10000 }, async t => {
  const path = await project(), url = await fixture(t);
  await writeFile(join(path, 'prepare.mjs'), `export async function prepare({signal}) { signal.throwIfAborted(); await new Promise((resolve, reject) => signal.addEventListener('abort', () => reject(signal.reason), {once:true})); }`);
  const started = Date.now();
  const run = await cli(path, url, ['--prepare', './prepare.mjs', '--timeout-ms', '500']);
  assert.equal(run.code, 1, run.stderr + run.stdout);
  assert.equal(run.summary.status, 'failed');
  assert.match(run.result.error, /timed out/);
  assert.ok(Date.now() - started < 5000);
});

test('QA packaging includes the same scenario command with a verified checksum', { skip: !native, timeout: 15000 }, async t => {
  const output = join(directory, 'packaged');
  const result = spawnSync(process.execPath, [join(root, 'tools/build-qa.mjs'), '--skip-build', '--output', output], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr + result.stdout);
  const manifest = JSON.parse(await readFile(join(output, 'lightpanda-build.json'), 'utf8'));
  const source = await readFile(join(root, 'tools/scenario.mjs'));
  assert.deepEqual(await readFile(join(output, 'lightpanda-scenario.mjs')), source);
  assert.equal(manifest.files['lightpanda-scenario.mjs'], createHash('sha256').update(source).digest('hex'));
  assert.equal(spawnSync(process.execPath, [join(output, 'lightpanda-scenario.mjs'), '--help']).status, 0);
  const run = await cli(await project(), await fixture(t), ['--id', 'demo:save'], { script: join(output, 'lightpanda-scenario.mjs'), browser: null });
  assert.equal(run.code, 0, run.stderr + run.stdout);
  assert.equal(run.summary.status, 'passed');
});
