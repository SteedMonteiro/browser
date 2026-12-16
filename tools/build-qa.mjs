// Copyright (C) 2026 Lightpanda (Selecy SAS)
// SPDX-License-Identifier: AGPL-3.0-or-later

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const platform = `${process.platform}-${process.arch}`;
const supported = ['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64'];
const { values } = parseArgs({ options: {
  output: { type: 'string' },
  'skip-build': { type: 'boolean' },
  help: { type: 'boolean' },
} });

function run(file, args, capture = false) {
  const result = spawnSync(file, args, { cwd: root, stdio: capture ? 'pipe' : 'inherit', encoding: 'utf8', env: process.env });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${file} ${args.join(' ')} failed (${result.status}): ${result.stderr ?? ''}`);
  return result.stdout?.trim() ?? '';
}
function digest(path) { return createHash('sha256').update(readFileSync(path)).digest('hex'); }

try {
  if (values.help) {
    console.log('node tools/build-qa.mjs [--output DIR] [--skip-build]\nBuilds a native macOS/Linux release bundle with the PNG/video/GIF recorder and saved-script/Scenario v3 command.\nZIG and ZIGFLAGS are forwarded to make. --skip-build packages an existing binary.');
  } else {
    if (!supported.includes(platform)) throw new Error(`Unsupported QA build platform: ${platform}. Use macOS or Linux on x64/arm64.`);
    if (!values['skip-build']) {
      const variables = [
        `ZIG=${process.env.ZIG ?? 'zig'}`,
        // The build-only generator needs the release API layout, but none of
        // its machine code ships. Avoid expensive inlining in that program.
        'SNAPSHOT_OPTIMIZE=small',
        // Apple Silicon's crypto library requires the baseline NEON/crypto
        // features shared by all M-series Macs; Zig's generic ARM omits them.
        `ZIGFLAGS=${process.env.ZIGFLAGS ?? `-Ddev_fast=false -Dstrip=true -Dcpu=${platform === 'darwin-arm64' ? 'apple_m1' : 'generic'}`}`,
      ];
      run('make', ['download-v8']);
      run('make', ['build', ...variables]);
    }
    const source = { commit: run('git', ['rev-parse', 'HEAD'], true), dirty: run('git', ['status', '--porcelain'], true) !== '' };
    const output = resolve(values.output ?? join(root, '.lp-cache', 'qa-builds', platform));
    mkdirSync(output, { recursive: true });
    const stage = mkdtempSync(join(output, '.build-'));
    try {
      copyFileSync(join(root, 'zig-out', 'bin', 'lightpanda'), join(stage, 'lightpanda'));
      chmodSync(join(stage, 'lightpanda'), 0o755);
      copyFileSync(join(root, 'tools', 'capture.mjs'), join(stage, 'lightpanda-capture.mjs'));
      copyFileSync(join(root, 'tools', 'scenario.mjs'), join(stage, 'lightpanda-scenario.mjs'));
      copyFileSync(join(root, 'tools', 'native-scenario.mjs'), join(stage, 'native-scenario.mjs'));
      copyFileSync(join(root, 'LICENSE'), join(stage, 'LICENSE'));
      const sources = spawnSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], { cwd: root });
      if (sources.status !== 0) throw new Error('Cannot enumerate corresponding browser source');
      const outputPrefix = relative(root, output) + '/';
      const sourceFiles = sources.stdout.toString().split('\0').filter(path => path && !path.startsWith(outputPrefix) && !path.startsWith('qa-dist/') && !path.split('/').includes('.DS_Store'));
      const archive = spawnSync('tar', ['--null', '-T', '-', '-czf', join(stage, 'source.tar.gz')], { cwd: root, input: Buffer.from(sourceFiles.join('\0') + '\0') });
      if (archive.status !== 0) throw new Error(`Cannot archive corresponding browser source: ${archive.stderr}`);
      const version = run(join(stage, 'lightpanda'), ['version'], true);
      const manifest = {
        schemaVersion: 1,
        engine: 'lightpanda',
        platform: process.platform,
        arch: process.arch,
        version,
        rendering: 'native-css',
        debugger: {revision: 'qa-agent-debug-3-uncaught', pauseTransport: true, conditionalBreakpoints: true, steps: true, exceptionPause: true, exceptionPauseModes: ['none', 'uncaught', 'all']},
        formats: ['png', 'mp4', 'webm', 'gif'],
        build: values['skip-build'] ? 'existing' : 'release-fast',
        source,
        files: {
          lightpanda: digest(join(stage, 'lightpanda')),
          'lightpanda-capture.mjs': digest(join(stage, 'lightpanda-capture.mjs')),
          'lightpanda-scenario.mjs': digest(join(stage, 'lightpanda-scenario.mjs')),
          'native-scenario.mjs': digest(join(stage, 'native-scenario.mjs')),
          LICENSE: digest(join(stage, 'LICENSE')),
          'source.tar.gz': digest(join(stage, 'source.tar.gz')),
        },
      };
      writeFileSync(join(stage, 'lightpanda-build.json'), `${JSON.stringify(manifest, null, 2)}\n`);
      // A failed build/probe leaves the previous working bundle in place.
      for (const name of ['lightpanda', 'lightpanda-capture.mjs', 'lightpanda-scenario.mjs', 'native-scenario.mjs', 'LICENSE', 'source.tar.gz', 'lightpanda-build.json']) renameSync(join(stage, name), join(output, name));
      console.log(`QA bundle: ${output}\n${version}\nScenario v3 and native CSS PNG, MP4/WebM and GIF; Node.js 22+ and FFmpeg for recording.`);
    } finally { rmSync(stage, { recursive: true, force: true }); }
  }
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
