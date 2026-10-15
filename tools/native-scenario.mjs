// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

async function execute(binary, args, { cwd, timeoutMs, signal, clean, trace }) {
  if (signal?.aborted) return { code: null, error: clean(message(signal.reason)), stdout: '', stderr: '' };
  const child = spawn(binary, args, { cwd, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, LIGHTPANDA_DISABLE_TELEMETRY: 'true', LIGHTPANDA_DISABLE_CORE_DUMP: 'true' } });
  let stdout = '', stderr = '', error, kill;
  child.stdout.on('data', bytes => { stdout = (stdout + bytes).slice(-16384); });
  child.stderr.on('data', bytes => { stderr = (stderr + bytes).slice(-16384); });
  child.once('error', value => { error = value; });
  const stop = reason => {
    error ??= reason;
    child.kill('SIGTERM');
    kill ??= setTimeout(() => child.kill('SIGKILL'), 1000);
  };
  const cancel = () => stop(signal.reason ?? new Error('Native script cancelled'));
  signal?.addEventListener('abort', cancel, { once: true });
  const timeout = setTimeout(() => stop(new Error(`Native script timed out after ${timeoutMs}ms`)), timeoutMs);
  const budget = setInterval(() => {
    stat(trace).then(file => { if (file.size > 4 * 1024 * 1024) stop(new Error('Native trace exceeds 4 MiB; script stopped to bound evidence')); }).catch(() => {});
  }, 100);
  const code = await new Promise(resolve => child.once('close', resolve));
  clearTimeout(timeout); clearTimeout(kill); clearInterval(budget);
  signal?.removeEventListener('abort', cancel);
  return { code, error: error ? clean(error.message) : undefined, stdout, stderr };
}

/** Execute original --save files in their native V8 runtime, without source rewriting. */
export async function runNativeScripts(options, { assessReport, clean, writeSummary }) {
  if (options.prepare || options.forms?.length || options.subscenarios?.length) throw new Error('--prepare/--forms/--subscenarios apply to Scenario v3; saved scripts retain their own setup');
  const root = resolve(options.root ?? process.cwd());
  if (options.url && !['http:', 'https:'].includes(new URL(options.url).protocol)) throw new Error('--url must use HTTP or HTTPS');
  const fps = Number(options.fps ?? 5), timeoutMs = Number(options.timeoutMs ?? 120000);
  const width = Number(options.width ?? 1280), height = Number(options.height ?? 720);
  if (!Number.isFinite(fps) || fps < 1 || fps > 30) throw new Error('--fps must be between 1 and 30');
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 600000) throw new Error('--timeout-ms must be between 1 and 600000');
  if (![width, height].every(n => Number.isInteger(n) && n > 0 && n <= 8192)) throw new Error('Viewport dimensions must be integers between 1 and 8192');
  if (options.record !== undefined && !['gif', 'mp4', 'webm'].includes(options.record)) throw new Error('--record must be mp4, webm or gif');
  const expected = new Set((options.expectedHttpErrors ?? []).map(Number));
  if ([...expected].some(status => !Number.isInteger(status) || status < 400 || status > 599)) throw new Error('--expect-http-error must be an HTTP status between 400 and 599');
  const adjacent = join(dirname(fileURLToPath(import.meta.url)), 'lightpanda');
  const binary = resolve(options.browser ?? (existsSync(adjacent) ? adjacent : join(dirname(fileURLToPath(import.meta.url)), '../zig-out/bin/lightpanda')));
  const output = resolve(root, options.output ?? join('.lp-cache', 'scenario-runs', `${new Date().toISOString().replace(/[:.]/g, '-')}-${process.pid}`));
  await mkdir(dirname(output), { recursive: true }); await mkdir(output);
  const summary = { schemaVersion: 1, kind: 'lightpanda-scenario-summary', baseUrl: options.url ? clean(options.url) : 'URLs declared by the saved script', status: 'failed', cases: [], output, report: join(output, 'index.html') };
  const scripts = options.scenarios.map(path => resolve(root, path)).filter(path => !options.id || options.id === basename(path) || options.id === relative(root, path));
  for (const [index, script] of scripts.entries()) {
    const id = relative(root, script);
    const name = `${index + 1}-${basename(script).replace(/[^A-Za-z0-9._-]/g, '-')}`;
    const directory = join(output, name), frames = join(directory, 'frames'), trace = join(directory, 'trace.jsonl');
    await mkdir(directory);
    const start = Date.now();
    const result = await execute(binary, ['agent', script, '--no-llm', '--trace', trace, '--viewport-width', String(width), '--viewport-height', String(height), '--load-resources', 'stylesheet', ...(options.url ? ['--url', options.url] : []), ...(options.record || options.screenshots ? ['--capture-dir', frames] : []), ...(options.screenshots && !options.record ? ['--capture-final-only'] : [])], { cwd: root, timeoutMs, signal: options.signal, clean, trace });
    let records = [], traceError;
    try {
      if ((await stat(trace)).size > 4 * 1024 * 1024) throw new Error('Native trace exceeds 4 MiB; inspect trace.jsonl');
      records = (await readFile(trace, 'utf8')).split('\n').filter(Boolean).map(line => JSON.parse(line));
    } catch (error) { traceError = clean(error.message); }
    const tools = records.filter(record => record.type === 'tool');
    const browser = records.findLast(record => record.type === 'browser');
    const events = browser?.diagnostics?.events ?? tools.flatMap(tool => tool.diagnostics?.events ?? []);
    const report = { scenarioId: id, status: result.code === 0 && !result.error && !traceError && tools.length ? 'passed' : 'failed',
      message: result.error ?? traceError ?? (result.code !== 0 ? clean(result.stderr.slice(-2048)) || `Native script exited with ${result.code}` : tools.length ? undefined : 'No browser operation executed'),
      steps: tools.map(tool => ({ stepId: `tool-${tool.step}`, label: clean(`${tool.name}${tool.args?.selector ? ` ${tool.args.selector}` : ''}`), status: tool.error ? 'failed' : 'passed', message: tool.errorMessage, assertions: tool.verification?.status === 'verified' ? [{ status: 'passed', assertion: { type: 'native-predicate' }, message: 'Requested predicate verified' }] : [] })),
      requests: events.filter(e => e.kind === 'network' && e.status >= 400 && !expected.has(e.status)).map(e => ({ method: e.method, path: e.url, status: e.status })),
      consoleErrors: events.filter(e => e.kind === 'console' && e.level === 'error').map(e => e.message),
      renderErrors: events.filter(e => ['exception', 'rejection', 'application'].includes(e.kind) && e.level === 'error').map(e => e.message),
    };
    const assessed = assessReport(report, {}, { requireAssertions: false });
    if (browser?.diagnostics?.hasMore) assessed.issues.push('Diagnostic budget exceeded; inspect trace.jsonl before claiming verification');
    for (const event of events) if (event.kind === 'network' && !event.status && event.level === 'error') assessed.issues.push(clean(event.message));
    for (const record of records) if (record.capture?.err || record.capture?.truncated) assessed.issues.push(record.capture.truncated ? 'Native checkpoint capture limit reached (128); media is incomplete' : `Native capture failed: ${record.capture.err}`);
    const captured = records.filter(record => record.capture?.path).length;
    if (options.screenshots && !captured) assessed.issues.push('No final page was available for the requested screenshot');
    let recording;
    if (options.record) {
      try {
        const filename = existsSync(join(dirname(fileURLToPath(import.meta.url)), 'lightpanda-capture.mjs')) ? './lightpanda-capture.mjs' : './capture.mjs';
        const { encodeFrames } = await import(new URL(filename, import.meta.url).href);
        recording = await encodeFrames({ directory: frames, count: captured, path: join(directory, `recording.${options.record}`), fps, ffmpeg: options.ffmpeg, signal: options.signal });
      } catch (error) { assessed.issues.push(clean(message(error))); }
    }
    if (options.screenshots && captured) await copyFile(join(frames, `${String(captured).padStart(6, '0')}.png`), join(directory, 'solution.png'));
    const assertions = report.steps.reduce((n, step) => n + step.assertions.length, 0);
    const issues = [...new Set(assessed.issues)];
    const status = assessed.status === 'failed' || issues.length ? 'failed' : assertions ? 'passed' : 'recorded';
    let snapshot;
    try { if (browser?.snapshot) snapshot = JSON.parse(browser.snapshot); } catch { /* Raw trace remains available. */ }
    await writeFile(join(directory, 'observed-ui.json'), JSON.stringify({ source: 'native semantic snapshot', ...(snapshot ?? { complete: false, unavailable: true }) }, null, 2) + '\n');
    await writeFile(join(directory, 'script-report.json'), JSON.stringify({ ...report, executionStatus: report.status, status, issues, expectedHttpErrors: [...expected], recording, diagnostics: browser?.diagnostics, scriptExitCode: result.code }, null, 2) + '\n');
    await writeFile(join(directory, 'process-output.txt'), clean(result.stdout) + '\n' + clean(result.stderr) + '\n');
    summary.cases.push({ id: clean(id), status, issues: issues.slice(0, 8), issueCount: Math.max(assessed.issueCount, issues.length), durationMs: Date.now() - start,
      passedSteps: report.steps.filter(step => step.status === 'passed').length, totalSteps: tools.length, assertions, verification: assertions ? 'native predicates verified' : report.status === 'passed' ? 'script completed; application outcome not asserted' : 'script did not complete; outcome unverified',
      droppedRecords: browser?.diagnostics?.droppedTotal ?? 0, stepsTruncated: tools.length > 200,
      steps: report.steps.slice(0, 200).map((step, i) => ({ label: step.label, status: step.status, checks: [clean(step.message ?? tools[i].verification?.status ?? 'dispatched')] })),
      artifacts: (await readdir(directory)).filter(path => /\.(json|jsonl|txt|png|mp4|webm|gif)$/.test(path)).map(path => `${name}/${path}`),
    });
    if (status === 'failed') break;
  }
  return writeSummary(summary);
}

const message = error => error instanceof Error ? error.message : String(error);
