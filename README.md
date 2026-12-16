<p align="center">
  <a href="https://lightpanda.io"><img src="https://cdn.lightpanda.io/assets/images/logo/lpd-logo.png" alt="Logo" height=170></a>
</p>
<h1 align="center">Lightpanda Browser</h1>
<p align="center">
<strong>The headless browser built from scratch for AI agents and automation.</strong><br>
Not a Chromium fork. Not a WebKit patch. A new browser, written in Zig.<br>
16x lighter and 9x faster than Chromium.
</p>

<div align="center">

[![License](https://img.shields.io/github/license/lightpanda-io/browser)](https://github.com/lightpanda-io/browser/blob/main/LICENSE)
[![Twitter Follow](https://img.shields.io/twitter/follow/lightpanda_io)](https://twitter.com/lightpanda_io)
[![GitHub stars](https://img.shields.io/github/stars/lightpanda-io/browser)](https://github.com/lightpanda-io/browser)
[![Discord](https://img.shields.io/discord/1391984864894521354?style=flat-square&label=discord)](https://discord.gg/K63XeymfB5)

</div>
<div align="center">

[<img width="350px" alt="Execution time: Lightpanda 9x faster than headless Chrome" src="https://cdn.lightpanda.io/assets/images/github/execution-time-v2.svg">
](https://github.com/lightpanda-io/demo)
&emsp;
[<img width="350px" alt="Peak memory: Lightpanda uses 16x less than headless Chrome" src="https://cdn.lightpanda.io/assets/images/github/memory-frame-v2.svg">
](https://github.com/lightpanda-io/demo)
</div>

## Benchmarks

Requesting 933 real web pages over the network on a AWS EC2 m5.large instance.
See [benchmark details](https://github.com/lightpanda-io/demo/blob/main/BENCHMARKS.md#crawler-benchmark).

| Metric | Lightpanda | Headless Chrome | Difference |
| :---- | :---- | :---- | :---- |
| Memory (peak, 100 pages) | 123MB | 2GB | ~16x less |
| Execution time (100 pages) | 5s | 46s | ~9x faster |

## Quick start

> [!TIP]
> Working from Claude Code, Codex, Cursor or another coding agent? Add the
> [Lightpanda skill](https://github.com/lightpanda-io/agent-skill): the agent
> installs Lightpanda and picks the right interface (MCP, `fetch`, CDP or agent mode).
>
> ```console
> npx skills add lightpanda-io/agent-skill
> ```

### Install

On Linux or macOS, or Windows through [WSL2](https://lightpanda.io/docs/run-locally/installation/one-liner#windows--wsl2), install the latest release:
```console
curl -fsSL https://pkg.lightpanda.io/install.sh | bash
```

Or install the nightly build, or pin a [release](https://github.com/lightpanda-io/browser/releases) with `bash -s <version>`:
```console
curl -fsSL https://pkg.lightpanda.io/install.sh | bash -s nightly
```

Other ways to install Lightpanda:

- [Homebrew](https://lightpanda.io/docs/run-locally/installation/package-managers#homebrew)
- [Debian/Ubuntu (APT)](https://lightpanda.io/docs/run-locally/installation/package-managers#debianubuntu)
- [Arch Linux (AUR)](https://lightpanda.io/docs/run-locally/installation/package-managers#arch-linux-user-repository)
- [Nix](https://lightpanda.io/docs/run-locally/installation/package-managers#nix)
- [npm](https://lightpanda.io/docs/run-locally/installation/package-managers#npm), for Node.js projects
- [pip](https://lightpanda.io/docs/guides/use-python), for Python projects
- [Docker](https://lightpanda.io/docs/run-locally/installation/docker)
- Binaries on GitHub: the [latest release](https://github.com/lightpanda-io/browser/releases/latest) or the [nightly build](https://github.com/lightpanda-io/browser/releases/tag/nightly)
- [Build from sources](#build-from-sources)

See the [system requirements](https://lightpanda.io/docs/run-locally/installation/system-requirements).

### Dump a URL

```console
./lightpanda fetch --obey-robots --dump html --log-format pretty  --log-level info https://demo-browser.lightpanda.io/campfire-commerce/
```

You can use `--dump markdown` to convert directly into markdown, or
`--dump png > page.png` for native CSS rendering, or
`--dump pdf > page.pdf` for a lightweight text rendering. `--dump structured_data`
prints the page's JSON-LD, OpenGraph, Twitter card, meta and link tags as JSON,
like the MCP `structuredData` tool.
`--wait-until`, `--wait-ms`, `--wait-selector` and `--wait-script` are
available to adjust waiting time before dump.

### Screenshots, video and GIFs

Build a native macOS/Linux QA bundle (x64 or arm64) with
`node tools/build-qa.mjs --output .lp-cache/qa-builds/local`. It contains the
stripped ReleaseFast executable, `lightpanda-capture.mjs` and a platform/version/SHA-256
manifest. `ZIG` and `ZIGFLAGS` are forwarded to make. The `QA native capture
builds` workflow builds the four native platforms and verifies capture exports.
Only the build-time snapshot generator uses ReleaseSmall; the browser and its
C/Rust dependencies remain ReleaseFast.
App Studio QA can build this checkout with `qa browser build lightpanda --source
<checkout>`, or install an extracted bundle with `qa browser install lightpanda
--artifact <bundle-dir>`. Upstream nightly binaries are separate builds.

PNG captures use an on-demand native CSS box renderer. Block, Flexbox and Grid
layouts preserve nested boxes, gaps, padding, margins, sizes, min/max sizes,
alignment, wrapping and basic relative/absolute/fixed positioning. Typography,
solid backgrounds, borders, rounded corners, opacity and overflow clipping are
painted with the native text/vector rasterizer. Inline SVG icons (including
Lucide `currentColor` icons) are painted as vectors.

The capture path targets App Studio's `View`, `Horizontal`, `Vertical`, `Center`
and `Grid` primitives and the common card, badge, button and text-field styles.
Styles inserted through the CSSOM, inline styles and loaded stylesheets share
the selector cascade, `!important`, layers and viewport media queries. Theme
`var()` values and fallbacks are resolved per element, including App Studio's
`color-mix(in srgb, ..., transparent)` alpha tokens. Common absolute lengths,
`em`, `rem`, percentages and viewport units are supported. Form fields reflect
current values and placeholders; passwords remain masked. Decorative
`aria-hidden` elements remain visible in captures.

Visual rules are indexed lazily on the first capture; ordinary DOM automation
keeps its renderless layout and does not build a CSS box tree. Text is shaped
once per text box and reused for layout measurements within a capture. The
raster and SVG layers are bounded; snapshots allow up to 65,536 nodes and 256
levels of nesting. External stylesheets remain opt-in with
`--load-resources stylesheet`.

This is a static approximation for component tests, with some differences from
Chrome's text metrics and inline layout. Use the app's TTF/OTF fonts with
`--render-font path/to/font.ttf` (repeat for additional faces) to reduce font
differences. Network `@font-face` loading, raster images (alt text is used),
tables, pseudo-elements, CSS `calc()`/transforms/gradients/shadows/filters,
transitions and animations are not reproduced. Grid track lengths use the
layout engine's parser; prefer px, percentages and fr within track definitions.
Clipping uses rectangular bounds; separate border colors and CSS opacity are
approximated. SVG external resources, embedded images and SVG text are not
loaded. JavaScript geometry APIs retain the browser's existing renderless
approximations. PDF exports retain their separate text-column layout.

For screenshots, silent MP4/WebM recordings and animated GIFs, use Node.js 22+ and FFmpeg
(with `libx264` for MP4 or `libvpx-vp9` for WebM):

```bash
# Start the browser in one terminal.
./zig-out/bin/lightpanda serve --host 127.0.0.1 --port 9222 --load-resources stylesheet

# Capture a page in another terminal; video is the fixed-size viewport.
node tools/capture.mjs --url https://example.com \
  --screenshot page.png --video page.mp4 --duration 10 --fps 10
```

Use `--video page.webm` for WebM, `--width 1280 --height 720` to set the
viewport, `--wait-ms 1000` for late page scripts, or `--ws ws://127.0.0.1:9222`
to choose the server. Ctrl+C stops recording and finalizes the file. Existing
output files are preserved. The tool opens its own page/session.

Use `--gif page.gif` to generate an animated GIF that loops continuously:

```bash
node tools/capture.mjs --url https://example.com \
  --gif page.gif --duration 5 --fps 10 --width 640 --height 360
```

GIF encoding generates a palette per frame, keeping memory independent of
recording duration. Flat UI colors are quantized without dithering to preserve
subtle surface contrasts. GIF delays have centisecond precision; 10 fps is a useful
default. Reduce the viewport and fps for smaller files. GIFs retain the exact
viewport dimensions. When both `--video` and `--gif` are supplied, the two
clips are recorded sequentially.

To record interactions in an existing automation session, import the helpers
and pass a CDP session from Puppeteer or Playwright:

```js
import { screenshot, recordVideo } from './tools/capture.mjs';

const cdp = await page.createCDPSession(); // Puppeteer
// Playwright: const cdp = await page.context().newCDPSession(page);
await screenshot(cdp, { path: 'page.png', fullPage: true });
const stop = new AbortController();
const recording = recordVideo(cdp, {
  path: 'session.webm', fps: 10, duration: 60, signal: stop.signal,
});
await Promise.all([recording, (async () => {
  try {
    await page.click('button');
    await new Promise(resolve => setTimeout(resolve, 1000));
  } finally {
    stop.abort();
  }
})()]);
```

The same `recordVideo` helper generates a GIF when `path` ends in `.gif`.

Keep the viewport size constant during recording. Sampling and encoding are
sequential, with at most one pending capture; slow frames hold the preceding
image to preserve video duration. FFmpeg runs only during recording and no
frames are retained in the browser between requests. Lower `--fps` to reduce
CPU usage. Run the recorder tests with `node --test tools/capture.test.mjs`
(encoding tests require FFmpeg and FFprobe).

### Run a scenario, verify it and produce a demo

`tools/scenario.mjs` runs both saved Lightpanda JavaScript and the existing
**App Studio QA Scenario v3** contract:
the original graph, reusable subscenarios, seed variables, preparation hooks,
portable targets and assertions. It starts and stops its own headless native
browser; no desktop automation or vision model is needed.

From a project with `@app-studio/qa-studio` and `puppeteer-core` available:

```bash
# Fast check: assertions, UI observations and diagnostics; no PNG or encoder.
node /path/to/browser/tools/scenario.mjs 'qa/scenarios/*.scenario.json' \
  --url http://localhost:3000 --id projects/browser:create

# The same run, with a readable GIF and checkpoint PNGs.
node /path/to/browser/tools/scenario.mjs 'qa/scenarios/*.scenario.json' \
  --url http://localhost:3000 --id projects/browser:create \
  --record gif --screenshots --width 640 --height 360
```

Use `--record mp4` or `--record webm` for video. FFmpeg is required only for
recording; it samples the **scenario's own page**, including its actions and
final state. Recording defaults to 5 fps with 300 ms holds after actions for
legibility. `--pace-ms 0` removes these holds; ordinary tests have none. The
encoder and captures stay serialized with at most one pending frame.

The command uses QA's verified native browser bundle. To use this checkout,
build/package it once with `node tools/build-qa.mjs --output .lp-cache/qa-local`,
then pass `--browser /path/to/browser/.lp-cache/qa-local/lightpanda`. A bundle
also includes the same command as `lightpanda-scenario.mjs`. `--qa-root /path/to/qa`
can select a built QA checkout instead of project-installed QA packages.
If `zig-out/bin/lightpanda` is already built, add `--skip-build` to package it
without recompiling.

Use `--root PROJECT` for relative scenario paths, repeat `--subscenarios GLOB`
and `--forms GLOB` for the existing composition graph, and supply
`--prepare ./qa/browser-prepare.mjs` when the application needs seeding or
system actions. That module exports `prepare` and/or `onSystemAction`, either
named or on its default object. Hooks receive the original QA arguments plus
`baseUrl` and a cancellation `signal`; `prepare` returns a `ScenarioWorld` or
`{world: ScenarioWorld}`. The runner does not invent seed data or system actions.
`QA_SCENARIO_ID`, `QA_SCENARIO_FEATURE` and `QA_SCENARIO_MODE` retain their QA
meaning; `--id` selects one path without changing its declared mock/live mode.

For JavaScript created with `--save`, use the same command (no QA dependency):

```bash
node tools/scenario.mjs saved.js --record gif --screenshots --output demo-run
```

The original file executes in the native script runtime, including loops,
parallel navigation and multiple pages. It is never translated or rewritten.
`--browser` selects an executable; the default is the adjacent bundle binary
or this checkout's `zig-out/bin/lightpanda`. Scripts keep their own URLs and
setup; `--url` optionally preloads a page, as with `lightpanda agent`.
`verify` or an action's `expect` predicate produces a verified assertion.
A script with no such predicate is labelled **RECORDED**, with exit status 0
for successful execution, rather than claiming its application outcome was
verified. Unexpected incidents still fail the run. For intentional HTTP error
responses, repeat `--expect-http-error STATUS`; this allowlist applies only to
native scripts and should be kept narrow.

Native media uses the actual controlled page after each tool call, up to 128
checkpoints, then encodes them offline at `--fps` (default 5). This is a clip of
tool steps, not wall-clock video or a capture of every intermediate animation.
Exceeding the limit explicitly fails requested recording. A screenshot without
recording captures only the final page. Native runs retain `trace.jsonl`, a
bounded final semantic snapshot and diagnostic journal alongside their report.
The command stops runaway traces above 4 MiB and reports the incomplete run.

Each execution writes a fresh directory containing `summary.json` and a
self-contained `index.html` with step results, assertion messages and links to
the original QA reports, diagnostics and requested media. `observed-ui.json`
for QA contains up to 64 controls already inspected by assertions, including their
last observed text and visible/enabled state. It is explicitly partial, omits
input values and requires no extra browser queries. No image or video is
generated unless requested. Read the textual verdict first; open media when
the evidence needs visual inspection.

Exit status is nonzero for failed assertions, an empty/invalid selection,
unexpected console/JavaScript/API failures, timeout or requested-media failure.
Negative API scenarios remain valid when a passed `request-made` assertion
explicitly expects that HTTP error. Passive asset HTTP errors are retained in
diagnostics without automatically failing an otherwise valid scenario.
Assertions passing does not make an unexpected application crash green.
The run timeout defaults to 120 seconds (`--timeout-ms`, at most ten minutes;
per script for native script batches).
Ctrl+C cancels the run and closes its owned browser. This exit status can be
used directly as a CI alert; it does not install a background monitor.

`--json` emits a compact final `lightpanda-scenario-summary` record after QA's
diagnostic records. Detailed step data stays in files. `--output NEW_DIR`
chooses a fresh destination; existing directories are preserved. Automatic
summaries scrub known `LP_*` credentials and common credential patterns.
Detailed QA artifacts and pixels can contain application data; review them
before sharing. Native CSS captures retain the rendering limits described
above and do not establish Chrome visual parity.

Run `node --test tools/scenario.test.mjs tools/capture.test.mjs` for the scenario
and encoder checks. Native scenario checks use a built QA checkout
(`LP_TEST_QA_ROOT`) and executable (`LP_TEST_BINARY`); encoder checks also need
FFmpeg/FFprobe.

### Start a CDP server

```console
./lightpanda serve --obey-robots --log-format pretty  --log-level info --host 127.0.0.1 --port 9222
```

To listen on a Unix-domain socket (owner-only, mode 0600) instead of TCP:

```console
./lightpanda serve --unix-socket /run/user/1000/lightpanda.sock
```

Once the CDP server started, you can run a Puppeteer script by configuring the
`browserWSEndpoint`.

<details>
<summary>Example Puppeteer script</summary>

```js
import puppeteer from 'puppeteer-core';

// use browserWSEndpoint to pass the Lightpanda's CDP server address.
const browser = await puppeteer.connect({
  browserWSEndpoint: "ws://127.0.0.1:9222",
});

// The rest of your script remains the same.
const context = await browser.createBrowserContext();
const frame = await context.newPage();

// Dump all the links from the frame.
await frame.goto('https://demo-browser.lightpanda.io/amiibo/', {waitUntil: "networkidle0"});

const links = await frame.evaluate(() => {
  return Array.from(document.querySelectorAll('a')).map(row => {
    return row.getAttribute('href');
  });
});

console.log(links);

await frame.close();
await context.close();
await browser.disconnect();
```
</details>

#### Start a webdriver Bidi server

Use `--protocol webdriver` to enable Bidi support.
You can start both, CDP and Bidi, with `--protocol webdriver --protocol cdp`

```console
./lightpanda serve --obey-robots --log-format pretty  --log-level info --host 127.0.0.1 --port 9222 --protocol webdriver
```

### Agent mode

`lightpanda agent` lets you drive the browser with a native agent. Describe what
you want in plain English or with slash commands, and it controls the browser:
navigating pages, clicking through flows, filling forms, extracting structured
data. Think of it as a robot you're directing to use the web, more than a
chatbot you're having a conversation with.

Because the agent runs inside the same process as the browser, every tool call
is a direct operation and you retain Lightpanda's speed and memory advantage.

The output of an agent session is a
[PandaScript](https://lightpanda.io/docs/usage/pandascript): vanilla JavaScript
with a small set of native browser primitives built directly into Lightpanda.
Run `/save` to export one from your current session, then replay it with
`lightpanda run <script>.js`. Scripts are deterministic and token-free, so
you can prototype with the LLM and ship the output to production without a
model at runtime.

It supports Anthropic, OpenAI, Gemini, Google Vertex AI, Mistral, Hugging
Face, the multi-lab gateways [Vercel AI Gateway](https://vercel.com/ai-gateway)
and [OpenRouter](https://openrouter.ai) (one key for hundreds of models), any OpenAI-compatible endpoint via
`OPENAI_BASE_URL`, local models via Ollama, llama.cpp or [LLMD](https://zml.ai/llmd),
and OpenAI Codex with a ChatGPT subscription instead of an API key (run
`/provider codex` in the REPL to log in). You can also run
without an LLM using `--no-llm`, which drops you into the REPL. See the
[agent documentation](https://lightpanda.io/docs/usage/agent) for the full
reference.

```console
./lightpanda agent                                    # auto-detects API key from env
./lightpanda agent --task "top story on news.ycombinator.com?"
./lightpanda agent --no-llm                           # basic REPL, no LLM
./lightpanda run session.js                           # run a recorded script
cat session.js | ./lightpanda run -                   # ...or pipe one in via stdin
./lightpanda agent --provider gemini --task "..."     # force a specific provider
./lightpanda agent --list-models                      # models available for the detected provider
VERTEX_API_KEY=... ./lightpanda agent --provider vertex             # Vertex AI, express mode
GOOGLE_CLOUD_PROJECT=my-proj ./lightpanda agent --provider vertex   # Vertex AI, token via gcloud auth
AI_GATEWAY_API_KEY=... ./lightpanda agent --provider vercel --model moonshotai/kimi-k2   # any model behind Vercel AI Gateway
OPENROUTER_API_KEY=... ./lightpanda agent --provider openrouter --model anthropic/claude-sonnet-5   # any model behind OpenRouter
OPENAI_BASE_URL=https://my-gateway/v1 OPENAI_API_KEY=... ./lightpanda agent            # any OpenAI-compatible server
```

### Native MCP and skill

The MCP server communicates via MCP JSON-RPC 2.0 over stdio.

Add to your MCP configuration:
```json
{
  "mcpServers": {
    "lightpanda": {
      "command": "/path/to/lightpanda",
      "args": ["mcp"]
    }
  }
}
```

To keep the tool definitions out of the client's context, expose only the
tools you need with `--tools goto,tree,click`. `lightpanda mcp --list-tools`
prints every tool name in that format.

#### HTTP transport and independent sessions

For serving several agents from one process, start the MCP server over HTTP
instead of stdio by giving it a port (add `--host x.x.x.x` to specify the
interface to listen on):

```bash
lightpanda mcp --port 9223
```

Clients POST JSON-RPC to `http://host:9223/mcp`. Each connection is routed to
its own **browsing session** — its own page, cookies and memory — so agents no
longer clobber each other's page:

- A client that `initialize`s without an `Mcp-Session-Id` header is assigned a
  fresh session; the id comes back in the response's `Mcp-Session-Id` header.
  Send it on subsequent requests to stay on that session (**isolation**).
- Two agents that send the **same** `Mcp-Session-Id` share one browsing context
  (**sharing** — e.g. a workflow where several agents work the same page).
- The `session_new`, `session_list` and `session_close` tools manage sessions
  explicitly. Sending `DELETE /mcp` with an `Mcp-Session-Id` closes that session.

The `run` tool runs a [PandaScript](https://lightpanda.io/docs/usage/pandascript)
in the caller's session, as `lightpanda run` does, and returns its console
output and the value it returns. It takes the source as `script`, or the `path`
of a file that `save` wrote. Pages the script opens are closed when it ends;
cookies and storage stay, so a login carries over to the next `run`. An optional
`timeout` in milliseconds (default 60000) stops a stuck script. A backend can
drive Lightpanda with one POST:

```bash
curl -s http://127.0.0.1:9223/mcp -H 'Content-Type: application/json' -d '{
  "jsonrpc": "2.0", "id": 1, "method": "tools/call",
  "params": { "name": "run", "arguments": { "script":
    "const page = new Page();\nawait page.goto(\"https://example.com\");\nreturn page.extract({ title: \"title\", links: [\"a\"] });" } }
}'
```

[Read full documentation](https://lightpanda.io/docs/usage/mcp)

#### Application diagnostics and observing an agent

Browser tools and the native agent collect a bounded journal of console messages,
uncaught JavaScript exceptions, unhandled promise rejections, navigation events,
HTTP responses/failures and tool operations. Responses include a short summary of
new warnings/errors. Page actions also return `operationId` and a verification
status. `dispatched` means the gesture was sent; it does not prove that the
application saved, submitted or otherwise completed the intended operation.
Disabled controls fail with `ActionBlocked` before sending a click.

The following tools are available through MCP and the agent:

| Tool | Purpose |
| --- | --- |
| `diagnostics` | Read events without clearing them. Keep the returned `cursor` and pass it as `since` next time. Filter by `minLevel`, `kind`, `actionId` or `frameId`. |
| `verify` | Wait for exactly one `selector` or JavaScript `script` predicate, then report `verified` or `failed`. |
| `snapshot` | Read a bounded semantic tree, or added/removed lines using a previous snapshot ID as `since`. Select a `frameId` from `capabilities` for an iframe. |
| `capabilities` | Report loaded resource settings, frames, diagnostic limits and unsupported or approximate rendering/DevTools features. |
| `reportDiagnostic` | Explicitly append an application/backend incident. These events are labeled `client-reported`, rather than browser-verified. |
| `session_observe` | HTTP MCP only: attach to an existing session ID and return an independent observer session ID. |

For example, call `click` with
`{"selector":"#save","expect":"document.querySelector('#status').textContent === 'Saved'"}`.
The optional `expect` predicate waits up to 5000 ms. Use `verify` separately to
choose a timeout (at most 30000 ms). Predicates run in the page and must be free
of side effects. Only the requested condition is verified. An event's action
correlation is temporal, not proof of causality.

`diagnostics` defaults to 20 events and an 8192-byte event budget; `limit` and
`maxBytes` adjust these within fixed bounds. Pending requests are listed
separately, capped at 16 with an explicit truncation flag. The journal retains
at most 128 groups, favors higher severity when full, and reports
`historyTruncated`, `droppedTotal` and `hasMore`. Repeated adjacent events are
grouped with a cumulative `occurrences` count. Readers own their cursors;
reading never removes another reader's evidence. The legacy `consoleLogs` tool
still drains its own buffer, and now reports dropped messages.

Response bodies are omitted by default. `includeBodies:true` reveals only the
sanitized JSON prefix of failed responses (capture is capped at 2048 bytes).
Known `LP_*` values, cookie values, URL credentials/query values and recognized
credential fields are scrubbed from automatic evidence. Free-form application
logs still need application-specific scrubbing for unknown secrets. Cookie
inspection defaults to metadata; `getCookies {includeValues:true}` explicitly
reveals values. Agent traces omit prompt contents, redact input values/scripts,
and retain operation IDs, verification results and diagnostic evidence.

`snapshot` retains four baselines. A new document, a different scope or an
expired baseline returns `SnapshotExpired`; take a fresh snapshot. A truncated
or depth-limited snapshot cannot prove that nothing else changed. Cursors and
baselines restart with a reset/new browser session. Deltas include `changed`:
reordering can change the tree even when the added/removed line sets are empty.

To inspect the **same page** controlled by a running native agent, enable its
local observer endpoint:

```bash
lightpanda agent --observe-port 9224 --url http://localhost:3000
```

Connect an MCP client to `http://127.0.0.1:9224/mcp`. Each initialized client gets
its own observer ID and cursor. Observers can inspect the page and report
explicit diagnostic evidence, but cannot navigate, execute page scripts, save
files or perform page actions. The agent retains control. This also works with
`--no-llm` and piped REPL input. A separate `--cdp-port` browser does not inspect
this session.

For notifications, send `logging/setLevel` (for example `{"level":"error"}`),
or subscribe to `mcp://page/diagnostics` using `resources/subscribe`. Stdio emits
JSON-RPC notifications while pumping the browser. HTTP clients issue
`GET /mcp` with `Accept: text/event-stream` and their `Mcp-Session-Id`. Streams
are bounded: reconnect using `Last-Event-ID` and the advertised retry interval.
Observers are serviced between browser operations; a long operation can delay
delivery. The host agent application decides whether a notification starts a
new model turn. New incidents are also returned with subsequent tool responses.

Run the Zig suite with `make test`; `make test F="Diagnostics"` runs the focused
diagnostic checks. After building the executable, run
`node --test tools/diagnostics.test.mjs` for HTTP/SSE, backend reporting and native
agent observation tests (`LP_TEST_BINARY` selects another executable).

A skill is available in [lightpanda-io/agent-skill](https://github.com/lightpanda-io/agent-skill).

### Shell completion

`lightpanda completion <bash | fish | zsh>` prints a completion script for commands, flags and their values:

```console
lightpanda completion fish > ~/.config/fish/completions/lightpanda.fish
lightpanda completion bash > ~/.local/share/bash-completion/completions/lightpanda
lightpanda completion zsh > ~/.zfunc/_lightpanda  # with fpath=(~/.zfunc $fpath) before compinit
```

### Telemetry

By default, Lightpanda collects and sends usage telemetry. This can be disabled by setting an environment variable `LIGHTPANDA_DISABLE_TELEMETRY=true`. You can read Lightpanda's privacy policy at: [https://lightpanda.io/privacy-policy](https://lightpanda.io/privacy-policy).

### Core dumps

Set `LIGHTPANDA_DISABLE_CORE_DUMP` (to any value) to suppress crash core dumps by zeroing the soft `RLIMIT_CORE` at startup.

## Status

Here are the key features we have implemented.
For full details, see our [Web Platform Tests results](https://perf.lightpanda.io/wpt).

- [x] CORS
- [x] HTTP loader ([Libcurl](https://curl.se/libcurl/))
- [x] HTML parser ([html5ever](https://github.com/servo/html5ever))
- [x] DOM tree
- [x] Javascript support ([v8](https://v8.dev/))
- [x] DOM APIs
- [x] Ajax
  - [x] XHR API
  - [x] Fetch API
- [x] DOM and Markdown dump
- [x] CDP/websockets server
- [x] Click
- [x] Input form
- [x] Cookies
- [x] Custom HTTP headers
- [x] Proxy support
- [x] Network interception
- [x] Respect `robots.txt` with option `--obey-robots`
- [x] CDP and Webdriver Bidi
- [x] Adblocker
- [x] Layout built for agents (still improving)

## Build from sources

### Prerequisites

Lightpanda is written with [Zig](https://ziglang.org/) `0.17.0`. You have to
install it with the right version in order to build the project.

Lightpanda also depends on
[v8](https://chromium.googlesource.com/v8/v8.git),
[Libcurl](https://curl.se/libcurl/) and [html5ever](https://github.com/servo/html5ever).

For **Debian/Ubuntu based Linux**:

```
sudo apt install xz-utils ca-certificates \
    pkg-config libglib2.0-dev \
    clang make curl git
```
`pkg-config` and `libglib2.0-dev` are only needed to build V8 from source (see
below).
You also need to [install Rust](https://rust-lang.org/tools/install/).

For systems with [**Nix**](https://nixos.org/download/), you can use the devShell.
```
nix develop
```

For **MacOS**, you need cmake and [Rust](https://rust-lang.org/tools/install/).
```
brew install cmake
```

### Build and run

Run `make download-v8` once first to fetch the prebuilt V8 archive; both
`make` and `zig build` pick it up. Without it, or on a platform with no
published archive (the download then fails), the build compiles V8 from source,
which takes several minutes. See
[CONTRIBUTING.md](CONTRIBUTING.md#skip-the-v8-source-build) for details.

Then build the entire browser with `make build` or `make build-dev` for debug
env.

But you can directly use the zig command: `zig build run`.

#### Embed v8 snapshot

Lightpanda uses a v8 snapshot. `make build` builds and embeds it. With a plain
`zig build`, it is created on startup instead, unless you embed it by using the
following commands:

Generate the snapshot.
```
zig build snapshot_creator -- src/snapshot.bin
```

Build using the snapshot binary.
```
zig build -Dsnapshot_path=../../snapshot.bin
```

See [#1279](https://github.com/lightpanda-io/browser/pull/1279) for more details.

## Test

### Unit Tests

You can test Lightpanda by running `make test`.

```bash
make test                                       # Run all tests
make test F="server"                            # Filter by substring
TEST_FILTER="WebApi: #selector_all" make test   # Filter main + subtest (separator: #)
TEST_VERBOSE=true make test
TEST_FAIL_FIRST=true make test
METRICS=true make test                          # Capture allocation/duration metrics as JSON
TEST_JOBS=1 make test                           # Run in one process (default: one per CPU up to 16, or 1 when filtered)
```

### End to end tests

To run end to end tests, you need to clone the [demo
repository](https://github.com/lightpanda-io/demo) into `../demo` dir.

You have to install the [demo's node
requirements](https://github.com/lightpanda-io/demo?tab=readme-ov-file#dependencies-1)

You also need to install [Go](https://go.dev) > v1.24.

```
make end2end
```

### Web Platform Tests

Lightpanda is tested against the standardized [Web Platform
Tests](https://web-platform-tests.org/).

We use [a fork](https://github.com/lightpanda-io/wpt/tree/fork) including a custom
[`testharnessreport.js`](https://github.com/lightpanda-io/wpt/blob/fork/resources/testharnessreport.js). Results are [published](https://perf.lightpanda.io/wpt) daily.

For reference, you can execute a WPT test case with your browser via
[wpt.live](https://wpt.live).

#### Configure WPT HTTP server

To run the test, you must clone the repository, configure the custom hosts and generate the
`MANIFEST.json` file.

Clone the repository with the `fork` branch.
```
git clone -b fork --depth=1 git@github.com:lightpanda-io/wpt.git
```

Enter into the `wpt/` dir.

Install custom domains in your `/etc/hosts`
```
./wpt make-hosts-file | sudo tee -a /etc/hosts
```

Generate `MANIFEST.json`
```
./wpt manifest
```
Use the [WPT's setup
guide](https://web-platform-tests.org/running-tests/from-local-system.html) for
details.

#### Run WPT test suite

An external [Go](https://go.dev) runner is provided by
[github.com/lightpanda-io/demo/](https://github.com/lightpanda-io/demo/)
repository, located into `wptrunner/` dir.
You need to clone the project first.

First start the WPT's HTTP server from your `wpt/` clone dir.
```
./wpt serve
```

Run a Lightpanda browser

```
zig build -Dwpt_extensions run -- serve \
    --ws-max-concurrent 64 \
    --insecure-disable-tls-host-verification \
    --load-resources iframe \
    --load-resources image \
    --load-resources worker \
    --load-resources stylesheet
```

Then you can start the wptrunner from the demo's clone dir:
```
cd wptrunner && go run .
```

Or one specific test:

```
cd wptrunner && go run . Node-childNodes.html
```

`wptrunner` command accepts `--summary` and `--json` options modifying output.
Also `--concurrency` define the concurrency limit.

To check a single test case without the runner, `fetch --dump wpt` prints its
results as JSON: the harness status, a pass/fail summary and the cases that
did not pass. It relies on the fork's `testharnessreport.js`.

```
zig build -Dwpt_extensions run -- fetch \
    --insecure-disable-tls-host-verification \
    --load-resources worker \
    --load-resources iframe \
    --dump wpt \
    --wait-script "window.report && report.complete" \
    "http://web-platform.test:8000/dom/nodes/Node-childNodes.html"
```

:warning: Running the whole test suite will take a long time. In this case,
it's useful to build in `releaseFast` mode to make tests faster.

```
zig build -Dwpt_extensions -Doptimize=fast run -- serve ...
```

## Contributing

See [CONTRIBUTING.md](https://github.com/lightpanda-io/browser/blob/main/CONTRIBUTING.md) for guidelines.
You must sign our [CLA](CLA.md) during the pull request process.
- [Discord](https://discord.gg/K63XeymfB5)

## Why Lightpanda?

### Javascript execution is mandatory for the modern web

Simple HTTP requests used to be enough for web automation. That's no longer the case. Javascript now drives most of the web:

- Ajax, Single Page Apps, infinite loading, instant search
- JS frameworks: React, Vue, Angular, and others

### Chrome is not the right tool

Running a full desktop browser on a server works, but it does not scale well. Chrome at hundreds or thousands of instances is expensive:

- Heavy on RAM and CPU
- Hard to package, deploy, and maintain at scale
- Many features are not necessary in headless made

### Lightpanda is built for performance

Supporting Javascript with real performance meant building from scratch rather than forking Chromium:

- Not based on Chromium, Blink, or WebKit
- Written in Zig, a low-level language with explicit memory control
- Sees pages the way an agent needs to, not the way a human does
