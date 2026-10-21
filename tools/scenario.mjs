// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import { existsSync, realpathSync } from 'node:fs';
import { mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const formats = ['mp4', 'webm', 'gif'];
const message = error => error instanceof Error ? error.message : String(error);
const escape = value => String(value ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const href = path => `./${path.split('/').map(encodeURIComponent).join('/')}`;

export function clean(value) {
  let text = String(value ?? '');
  for (const [name, secret] of Object.entries(process.env).filter(([name, value]) => name.startsWith('LP_') && value).sort((a, b) => b[1].length - a[1].length)) {
    text = text.replaceAll(secret, `$${name}`);
  }
  return text.replace(/https?:\/\/[^\s<>"']+/g, value => {
    try { const u = new URL(value); u.username = ''; u.password = ''; u.search = ''; u.hash = ''; return u.href; }
    catch { return '[invalid URL]'; }
  }).replace(/((?:authorization|password|secret|token|api[_-]?key)\s*[:=]\s*)[^\s,;]+/gi, '$1[redacted]')
    .replace(/Bearer\s+[^\s,;]+/gi, 'Bearer [redacted]').slice(0, 512);
}

function matchesPath(actual, wanted) {
  const parts = path => path.split(/[?#]/)[0].split('/').filter(Boolean);
  const a = parts(actual), b = parts(wanted);
  return a.length === b.length && b.every((part, i) => part.startsWith(':') || part === a[i]);
}

/** A passed UI assertion must not hide an unexpected application/API failure. */
export function assessReport(report, diagnostics = {}, { requireAssertions = true } = {}) {
  const issues = new Set();
  if (report.status !== 'passed') issues.add(clean(report.message ?? 'Scenario assertions failed'));
  const assertions = (report.steps ?? []).flatMap(step => step.assertions ?? []);
  if (requireAssertions && !assertions.length) issues.add('No assertions were executed');
  for (const step of report.steps ?? []) if (step.status === 'failed') issues.add(clean(`${step.stepId}: ${step.message ?? 'failed'}`));
  for (const error of [...(report.consoleErrors ?? []), ...(report.renderErrors ?? [])]) issues.add(clean(error));
  const expected = assertions.filter(a => a.status === 'passed' && a.assertion?.type === 'request-made' && a.assertion.request?.status >= 400 && a.assertion.request.count !== 0)
    .map(a => a.assertion.request);
  const allowed = request => expected.some(wanted => request.status === wanted.status && (!wanted.method || wanted.method === request.method) && matchesPath(request.path, wanted.path));
  for (const request of report.requests ?? []) {
    if (request.status >= 400 && !allowed(request)) issues.add(clean(`${request.method} ${request.path}: HTTP ${request.status}`));
  }
  for (const record of diagnostics.records ?? []) {
    if (['pageerror', 'browser-error', 'requestfailed'].includes(record.kind) || record.failure) issues.add(clean(record.message ?? record.failure ?? `Request failed: ${record.url}`));
    if (record.status >= 400 && !['script', 'stylesheet', 'image', 'font', 'media', 'manifest'].includes(record.resourceType)) {
      let path = record.path;
      try { path ??= new URL(record.url).pathname; } catch { /* Keep unknown failures visible. */ }
      if (!path || !allowed({ ...record, path })) issues.add(clean(`${record.method ?? 'HTTP'} ${path ?? record.url}: HTTP ${record.status}`));
    }
  }
  if (diagnostics.recordingError) issues.add(clean(diagnostics.recordingError));
  return { status: issues.size ? 'failed' : 'passed', issues: [...issues].slice(0, 8), issueCount: issues.size };
}

async function loadQa(root, qaRoot) {
  let req = createRequire(join(root, 'package.json'));
  let entry;
  try {
    if (qaRoot) {
      const studio = join(resolve(qaRoot), 'packages', 'qa-studio');
      entry = join(studio, 'dist', 'puppeteer', 'index.js');
      req = createRequire(join(studio, 'package.json'));
    } else entry = req.resolve('@app-studio/qa-studio/puppeteer');
    const qa = await import(pathToFileURL(entry).href);
    let puppeteer;
    try { puppeteer = req.resolve('puppeteer-core'); }
    catch { puppeteer = createRequire(entry).resolve('puppeteer-core'); }
    return { qa, puppeteer: (await import(pathToFileURL(puppeteer).href)).default };
  } catch (cause) {
    throw new Error('Scenario v3 needs @app-studio/qa-studio and puppeteer-core in the project, or --qa-root pointing to a built QA checkout.', { cause });
  }
}

async function json(path, optional = false) {
  try {
    if ((await stat(path)).size > 4 * 1024 * 1024) throw new Error(`Report exceeds 4 MiB: ${path}`);
    return JSON.parse(await readFile(path, 'utf8'));
  } catch (error) { if (optional && error.code === 'ENOENT') return undefined; throw error; }
}

function html(summary) {
  return `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; media-src 'self'; base-uri 'none'; form-action 'none'">
<title>Scenario ${escape(summary.status)}</title><style>body{font:16px/1.5 system-ui;margin:2rem auto;padding:0 1rem;max-width:65rem;color:#17212b;background:#fff}a{color:#1354a1}table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:.5rem;border-bottom:1px solid #ccd2d8}code{overflow-wrap:anywhere}small{color:#445}details,article{margin:1.5rem 0}img{max-width:100%;height:auto}video{max-width:100%}.failed{color:#a21b16}.passed{color:#176029}.recorded{color:#755000}</style>
<h1 class="${summary.status}">${escape(summary.status.toUpperCase())}</h1>
<p>${summary.cases.length} scenario(s). Target: <code>${escape(summary.baseUrl)}</code>.</p>
<p>Native CSS approximation; assertions determine behavior. Images are optional diagnostics.</p>
${summary.error ? `<p class="failed">${escape(summary.error)}</p>` : ''}
<p><a href="./summary.json">Machine-readable summary</a></p>
${summary.cases.map(c => `<article><h2>${escape(c.id)} — <span class="${c.status}">${c.status}</span></h2>
<p>${c.passedSteps}/${c.totalSteps} steps; ${c.assertions} assertions; ${c.durationMs ?? '?'} ms.</p>
${c.verification ? `<p>Verification: ${escape(c.verification)}</p>` : ''}
${c.issues.map(issue => `<p class="failed">${escape(issue)}</p>`).join('')}
${c.droppedRecords ? `<p>Diagnostic history lost ${c.droppedRecords} records; absence of other errors is unproven.</p>` : ''}
<p>${c.artifacts.map(path => `<a href="${href(path)}">${escape(path.split('/').at(-1))}</a>`).join(' · ')}</p>
${c.artifacts.filter(path => /\/(solution\.png|recording\.(gif|mp4|webm))$/.test(path)).map(path => `<details><summary>${escape(path.split('/').at(-1))}</summary>${/\.(mp4|webm)$/.test(path)
    ? `<video controls preload="none" aria-label="Scenario recording" src="${href(path)}"><a href="${href(path)}">Open recording</a></video>`
    : `<img loading="lazy" src="${href(path)}" alt="${escape(path.endsWith('.gif') ? 'Scenario recording' : 'Final scenario screenshot')}">`}</details>`).join('')}
<details><summary>Steps${c.stepsTruncated ? ' (first 200)' : ''}</summary><table><thead><tr><th>Step</th><th>Result</th><th>Checks</th></tr></thead><tbody>
${c.steps.map(step => `<tr><td>${escape(step.label)}</td><td>${escape(step.status)}</td><td>${step.checks.map(escape).join('<br>')}</td></tr>`).join('')}</tbody></table></details></article>`).join('')}
<p><small>Detailed QA reports and recordings can contain application data. Review them before sharing.</small></p></html>`;
}

export async function writeSummary(summary) {
  if (!summary.cases.length) summary.error ??= 'No scenario executed';
  summary.status = summary.error || summary.cases.some(c => c.status === 'failed') ? 'failed'
    : summary.cases.some(c => c.status === 'recorded') ? 'recorded' : 'passed';
  await writeFile(join(summary.output, 'summary.json'), JSON.stringify(summary, null, 2) + '\n');
  await writeFile(summary.report, html(summary));
  return summary;
}

/** Uses QA's original graph, preparation, driver, assertions and checkpoint contract. */
export async function runScenarios(options) {
  if (options.scenarios?.some(path => /\.m?js$/i.test(path))) {
    if (!options.scenarios.every(path => /\.m?js$/i.test(path))) throw new Error('Run saved JavaScript and Scenario v3 files in separate invocations');
    return (await import('./native-scenario.mjs')).runNativeScripts(options, { assessReport, clean, writeSummary });
  }
  const root = resolve(options.root ?? process.cwd());
  const baseUrl = new URL(options.url);
  if (!['http:', 'https:'].includes(baseUrl.protocol)) throw new Error('--url must use HTTP or HTTPS');
  if (!options.scenarios?.length) throw new Error('Provide at least one Scenario v3 file or glob');
  if (options.record !== undefined && !formats.includes(options.record)) throw new Error('--record must be mp4, webm or gif');
  const fps = Number(options.fps ?? 5), pace = Number(options.pace ?? (options.record ? 300 : 0));
  const timeoutMs = Number(options.timeoutMs ?? 120000);
  if (!Number.isFinite(fps) || fps < 1 || fps > 30) throw new Error('--fps must be between 1 and 30');
  if (!Number.isFinite(pace) || pace < 0 || pace > 10000) throw new Error('--pace-ms must be between 0 and 10000');
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 600000) throw new Error('--timeout-ms must be between 1 and 600000');
  const width = Number(options.width ?? 1280), height = Number(options.height ?? 720);
  if (![width, height].every(n => Number.isInteger(n) && n > 0 && n <= 8192)) throw new Error('Viewport dimensions must be integers between 1 and 8192');
  const { qa, puppeteer } = await loadQa(root, options.qaRoot);
  const hooks = options.prepare ? await import(pathToFileURL(resolve(root, options.prepare)).href) : {};
  const prepare = hooks.default?.prepare ?? hooks.prepare;
  const onSystemAction = hooks.default?.onSystemAction ?? hooks.onSystemAction;
  const output = resolve(root, options.output ?? join('.lp-cache', 'scenario-runs', `${new Date().toISOString().replace(/[:.]/g, '-')}-${process.pid}`));
  await mkdir(dirname(output), { recursive: true });
  await mkdir(output); // A rerun cannot inherit or overwrite an earlier verdict/media.
  const summary = { schemaVersion: 1, kind: 'lightpanda-scenario-summary', baseUrl: clean(baseUrl.href), status: 'failed', cases: [], output, report: join(output, 'index.html') };
  const observations = new Map();
  const abort = new AbortController();
  const cancel = () => abort.abort(options.signal?.reason ?? new Error('Scenario cancelled'));
  options.signal?.addEventListener('abort', cancel, { once: true });
  const timer = setTimeout(() => abort.abort(new Error(`Scenario run timed out after ${timeoutMs}ms`)), timeoutMs);
  let browser;
  try {
    options.signal?.throwIfAborted();
    const adjacent = join(dirname(fileURLToPath(import.meta.url)), 'lightpanda');
    browser = await qa.launchLightpanda({ connect: args => puppeteer.connect(args), executable: options.browser ?? (existsSync(adjacent) ? adjacent : undefined), viewport: { width, height }, timeoutMs: Math.min(timeoutMs, 30000) });
    abort.signal.throwIfAborted();
    const running = qa.runPuppeteerScenarioSuite({
      browser, baseUrl: baseUrl.href, rootDir: root, pattern: options.scenarios,
      subscenarios: options.subscenarios, forms: options.forms, outputDir: output,
      evidence: options.screenshots ? 'proof' : 'none', screenshots: false,
      diagnostics: { enabled: true, video: options.record ?? false, fps, maxDuration: timeoutMs / 1000, ...(options.ffmpeg ? { ffmpeg: options.ffmpeg } : {}) },
      async prepare(args) {
        const observed = new Map();
        observations.set(args.scenario.id, observed);
        const probe = args.driver.probe.bind(args.driver);
        args.driver.probe = async (...values) => {
          const result = await probe(...values);
          const key = JSON.stringify(values[0]);
          if (observed.size < 64 || observed.has(key)) observed.set(key, {
            target: values[0], visible: result?.visible ?? false,
            ...(values[3] === true && result ? { enabled: result.enabled, text: clean(result.text) } : {}),
          });
          return result;
        };
        if (pace) for (const action of ['navigate', 'reload', 'click', 'fill', 'select', 'press']) {
          const perform = args.driver[action]?.bind(args.driver);
          if (perform) args.driver[action] = async (...values) => { await perform(...values); await delay(pace, undefined, { signal: abort.signal }); };
        }
        const prepared = await prepare?.({ ...args, baseUrl: baseUrl.href, signal: abort.signal });
        return prepared?.world ?? prepared ?? { schemaVersion: 1, seed: {}, variables: {} };
      },
      ...(onSystemAction ? { onSystemAction: call => onSystemAction({ ...call, baseUrl: baseUrl.href, signal: abort.signal }) } : {}),
    });
    await new Promise((resolveRun, reject) => {
      const interrupted = () => reject(abort.signal.reason);
      abort.signal.addEventListener('abort', interrupted, { once: true });
      running.then(resolveRun, reject).finally(() => abort.signal.removeEventListener('abort', interrupted));
    });
  } catch (error) { summary.error = clean(message(error)); }
  finally {
    clearTimeout(timer);
    options.signal?.removeEventListener('abort', cancel);
    try { await browser?.close(); } catch (error) { summary.error ??= clean(message(error)); }
  }
  for (const entry of await readdir(output, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const directory = join(output, entry.name);
    const report = await json(join(directory, 'scenario-report.json'), true);
    if (!report) continue;
    const diagnostics = await json(join(directory, 'diagnostics.json'), true);
    const assessed = assessReport(report, diagnostics);
    const ui = observations.get(report.scenarioId);
    await writeFile(join(directory, 'observed-ui.json'), JSON.stringify({ source: 'last assertion probes', complete: false, limit: 64, controls: [...(ui?.values() ?? [])] }, null, 2) + '\n');
    const files = (await readdir(directory)).filter(name => /\.(json|png|mp4|webm|gif)$/.test(name));
    summary.cases.push({ id: report.scenarioId, ...assessed, durationMs: report.durationMs, passedSteps: report.steps.filter(step => step.status === 'passed').length,
      totalSteps: report.steps.length, assertions: report.steps.reduce((n, step) => n + step.assertions.length, 0), droppedRecords: diagnostics?.droppedRecords ?? 0,
      stepsTruncated: report.steps.length > 200, steps: report.steps.slice(0, 200).map(step => ({ label: clean(step.label), status: step.status, checks: step.assertions.map(a => clean(`${a.status}: ${a.message}`)) })),
      artifacts: files.map(name => `${entry.name}/${name}`),
    });
  }
  if (!summary.cases.length) summary.error ??= 'No Scenario v3 case executed';
  return writeSummary(summary);
}

async function main() {
  const { values, positionals } = parseArgs({ allowPositionals: true, options: {
    url: { type: 'string' }, root: { type: 'string' }, output: { type: 'string' },
    'qa-root': { type: 'string' }, browser: { type: 'string' }, prepare: { type: 'string' },
    subscenarios: { type: 'string', multiple: true }, forms: { type: 'string', multiple: true },
    id: { type: 'string' }, record: { type: 'string' }, screenshots: { type: 'boolean' }, fps: { type: 'string' },
    'expect-http-error': { type: 'string', multiple: true },
    'pace-ms': { type: 'string' }, 'timeout-ms': { type: 'string' }, ffmpeg: { type: 'string' },
    width: { type: 'string' }, height: { type: 'string' }, json: { type: 'boolean' }, help: { type: 'boolean' },
  } });
  if (values.help) {
    console.log('node tools/scenario.mjs <scenario.json|glob> --url http://localhost:3000\nnode tools/scenario.mjs <saved.js> [options]\n  [--id SCENARIO_ID] [--record gif|mp4|webm] [--screenshots] [--output NEW_DIR]\n  [--root PROJECT] [--qa-root QA_CHECKOUT] [--browser EXECUTABLE]\n  [--prepare MODULE] [--subscenarios GLOB] [--forms GLOB]\n  [--fps 5] [--pace-ms 300] [--timeout-ms 120000] [--width 1280 --height 720] [--ffmpeg ffmpeg] [--json]\n  Native scripts: [--expect-http-error STATUS] (repeatable).\nDefault: assertions and bounded text evidence; no screenshots or FFmpeg. QA_SCENARIO_ID/FEATURE/MODE are honored for Scenario v3.');
    return;
  }
  const stop = new AbortController();
  if (values.id !== undefined) {
    if (!values.id.trim()) throw new Error('--id must name a scenario');
    process.env.QA_SCENARIO_ID = values.id;
  }
  const interrupt = () => stop.abort(new Error('Scenario cancelled'));
  process.once('SIGINT', interrupt);
  process.once('SIGTERM', interrupt);
  try {
    const summary = await runScenarios({ ...values, scenarios: positionals, qaRoot: values['qa-root'], pace: values['pace-ms'], timeoutMs: values['timeout-ms'], expectedHttpErrors: values['expect-http-error'], signal: stop.signal });
    const compact = { kind: summary.kind, status: summary.status, cases: summary.cases.length, failed: summary.cases.filter(c => c.status === 'failed').map(c => ({ id: c.id, issues: c.issues })).slice(0, 5), ...(summary.error ? { error: summary.error } : {}), output: summary.output, report: summary.report };
    console.log(values.json ? JSON.stringify(compact) : `${summary.status.toUpperCase()}: ${summary.cases.length} scenario(s)\n${compact.failed.flatMap(c => c.issues.map(issue => `${c.id}: ${issue}`)).join('\n')}${summary.error ? `\n${summary.error}` : ''}\nReport: ${summary.report}`);
    process.exitCode = summary.status === 'failed' ? 1 : 0;
  } finally {
    process.removeListener('SIGINT', interrupt);
    process.removeListener('SIGTERM', interrupt);
  }
}

if (process.argv[1] && existsSync(process.argv[1]) && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main().catch(error => { console.error(clean(message(error))); process.exitCode = 1; });
}
