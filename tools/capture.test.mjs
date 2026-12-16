// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {performance} from 'node:perf_hooks';
import { spawnSync } from 'node:child_process';
import { mkdtemp, readdir, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { encodeFrames, recordVideo, screenshot } from './capture.mjs';

for (const mode of ['stdin', 'eval', 'file']) test(`capture module imports from Node ${mode} without running CLI`, async () => {
  await temporary(async dir => {
    const source = `const module = await import(${JSON.stringify(new URL('./capture.mjs', import.meta.url).href)}); if (typeof module.encodeFrames !== 'function' || typeof module.recordVideo !== 'function') throw Error('Missing capture exports'); console.log('import-only');`;
    const file = join(dir, 'import.mjs');
    if (mode === 'file') await writeFile(file, source);
    const args = mode === 'file' ? [file] : mode === 'eval' ? ['--input-type=module', '--eval', source] : ['--input-type=module', '-'];
    const result = spawnSync(process.execPath, args, { encoding: 'utf8', input: mode === 'stdin' ? source : undefined });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, '');
    assert.equal(result.stdout, 'import-only\n');
  });
});

test('capture CLI help is unchanged through a symlink', async () => {
  await temporary(async dir => {
    const target = fileURLToPath(new URL('./capture.mjs', import.meta.url)), alias = join(dir, 'capture-alias.mjs');
    await symlink(target, alias);
    const direct = spawnSync(process.execPath, [target, '--help'], { encoding: 'utf8' });
    const linked = spawnSync(process.execPath, [alias, '--help'], { encoding: 'utf8' });
    assert.equal(direct.status, 0, direct.stderr);
    assert.match(direct.stdout, /--screenshot page.png/);
    assert.equal(linked.status, 0, linked.stderr);
    assert.equal(linked.stdout, direct.stdout);
    assert.equal(linked.stderr, direct.stderr);
  });
});

const available = spawnSync('ffmpeg', ['-version']).status === 0 && spawnSync('ffprobe', ['-version']).status === 0;
function png(color, size = '34x26') {
  const result = spawnSync('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', `color=c=${color}:s=${size},format=rgb24,pad=${size.replace('x', ':')}`, '-frames:v', '1', '-f', 'image2pipe', '-vcodec', 'png', 'pipe:1']);
  assert.equal(result.status, 0, result.stderr.toString());
  return result.stdout;
}
// Declared CDP double: same-session events and explicit setup, not native browser proof.
function session(image, {url = 'https://capture.fixture.test/', readyState = 'complete'} = {}) {
  const cdp = new EventEmitter();
  cdp.send = async (method, params) => {
    if (method === 'Page.enable' || method === 'Page.setLifecycleEventsEnabled') return {};
    if (method === 'Page.getFrameTree') return {frameTree:{frame:{id:'main',loaderId:'loader-1',url}}};
    if (method === 'Runtime.evaluate') {
      assert.equal(params.expression, 'document.readyState');
      return {result:{value:readyState}};
    }
    assert.equal(method, 'Page.captureScreenshot');
    assert.equal(params.format, 'png');
    return typeof image === 'function' ? image() : {data:image.toString('base64')};
  };
  return cdp;
}
async function temporary(run) {
  const dir = await mkdtemp(join(tmpdir(), 'lightpanda-capture-test-'));
  try { await run(dir); } finally { await rm(dir, { recursive: true, force: true }); }
}
function probe(path) {
  const result = spawnSync('ffprobe', ['-v', 'error', '-count_frames', '-show_streams', '-show_format', '-of', 'json', path]);
  assert.equal(result.status, 0, result.stderr.toString());
  return JSON.parse(result.stdout);
}

test('screenshots save PNGs and preserve existing files', { skip: !available }, async () => {
  await temporary(async dir => {
    const image = png('red');
    const path = join(dir, 'nested', 'page.png');
    await screenshot(session(image), { path });
    assert.deepEqual(await readFile(path), image);
    await assert.rejects(screenshot(session(png('blue')), { path }), { code: 'EEXIST' });
    assert.deepEqual(await readFile(path), image);
  });
});

test('MP4 keeps wall-clock duration under slow captures and contains changing frames', { skip: !available }, async () => {
  await temporary(async dir => {
    const red = png('red'), blue = png('blue');
    let active = 0, peak = 0, calls = 0;
    const cdp = session(async () => {
      peak = Math.max(peak, ++active);
      const image = calls++ === 0 ? red : blue;
      await delay(160);
      active--;
      return { data: image.toString('base64') };
    });
    const path = join(dir, 'page.mp4');
    const result = await recordVideo(cdp, { path, fps: 10, duration: 0.5 });
    assert.equal(peak, 1);
    assert.equal(result.frames, 6);
    assert.equal(result.duration, 0.6);
    const info = probe(path);
    assert.equal(info.streams[0].nb_read_frames, '6');
    assert.equal(Number(info.format.duration), 0.6);
    assert.equal(info.streams[0].codec_name, 'h264');
    const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', path, '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
    assert.equal(decoded.status, 0, decoded.stderr.toString());
    const bytes = result.width * result.height * 3;
    assert.ok(decoded.stdout[0] > 200 && decoded.stdout[2] < 30);
    assert.ok(decoded.stdout[4 * bytes + 2] > 200 && decoded.stdout[4 * bytes] < 30);
    assert.deepEqual(await readdir(dir), ['page.mp4']);
  });
});

test('WebM finalizes on abort and preserves an existing destination', { skip: !available }, async () => {
  await temporary(async dir => {
    const image = png('green');
    const stop = new AbortController();
    let calls = 0;
    const cdp = session(async () => {
      if (++calls === 3) stop.abort();
      return { data: image.toString('base64') };
    });
    const path = join(dir, 'page.webm');
    const result = await recordVideo(cdp, { path, fps: 10, duration: 5, signal: stop.signal });
    assert.ok(result.frames >= 1 && result.frames < 50);
    assert.equal(probe(path).streams[0].codec_name, 'vp9');
    const original = await readFile(path);
    await assert.rejects(recordVideo(session(image), { path, fps: 10, duration: 0.1 }), { code: 'EEXIST' });
    assert.deepEqual(await readFile(path), original);
    assert.deepEqual(await readdir(dir), ['page.webm']);
  });
});

test('GIF preserves colors, dimensions and timing, loops and finalizes on abort', { skip: !available }, async () => {
  await temporary(async dir => {
    const red = png('red', '35x27'), blue = png('blue', '35x27');
    let calls = 0;
    const cdp = session(async () => {
      const image = calls++ === 0 ? red : blue;
      await delay(160);
      return { data: image.toString('base64') };
    });
    const path = join(dir, 'page.gif');
    const result = await recordVideo(cdp, { path, fps: 10, duration: 0.5 });
    const data = await readFile(path);
    assert.equal(data.subarray(0, 6).toString(), 'GIF89a');
    const loop = data.indexOf('NETSCAPE2.0');
    assert.ok(loop >= 0);
    assert.deepEqual(data.subarray(loop + 11, loop + 16), Buffer.from([3, 1, 0, 0, 0]));
    const info = probe(path);
    assert.equal(info.streams[0].codec_name, 'gif');
    assert.equal(info.streams[0].width, 35);
    assert.equal(info.streams[0].height, 27);
    assert.equal(info.streams[0].nb_read_frames, '6');
    assert.equal(Number(info.format.duration), result.duration);
    const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', path, '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
    assert.equal(decoded.status, 0, decoded.stderr.toString());
    const bytes = result.width * result.height * 3;
    assert.ok(decoded.stdout[0] > 200 && decoded.stdout[2] < 30);
    assert.ok(decoded.stdout[4 * bytes + 2] > 200 && decoded.stdout[4 * bytes] < 30);
    await assert.rejects(recordVideo(session(red), { path, fps: 10, duration: 0.1 }), { code: 'EEXIST' });
    assert.deepEqual(await readFile(path), data);

    const stop = new AbortController();
    let samples = 0;
    const aborted = session(async () => {
      if (++samples === 3) stop.abort();
      return { data: red.toString('base64') };
    });
    const stoppedPath = join(dir, 'stopped.gif');
    const stopped = await recordVideo(aborted, { path: stoppedPath, duration: 5, signal: stop.signal });
    assert.ok(stopped.frames > 0 && stopped.frames < 50);
    assert.equal(probe(stoppedPath).streams[0].nb_read_frames, String(stopped.frames));
    assert.deepEqual((await readdir(dir)).sort(), ['page.gif', 'stopped.gif']);
  });
});

test('abort between sampling ticks captures the final page state once', { skip: !available }, async () => {
  await temporary(async dir => {
    const red = png('red'), blue = png('blue');
    const stop = new AbortController();
    let calls = 0;
    const cdp = session(async () => {
      if (++calls === 1) {
        setTimeout(() => stop.abort(), 50);
        return { data: red.toString('base64') };
      }
      return { data: blue.toString('base64') };
    });
    const path = join(dir, 'final.gif');
    const result = await recordVideo(cdp, { path, fps: 1, duration: 60, signal: stop.signal });
    assert.equal(calls, 2);
    assert.equal(result.frames, 2);
    assert.equal(probe(path).streams[0].nb_read_frames, '2');
    const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', path, '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
    assert.equal(decoded.status, 0, decoded.stderr.toString());
    const bytes = result.width * result.height * 3;
    assert.ok(decoded.stdout[0] > 200 && decoded.stdout[2] < 30);
    assert.ok(decoded.stdout[bytes + 2] > 200 && decoded.stdout[bytes] < 30);
    assert.deepEqual(await readdir(dir), ['final.gif']);
  });
});

test('GIF preserves subtle solid UI backgrounds without dithering', { skip: !available }, async () => {
  await temporary(async dir => {
    const fixture = spawnSync('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i',
      'testsrc2=s=64x48,format=rgb24,drawbox=x=0:y=0:w=32:h=24:color=0xfafafa:t=fill,drawbox=x=32:y=0:w=32:h=24:color=white:t=fill',
      '-frames:v', '1', '-f', 'image2pipe', '-vcodec', 'png', 'pipe:1']);
    assert.equal(fixture.status, 0, fixture.stderr.toString());
    const path = join(dir, 'surfaces.gif');
    await recordVideo(session(fixture.stdout), { path, duration: 0.1 });
    const decoded = spawnSync('ffmpeg', ['-v', 'error', '-i', path, '-frames:v', '1', '-f', 'rawvideo', '-pix_fmt', 'rgb24', 'pipe:1']);
    assert.equal(decoded.status, 0, decoded.stderr.toString());
    for (let y = 2; y < 22; y++) {
      for (let x = 2; x < 62; x++) {
        const offset = (y * 64 + x) * 3;
        assert.deepEqual(decoded.stdout.subarray(offset, offset + 3), Buffer.alloc(3, x < 32 ? 250 : 255));
      }
    }
  });
});

test('capture/encoder failures leave no video or temporary files', { skip: !available }, async () => {
  await temporary(async dir => {
    const image = png('red');
    const path = join(dir, 'page.mp4');
    await assert.rejects(recordVideo(session(image), { path, ffmpeg: join(dir, 'missing-ffmpeg') }), /Cannot start FFmpeg/);
    let calls = 0;
    const cdp = session(async () => {
      if (++calls > 1) throw new Error('page closed');
      return { data: image.toString('base64') };
    });
    await assert.rejects(recordVideo(cdp, { path }), /page closed/);
    assert.deepEqual(await readdir(dir), []);
  });
});

test('odd viewport dimensions encode successfully; a resize aborts cleanly', { skip: !available }, async () => {
  await temporary(async dir => {
    const first = png('red', '35x27');
    const path = join(dir, 'page.mp4');
    const result = await recordVideo(session(first), { path, fps: 10, duration: 0.1 });
    assert.equal(result.width, 35);
    assert.equal(result.height, 27);
    const info = probe(path).streams[0];
    assert.equal(info.width, 36);
    assert.equal(info.height, 28);
    const resized = png('red', '40x30');
    let calls = 0;
    const cdp = session(async () => ({ data: (++calls === 1 ? first : resized).toString('base64') }));
    await assert.rejects(recordVideo(cdp, { path: join(dir, 'resized.mp4'), duration: 1 }), /viewport size changed/);
    assert.deepEqual(await readdir(dir), ['page.mp4']);
  });
});

test('invalid recording options fail before capturing', async () => {
  const cdp = { send() { assert.fail('must validate before sending CDP commands'); } };
  await assert.rejects(recordVideo(cdp, { path: 'a.mp4', fps: 0 }), /fps/);
  await assert.rejects(recordVideo(cdp, { path: 'a.mp4', duration: Infinity }), /duration/);
  await assert.rejects(recordVideo(cdp, { path: 'a.avi' }), /mp4, .webm or .gif/);
});

test('checkpoint clips preserve all frames, odd dimensions and existing destinations', { skip: !available }, async () => {
  await temporary(async dir => {
    await writeFile(join(dir, '000001.png'), png('red', '35x27'));
    await writeFile(join(dir, '000002.png'), png('blue', '35x27'));
    const path = join(dir, 'checkpoints.gif');
    const result = await encodeFrames({ directory: dir, count: 2, path, fps: 5 });
    assert.equal(result.mode, 'tool-checkpoints');
    assert.equal(result.duration, 0.4);
    const info = probe(path).streams[0];
    assert.equal(info.nb_read_frames, '2');
    assert.equal(info.width, 35); assert.equal(info.height, 27);
    const original = await readFile(path);
    await assert.rejects(encodeFrames({ directory: dir, count: 2, path }), { code: 'EEXIST' });
    assert.deepEqual(await readFile(path), original);
    await assert.rejects(encodeFrames({ directory: dir, count: 3, path: join(dir, 'missing.mp4') }), { code: 'ENOENT' });
    await assert.rejects(encodeFrames({ directory: dir, count: 2, path: join(dir, 'failed.mp4'), ffmpeg: '/missing/ffmpeg' }), /Cannot start FFmpeg/);
    for (const format of ['mp4', 'webm']) {
      const video = join(dir, `checkpoints.${format}`);
      await encodeFrames({ directory: dir, count: 2, path: video });
      const stream = probe(video).streams[0];
      assert.equal(stream.nb_read_frames, '2');
      assert.equal(stream.width, 36); assert.equal(stream.height, 28);
    }
    await writeFile(join(dir, '000002.png'), png('blue', '40x30'));
    await assert.rejects(encodeFrames({ directory: dir, count: 2, path: join(dir, 'resized.mp4') }), /viewport size changed/);
    assert.deepEqual((await readdir(dir)).sort(), ['000001.png', '000002.png', 'checkpoints.gif', 'checkpoints.mp4', 'checkpoints.webm']);
  });
});


const flushSetup = async () => {for(let n=0;n<12;n++) await Promise.resolve();};
function accelerateCaptureBounds(t, budgets) {
  const original = globalThis.setTimeout;
  t.mock.method(globalThis, 'setTimeout', (callback, ms, ...args) => {
    budgets.push(ms);
    return original(callback, ms >= 29000 || ms === 3000 ? 5 : ms, ...args);
  });
}

test('initial blank/replayed/foreign milestones never rearm the absolute deadline and listeners are removed', async t => {
  await temporary(async dir => {
    let now=0, captures=0;
    t.mock.method(performance, 'now', () => now);
    t.mock.timers.enable({apis:['setTimeout']});
    const cdp=session(async()=>{captures++;return new Promise(()=>{});},{url:'about:blank',readyState:'complete'});
    const pending=recordVideo(cdp,{path:join(dir,'never.mp4')});pending.catch(()=>{});
    await flushSetup(); assert.equal(captures,1);
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-1'});
    cdp.emit('Page.frameNavigated',{frame:{id:'child',parentId:'main',loaderId:'child-loader',url:'https://child.test/'}});
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'child',loaderId:'child-loader'});
    now=29000; t.mock.timers.tick(29000);
    cdp.emit('Page.frameNavigated',{frame:{id:'main',loaderId:'loader-2',url:'https://next.test/'}});
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-1'});
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-2'});
    now=30000; t.mock.timers.tick(1000);
    await assert.rejects(pending,/Native frame capture timed out after 30000ms/);
    assert.equal(captures,1);assert.deepEqual(cdp.eventNames(),[]);assert.deepEqual(await readdir(dir),[]);
  });
});

test('already-loaded document qualifies its first PNG and its second capture keeps the3000ms bound', {skip:!available}, async t => {
  await temporary(async dir => {
    const image=png('red'), budgets=[];let captures=0;
    accelerateCaptureBounds(t,budgets);
    const cdp=session(async()=>++captures===1?{data:image.toString('base64')}:new Promise(()=>{}));
    await assert.rejects(recordVideo(cdp,{path:join(dir,'steady.mp4'),fps:10,duration:0.01,frameTimeout:3000}),/Native frame capture timed out after 3000ms/);
    assert.equal(captures,2);assert.ok(budgets.some(ms=>ms>29000));assert.deepEqual(cdp.eventNames(),[]);assert.deepEqual(await readdir(dir),[]);
  });
});

test('a slow steady frame exceeding three seconds still produces a real video', {skip: !available}, async () => {
  await temporary(async dir => {
    const image = png('red'); let captures = 0;
    const cdp = session(async () => {
      if (++captures === 2) await delay(3200);
      return {data: image.toString('base64')};
    });
    const path = join(dir, 'slow.webm');
    const result = await recordVideo(cdp, {path, fps: 5, duration: 1});
    assert.ok(result.frames >= 2);
    assert.equal(probe(path).streams[0].codec_name, 'vp9');
    assert.deepEqual(cdp.eventNames(), []);
  });
});

test('navigation during first PNG requires a new qualified capture and never grants the next steady sample30000', {skip:!available}, async t => {
  await temporary(async dir => {
    const image=png('blue');let captures=0,cdp;const byCapture=[];
    t.mock.method(performance,'now',()=>0);
    const original=globalThis.setTimeout;
    t.mock.method(globalThis,'setTimeout',(fn,ms,...args)=>{
      if(captures)byCapture.push({capture:captures,ms});
      return original(fn,ms>=29000||ms===3000?5:ms,...args);
    });
    cdp=session(async()=>{
      captures++;
      if(captures===1){
        cdp.emit('Page.frameNavigated',{frame:{id:'main',loaderId:'loader-2',url:'https://next.test/'}});
        cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'child',loaderId:'loader-2'});
        cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-1'});
        cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-2'});
      }
      return captures<3?{data:image.toString('base64')}:new Promise(()=>{});
    });
    await assert.rejects(recordVideo(cdp,{path:join(dir,'navigation.mp4'),fps:10,duration:0.2,frameTimeout:3000}),/Native frame capture timed out after 3000ms/);
    assert.equal(captures,3);
    assert.ok(byCapture.some(r=>r.capture===2&&r.ms===30000));
    assert.ok(byCapture.some(r=>r.capture===3&&r.ms===3000));
    assert.deepEqual(cdp.eventNames(),[]);assert.deepEqual(await readdir(dir),[]);
  });
});

test('stop and detach during first capture preserve the cause and observe a later rejection without publishing', async()=>{
  for(const kind of ['stop','detach'])await temporary(async dir=>{
    let rejectCapture;const stop=new AbortController();
    const cdp=session(()=>new Promise((_,reject)=>{rejectCapture=reject;}),{url:'about:blank',readyState:'loading'});
    const pending=recordVideo(cdp,{path:join(dir,'initial.mp4'),signal:stop.signal});pending.catch(()=>{});
    await flushSetup();assert.equal(typeof rejectCapture,'function');
    const reason=new Error('owned caller stop');
    if(kind==='stop')stop.abort(reason);else cdp.emit('Inspector.detached',{});
    if(kind==='stop')await assert.rejects(pending,error=>error===reason);
    else await assert.rejects(pending,/Recording CDP session detached/);
    rejectCapture(new Error('late capture rejection'));await flushSetup();
    assert.deepEqual(cdp.eventNames(),[]);assert.deepEqual(await readdir(dir),[]);
  });
});


test('unqualified blank and foreign lifecycle replays do not turn successful initial PNGs into steady phase', {skip:!available}, async t=>{
 await temporary(async dir=>{
  const image=png('red');let captures=0,cdp;const budgets=[];
  t.mock.method(performance,'now',()=>0);
  accelerateCaptureBounds(t,budgets);
  cdp=session(async()=>{
   captures++;
   if(captures===1){
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-1'});
    cdp.emit('Page.frameNavigated',{frame:{id:'child',parentId:'main',loaderId:'child-loader',url:'https://child.test/'}});
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'child',loaderId:'child-loader'});
    cdp.emit('Page.frameNavigated',{frame:{id:'main',loaderId:'loader-2',url:'https://next.test/'}});
    cdp.emit('Page.lifecycleEvent',{name:'DOMContentLoaded',frameId:'main',loaderId:'loader-1'});
   }
   return captures<3?{data:image.toString('base64')}:new Promise(()=>{});
  },{url:'about:blank',readyState:'complete'});
  await assert.rejects(recordVideo(cdp,{path:join(dir,'unqualified.mp4'),fps:10,duration:0.2}),/Native frame capture timed out after 30000ms/);
  assert.equal(captures,3);assert.deepEqual(cdp.eventNames(),[]);assert.deepEqual(await readdir(dir),[]);
 });
});
