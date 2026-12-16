// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later
// Run: node tools/stacking-video-proof.mjs /absolute/output/directory [binary]
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {createServer} from 'node:http';
import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {resolve, join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {connect, recordVideo, screenshot} from './capture.mjs';

if (!process.argv[2]) throw new Error('Supply a new output directory for retained evidence');
const output = resolve(process.argv[2]);
await mkdir(output, {recursive: true});
const binary = resolve(process.argv[3] ?? 'zig-out/bin/lightpanda');
const html = `<!doctype html><style>body{margin:0}#wrap{position:relative}#menu,#cover{position:absolute;left:0;top:0;width:80px;height:80px}#menu{background:red;z-index:10}#cover{background:blue;z-index:2}svg{position:absolute;top:80px;color:blue}</style><div id="wrap"><div id="menu"></div></div><div id="cover"></div><svg width="60" height="20" xmlns="http://www.w3.org/2000/svg"><rect width="20" height="20" fill="currentColor"/><g color="red"><rect x="20" width="20" height="20" fill="currentColor"/></g><rect x="40" width="20" height="20" style="fill:#00ff00"/></svg><script>window.clicked='';document.addEventListener('click',e=>window.clicked=e.target.id)</script>`;
await writeFile(join(output, 'fixture.html'), html);
const site = createServer((_, res) => {res.writeHead(200, {'content-type':'text/html'}); res.end(html);});
await new Promise((r, reject) => {site.once('error', reject); site.listen(0, '127.0.0.1', r);});
const ports = createServer(); await new Promise((r, reject) => {ports.once('error', reject); ports.listen(0, '127.0.0.1', r);});
const port = ports.address().port; await new Promise(r => ports.close(r));
const child = spawn(binary, ['serve', '--host','127.0.0.1','--port',String(port)], {env:{...process.env,LIGHTPANDA_DISABLE_TELEMETRY:'true'},stdio:['ignore','ignore','pipe']});
let logs = ''; child.stderr.on('data', chunk => {logs = (logs + chunk).slice(-8192);});
const closed = new Promise(r => child.once('close', r));
let connection;
try {
  const deadline = Date.now() + 30000;
  while (true) {
    if (child.exitCode !== null) throw new Error(`Browser exited: ${logs}`);
    try {if ((await fetch(`http://127.0.0.1:${port}/json/version`, {signal:AbortSignal.timeout(500)})).ok) break;} catch {}
    if (Date.now() > deadline) throw new Error(`Browser startup timed out: ${logs}`);
    await delay(50);
  }
  connection = await connect(`ws://127.0.0.1:${port}`);
  const {targetId} = await connection.send('Target.createTarget', {url:'about:blank'});
  const {sessionId} = await connection.send('Target.attachToTarget', {targetId,flatten:true});
  const cdp = {send:(m,p)=>connection.send(m,p,sessionId), on:(m,f)=>connection.on(m,f,sessionId), off:(m,f)=>connection.off(m,f,sessionId)};
  await cdp.send('Emulation.setDeviceMetricsOverride',{width:100,height:100,deviceScaleFactor:1,mobile:false});
  await cdp.send('Page.enable');
  await cdp.send('Page.navigate',{url:`http://127.0.0.1:${site.address().port}/`});
  await delay(300);
  const evalValue = async expression => (await cdp.send('Runtime.evaluate',{expression,returnByValue:true})).result.value;
  const pixels = async name => {
    const path = join(output,name); await screenshot(cdp,{path,fullPage:false});
    const decoded = spawnSync('ffmpeg',['-v','error','-i',path,'-frames:v','1','-f','rawvideo','-pix_fmt','rgb24','pipe:1']);
    assert.equal(decoded.status,0,decoded.stderr.toString());
    return (x, y) => [...decoded.stdout.subarray((y*100+x)*3,(y*100+x)*3+3)];
  };
  const menuPixels = await pixels('menu.png');
  assert.deepEqual(menuPixels(10,10),[255,0,0]);
  assert.deepEqual([menuPixels(10,90),menuPixels(30,90),menuPixels(50,90)],[[0,0,255],[255,0,0],[0,255,0]]);
  for (const type of ['mousePressed','mouseReleased']) await cdp.send('Input.dispatchMouseEvent',{type,x:10,y:10,button:'left',clickCount:1});
  assert.equal(await evalValue('window.clicked'),'menu');
  await evalValue("document.getElementById('wrap').style.zIndex='1'");
  assert.deepEqual((await pixels('context.png'))(10,10),[0,0,255]);
  for (const type of ['mousePressed','mouseReleased']) await cdp.send('Input.dispatchMouseEvent',{type,x:10,y:10,button:'left',clickCount:1});
  assert.equal(await evalValue('window.clicked'),'cover');
  let captures = 0;
  const slow = {...cdp, async send(method, params) {
    const result = await cdp.send(method,params);
    if (method === 'Page.captureScreenshot' && ++captures === 2) await delay(3200);
    return result;
  }};
  const path = join(output,'stacking.webm');
  const recording = recordVideo(slow,{path,fps:5,duration:5});
  await delay(800);
  await evalValue("document.getElementById('wrap').style.zIndex='auto'");
  const result = await recording;
  const probe = spawnSync('ffprobe',['-v','error','-count_frames','-show_streams','-of','json',path]);
  assert.equal(probe.status,0,probe.stderr.toString());
  const stream = JSON.parse(probe.stdout).streams[0];
  assert.equal(stream.codec_name,'vp9'); assert.ok(Number(stream.nb_read_frames)>1);
  assert.ok((await readFile(path)).length>0);
  const decoded = spawnSync('ffmpeg',['-v','error','-i',path,'-f','rawvideo','-pix_fmt','rgb24','pipe:1'], {maxBuffer:32*1024*1024});
  assert.equal(decoded.status,0,decoded.stderr.toString());
  const stride = 100*100*3, offset = (10*100+10)*3;
  const videoPixels = [];
  for (let i=0; i+stride<=decoded.stdout.length; i+=stride) videoPixels.push([...decoded.stdout.subarray(i+offset,i+offset+3)]);
  assert.ok(videoPixels.some(([r,,b])=>r<40 && b>200), 'video must contain the blue cover');
  assert.ok(videoPixels.some(([r,,b])=>r>200 && b<40), 'video must contain the red menu');
  await writeFile(join(output,'result.json'),JSON.stringify({status:'passed',binary,frames:result.frames,stream,slowFrameDelayMs:3200,menuPixel:[255,0,0],contextPixel:[0,0,255],clickTargets:['menu','cover'],videoPixels},null,2)+'\n');
  console.log(`Native stacking, hit testing and video verified: ${output}`);
} finally {
  connection?.close(); child.kill('SIGTERM');
  const force = setTimeout(()=>child.kill('SIGKILL'),5000); await closed; clearTimeout(force);
  await new Promise(r=>site.close(r));
}
