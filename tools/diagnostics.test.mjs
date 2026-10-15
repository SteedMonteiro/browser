import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { resolve } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';

const binary = resolve(process.env.LP_TEST_BINARY ?? 'zig-out/bin/lightpanda');
const available = existsSync(binary);
const page = `<!doctype html><title>Observed application</title>
<button id="save" onclick="document.querySelector('#status').textContent='saved'">Save</button>
<button id="api" onclick="fetch('/api/save').then(r=>window.apiStatus=r.status)">API</button>
<p id="status">pending</p>`;

async function freePort() {
  const server = net.createServer();
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const port = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return port;
}

async function fixture(t) {
  const server = http.createServer((req, res) => {
    if (req.url === '/api/save') {
      res.writeHead(500, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ reason: 'save failed', token: 'never-expose-this-token' }));
    } else {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end(page);
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  return `http://127.0.0.1:${server.address().port}/`;
}

function launch(t, args, native = false) {
  const child = spawn(binary, args, options());
  let logs = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', data => { logs = (logs + data).slice(-16384); });
  t.after(async () => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    if (native) child.stdin.write('/quit\n'); else child.kill('SIGTERM');
    for (let i = 0; i < 50 && child.exitCode === null && child.signalCode === null; i++) await delay(100);
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  });
  return { child, logs: () => logs };
}

function payload(result) { return result.structuredContent?.text ?? result.content[0].text; }

function options() {
  return { stdio: ['pipe', 'pipe', 'pipe'], env: { ...process.env, TERM: 'xterm', LIGHTPANDA_DISABLE_CORE_DUMP: 'true', LIGHTPANDA_DISABLE_TELEMETRY: 'true', LP_TEST_SECRET: 'diagnostic-private-value' } };
}

function client(endpoint, sessionId) {
  return {
    get sessionId() { return sessionId; },
    async rpc(method, params = {}) {
      const response = await fetch(endpoint, {
        method: 'POST', headers: { 'content-type': 'application/json', ...(sessionId && { 'Mcp-Session-Id': sessionId }) },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }), signal: AbortSignal.timeout(5000),
      });
      assert.equal(response.status, 200);
      sessionId = response.headers.get('mcp-session-id') ?? sessionId;
      const result = await response.json();
      assert.equal(result.error, undefined, JSON.stringify(result.error));
      return result.result;
    },
    async tool(name, args = {}) { return this.rpc('tools/call', { name, arguments: args }); },
    async events(since) {
      const response = await fetch(endpoint, { headers: { accept: 'text/event-stream', 'Mcp-Session-Id': sessionId, ...(since !== undefined && { 'Last-Event-ID': String(since) }) }, signal: AbortSignal.timeout(5000) });
      assert.equal(response.status, 200);
      assert.match(response.headers.get('content-type'), /text\/event-stream/);
      return response.text();
    },
  };
}

async function ready(c, process) {
  for (let i = 0; i < 100; i++) {
    try { await c.rpc('initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'diagnostic-test', version: '1' } }); return; }
    catch (error) {
      if (process.child.exitCode !== null || process.child.signalCode !== null) throw new Error(`Browser exited: ${process.logs()}`, { cause: error });
      await delay(100);
    }
  }
  throw new Error(`MCP did not become ready: ${process.logs()}`);
}

test('diagnostics HTTP: shared observation, API failures, redaction, resumable notifications and closure', { skip: !available, timeout: 30000 }, async t => {
  const url = await fixture(t);
  const port = await freePort();
  const process = launch(t, ['mcp', '--port', String(port), '--log-level', 'warn']);
  const endpoint = `http://127.0.0.1:${port}/mcp`;
  const controller = client(endpoint);
  await ready(controller, process);
  const navigation = await controller.tool('goto', { url });
  assert.equal(navigation.structuredContent.httpStatus, 200);
  const click = await controller.tool('click', { selector: '#save', expect: "document.querySelector('#status').textContent==='saved'" });
  assert.equal(click.structuredContent.verification.status, 'verified');
  await controller.tool('click', { selector: '#api' });
  const verified = await controller.tool('verify', { script: 'window.apiStatus===500', timeout: 2000 });
  assert.equal(verified.isError, false);
  const issues = await controller.tool('diagnostics', { kind: 'network', minLevel: 'error', includeBodies: true });
  const data = JSON.parse(issues.content[0].text);
  assert.equal(data.events.at(-1).status, 500);
  assert.match(data.events.at(-1).body, /save failed/);
  assert.doesNotMatch(JSON.stringify(issues), /never-expose-this-token/);
  await controller.tool('evaluate', { script: "console.error('$LP_TEST_SECRET'); 'ok'" });
  const safe = await controller.tool('diagnostics', { minLevel: 'error' });
  assert.doesNotMatch(JSON.stringify(safe), /diagnostic-private-value/);

  const observed = await controller.tool('session_observe', { id: controller.sessionId });
  const observerId = observed.content[0].text.match(/^observer (\S+);/)[1];
  const observer = client(endpoint, observerId);
  assert.equal(payload(await observer.tool('getUrl')), url);
  assert.equal((await observer.tool('click', { selector: '#save' })).isError, true);
  assert.equal((await observer.tool('save', { path: 'observer-forbidden.js', script: 'bad' })).isError, true);
  const tools = await observer.rpc('tools/list');
  assert.equal(tools.tools.some(t => t.name === 'click' || t.name === 'save'), false);
  await observer.rpc('logging/setLevel', { level: 'error' });
  await controller.tool('reportDiagnostic', { message: 'backend incident', level: 'error' });
  const stream = await observer.events();
  assert.match(stream, /notifications\/message/);
  assert.match(stream, /backend incident/);
  assert.match(stream, /client-reported/);
  const cursor = [...stream.matchAll(/^id: (\d+)/gm)].at(-1)[1];
  assert.doesNotMatch(await observer.events(cursor), /backend incident/);

  assert.equal((await fetch(endpoint, { method: 'POST', headers: { origin: 'https://untrusted.test', 'content-type': 'application/json' }, body: '{}' })).status, 403);
  assert.equal((await fetch(endpoint, { headers: { 'Mcp-Session-Id': observerId, 'Last-Event-ID': 'invalid' } })).status, 400);
  await fetch(endpoint, { method: 'DELETE', headers: { 'Mcp-Session-Id': controller.sessionId } });
  assert.equal((await fetch(endpoint, { headers: { 'Mcp-Session-Id': controller.sessionId } })).status, 404);
  assert.equal((await fetch(endpoint, { headers: { 'Mcp-Session-Id': observerId } })).status, 404);
});

test('native agent observer reads the running REPL session without acquiring control', { skip: !available || process.platform === 'win32', timeout: 30000 }, async t => {
  const url = await fixture(t);
  const port = await freePort();
  const process = launch(t, ['agent', '--no-llm', '--observe-port', String(port), '--url', url], true);
  const observer = client(`http://127.0.0.1:${port}/mcp`);
  await ready(observer, process);
  assert.equal(payload(await observer.tool('getUrl')), url);
  assert.equal((await observer.tool('click', { selector: '#save' })).isError, true);
  process.child.stdin.write('/click selector=#save\n');
  let saved = false;
  for (let i = 0; i < 30 && !saved; i++) {
    const snapshot = await observer.tool('snapshot');
    saved = JSON.parse(snapshot.content[0].text).tree.includes("'saved'");
    if (!saved) await delay(100);
  }
  assert.equal(saved, true, 'the observed page must reflect the native controller action');
  process.child.stdin.write('/evaluate script=\'\'\'throw new Error("REPL diagnostic failure")\'\'\'\n');
  let errorSeen = false;
  for (let i = 0; i < 30 && !errorSeen; i++) {
    const diagnostics = await observer.tool('diagnostics', { kind: 'exception' });
    errorSeen = JSON.parse(diagnostics.content[0].text).events.some(e => e.message.includes('REPL diagnostic failure'));
    if (!errorSeen) await delay(100);
  }
  assert.equal(errorSeen, true, 'an observer must receive failures from direct REPL JavaScript');
});
