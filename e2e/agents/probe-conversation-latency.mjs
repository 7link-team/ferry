/**
 * Measures how long conversation output takes from the CLI to the screen, with a real server, Runner and
 * browser and a stand-in CLI that contacts no model.
 *
 *   npm run e2e -- conversation-latency                                   short, long and approval once, about a minute each
 *   npm run e2e -- conversation-latency -- --runs 3 --max-runs 8          repeat each until 3 consecutive p95s agree within 15%
 *   npm run e2e -- conversation-latency -- --scenario long --out new.json --compare old.json
 *   npm run e2e -- conversation-latency -- --live-output-load             five turns and ten viewers for ten minutes
 *   FERRY_TEST_DATABASE_URL can point to an empty, disposable PostgreSQL or MySQL database.
 *
 * The JSON result (default: conversation-latency/result.json in the evidence directory) holds every run.
 * All times are milliseconds of this computer's clock. "Painted" is the first frame in which the text is really
 * visible, read right after the browser laid that frame out; the monitor adds up to one refresh.
 * The probe keeps the viewport at the latest reply and opens it if completion
 * collapses it before the last fragment is shown.
 * A run that misses a fragment, a request or a time fails; it never reports a partial figure.
 */
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { chmod, copyFile, mkdir, mkdtemp, open, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { cpus, platform, release, tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { builtBinary, evidence, launchBrowser, repo } from '../lib/env.mjs';

const TOLERANCE = 0.15;
const windows = process.platform === 'win32';
const databaseUrl = process.env.FERRY_TEST_DATABASE_URL;
const databaseKind = { 'postgres:': 'postgresql', 'postgresql:': 'postgresql', 'mysql:': 'mysql' };
const database = databaseUrl ? databaseKind[new URL(databaseUrl).protocol] : 'sqlite';
assert(database, 'FERRY_TEST_DATABASE_URL must use PostgreSQL or MySQL');
const { values: options } = parseArgs({ options: {
  scenario: { type: 'string', default: 'short,long,approval' },
  runs: { type: 'string', default: '1' },
  'max-runs': { type: 'string' },
  out: { type: 'string' },
  compare: { type: 'string' },
  'live-output-ui': { type: 'boolean' },
  'live-output-seconds': { type: 'string' },
  'live-output-load': { type: 'boolean' },
} });
const liveOutputLoad = options['live-output-load'];
assert(!(liveOutputLoad && options['live-output-ui']), 'choose either --live-output-load or --live-output-ui');
const liveOutputSeconds = Number(options['live-output-seconds'] ?? 60);
assert(options['live-output-seconds'] === undefined ||
  options['live-output-ui'] && [60, 600].includes(liveOutputSeconds),
  '--live-output-seconds requires --live-output-ui and accepts 60 or 600');
const runs = Number(options.runs), maxRuns = Number(options['max-runs'] ?? options.runs);
assert(Number.isInteger(runs) && runs > 0 && Number.isInteger(maxRuns) && maxRuns >= runs, '--runs and --max-runs must be whole numbers, --max-runs not below --runs');

// ---- What the stand-in CLI writes -------------------------------------------------------------------------

const WORDS = 'the order service keeps each request small and checks its input before it writes anything to disk so a retry stays safe '.split(' ');
/** Markdown like a real answer: headings, paragraphs, a list and a code block, repeated. */
function opening(index) {
  const place = index % 48;
  if (!index) return '';
  if (place === 0) return '\n\n## Part ';
  if ([1, 13, 40].includes(place)) return '\n\n';
  if (place === 31) return '\n\n```js\n// ';
  if (place > 24 && place < 31) return `${place === 25 ? '\n' : ''}\n- `;
  if (place > 31 && place < 39) return '\n// ';
  return place === 39 ? '\n```\n\n' : ' ';
}
/** `count` pieces of `size` bytes, each carrying a marker that names it on every stage. */
function fragments(turn, count, size) {
  return Array.from({ length: count }, (_, index) => {
    const marker = `t${turn}f${String(index).padStart(5, '0')}`;
    let text = opening(index) + marker;
    for (let word = index * 7; text.length < size; word++) text += ' ' + WORDS[word % (WORDS.length - 1)];
    return { marker, text: text.slice(0, size).replace(/\s$/, '.') };
  });
}
/** Fixed but uneven pauses, so approvals do not fall into step with a polling interval. */
const pause = index => 200 + (index * 311) % 500;

const SCENARIOS = {
  short: { title: 'Short reply (2 KB)', turns: 12, plan: turn => ({ lead_ms: 300 + (turn * 137) % 500, tail_ms: 1500, interval_ms: 40, fragments: fragments(turn, 64, 32) }) },
  long: { title: 'Long reply (64 KB)', turns: 1, plan: turn => ({ lead_ms: 500, tail_ms: 5000, interval_ms: 20, fragments: fragments(turn, 2048, 32) }) },
  approval: { title: 'Approval card', turns: 1, plan: turn => ({ lead_ms: 500, approvals: Array.from({ length: 30 }, (_, index) => ({ marker: `t${turn}a${String(index).padStart(5, '0')}`, gap_ms: pause(index) })) }) },
};
const chosen = options['live-output-ui'] || liveOutputLoad ? [] : options.scenario.split(',');
for (const name of chosen) assert(SCENARIOS[name], `unknown scenario "${name}"; use ${Object.keys(SCENARIOS).join(', ')}`);

// ---- What the page records -------------------------------------------------------------------------------

/** Runs in the page before its own scripts. Reads only what changed, so watching a long reply stays cheap. */
function watchPage() {
  const probe = window.latencyProbe = { painted: {}, clicked: 0, tasks: [], feedSeen: false, expansions: 0 };
  const pending = new Map();
  const channel = new MessageChannel();
  let frame = false;
  if (!PerformanceObserver.supportedEntryTypes.includes('longtask')) throw new Error('This browser does not report long tasks');
  new PerformanceObserver(list => { for (const task of list.getEntries()) probe.tasks.push([performance.timeOrigin + task.startTime, task.duration]); }).observe({ type: 'longtask', buffered: true });
  addEventListener('click', event => { if (event.isTrusted) probe.clicked = Date.now(); }, true);
  const shown = (marker, node, feed) => {
    if (!node.isConnected) return false;
    let box;
    if (node.nodeType === Node.TEXT_NODE) {
      const offset = node.data.indexOf(marker);
      if (offset < 0) return false;
      const range = document.createRange();
      range.setStart(node, offset);
      range.setEnd(node, offset + marker.length);
      box = [...range.getClientRects()].find(rect => rect.width && rect.height);
    } else box = node.getBoundingClientRect();
    if (!box?.width || !box.height) return false;
    // What is really on top there: clipped, folded, covered or scrolled-away text does not count.
    const top = document.elementFromPoint(box.left + Math.min(4, box.width / 2), box.top + box.height / 2);
    const own = node.nodeType === Node.TEXT_NODE ? node.parentElement : node;
    return !!top && feed.contains(top) && (own.contains(top) || top.contains(own));
  };
  const afterFrame = () => {
    frame = false;
    const now = Date.now(), feed = document.querySelector('.conversation-feed');
    const entries = [...pending];
    // Text grows downwards: once its newest piece is visible, the pieces before it were drawn in the same frame.
    let last = -1;
    for (let i = entries.length - 1; i >= 0 && feed; i--) {
      const [marker, node] = entries[i];
      if (marker.includes('a')) {
        if (shown(marker, node, feed)) { probe.painted[marker] = now; pending.delete(marker); }
      } else if (last === -1 && shown(marker, node, feed)) last = i;
    }
    for (const [marker] of entries.slice(0, last + 1)) if (pending.delete(marker)) probe.painted[marker] = now;
    if (pending.size) nextFrame();
  };
  const nextFrame = () => {
    if (frame) return;
    frame = true;
    requestAnimationFrame(() => {
      const newestText = [...pending.values()].at(-1);
      const collapsed = newestText?.parentElement?.closest('[inert][id]');
      const expand = collapsed?.parentElement?.querySelector(`button[aria-controls="${CSS.escape(collapsed.id)}"][aria-expanded="false"]`);
      if (expand) { probe.expansions++; expand.click(); }
      const feed = document.querySelector('.conversation-feed');
      if (feed && feed.scrollHeight - feed.clientHeight - feed.scrollTop > 1) feed.scrollTop = feed.scrollHeight;
      channel.port2.postMessage(0);
    });
  };
  channel.port1.onmessage = afterFrame;
  const note = (text, node) => {
    for (const [marker] of text.matchAll(/t\d+f\d{5}/g)) if (!(marker in probe.painted)) pending.set(marker, node);
  };
  const texts = node => {
    if (node.nodeType === Node.TEXT_NODE) return note(node.data, node);
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) note(walker.currentNode.data, walker.currentNode);
  };
  new MutationObserver(changes => {
    const feed = document.querySelector('.conversation-feed');
    if (!feed) return;
    probe.feedSeen = true;
    for (const { type, target, addedNodes } of changes) {
      if (!feed.contains(target)) continue;
      if (type === 'characterData') texts(target);
      else addedNodes.forEach(texts);
    }
    for (const card of feed.querySelectorAll('[data-pending-decision]')) {
      const marker = /t\d+a\d{5}/.exec(card.textContent)?.[0], button = card.querySelector('button:not([data-raw-toggle]):enabled');
      if (marker && button && !(marker in probe.painted)) pending.set(marker, button);
    }
    if (pending.size) nextFrame();
  }).observe(document, { subtree: true, childList: true, characterData: true });
}

// ---- Numbers ---------------------------------------------------------------------------------------------

const round = value => Math.round(value * 10) / 10;
/** Nearest-rank percentiles; a missing or impossible value is an error, not a gap. */
function summary(values, what) {
  assert(values.length && values.every(Number.isFinite), `${what}: a time is missing`);
  // Clock readings are whole milliseconds, so neighbouring stages may overlap by one or two.
  assert(Math.min(...values) > -5, `${what}: ${Math.min(...values)} ms, the clocks disagree`);
  const sorted = [...values].sort((a, b) => a - b), at = share => round(sorted[Math.ceil(share * sorted.length) - 1]);
  return { samples: sorted.length, p50: at(0.5), p95: at(0.95), max: at(1) };
}
const spread = values => (Math.max(...values) - Math.min(...values)) / Math.min(...values);

function watchCpu() {
  const read = () => cpus().reduce((all, { times }) => { const total = Object.values(times).reduce((a, b) => a + b); return { idle: all.idle + times.idle, total: all.total + total }; }, { idle: 0, total: 0 });
  const loads = [];
  let before = read();
  const timer = setInterval(() => { const now = read(); if (now.total > before.total) loads.push(100 * (1 - (now.idle - before.idle) / (now.total - before.total))); before = now; }, 1000).unref();
  return () => { clearInterval(timer); assert(loads.length, 'CPU load could not be read'); return { average_percent: round(loads.reduce((a, b) => a + b) / loads.length), max_percent: round(Math.max(...loads)), logical_cpus: cpus().length }; };
}

// ---- Isolated server, Runner and browser -----------------------------------------------------------------

const evidenceName = liveOutputLoad ? 'live-output-load' : options['live-output-ui'] ? 'live-output-ui' : 'conversation-latency';
const output = await evidence(databaseUrl || liveOutputLoad ? `${evidenceName}-${database}` : evidenceName);
const work = liveOutputLoad ? join(output, 'work') : await mkdtemp(join(tmpdir(), 'conversation-latency-'));
if (liveOutputLoad) await mkdir(work);
const fake = join(work, 'cli'), home = join(work, 'home');
const processes = [], logs = [];
let browser, apiContext, closing;
async function stop({ process: child }) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const ended = once(child, 'exit');
  child.kill();
  await ended;
}
/** Ends only what this script started, by handle. */
function close() {
  return closing ??= (async () => {
    await browser?.close().catch(() => {});
    await apiContext?.dispose().catch(() => {});
    for (const started of processes.reverse()) await stop(started);
    for (const log of logs) { await log.file.close(); await copyFile(log.path, join(output, log.name)).catch(() => {}); }
    await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  })();
}
for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => void close().finally(() => process.exit(130)));

async function wait(what, check, seconds = 60) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    for (const { name, process: child } of processes) assert(child.exitCode === null && child.signalCode === null, `${name} stopped unexpectedly; see ${join(output, name + '.log')}`);
    const value = await check();
    if (value) return value;
    assert(Date.now() < end, `timed out after ${seconds}s: ${what}`);
    await new Promise(done => setTimeout(done, 100));
  }
}
async function start(name, args, env) {
  const path = join(work, `${name}.log`), file = await open(path, 'a');
  logs.push({ name: `${name}.log`, path, file });
  const child = spawn(builtBinary(name), args, { env, windowsHide: true, stdio: ['ignore', file.fd, file.fd] });
  child.on('error', () => {});
  processes.push({ name, process: child });
  await once(child, 'spawn');
}
/** This environment without Ferry settings, and with `set` winning whatever the case of the inherited names. */
function environment(set) {
  const taken = new Set(Object.keys(set).map(key => key.toUpperCase()));
  return { ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^FERRY_/i.test(key) && !taken.has(key.toUpperCase()))), ...set };
}
async function installFakeCli() {
  const target = windows ? join(fake, 'node_modules/@openai/codex') : fake;
  await mkdir(target, { recursive: true });
  await copyFile(join(repo, 'e2e/lib/fixtures/streaming-codex.mjs'), join(target, 'streaming-codex.mjs'));
  if (windows) await writeFile(join(target, 'package.json'), JSON.stringify({ name: '@openai/codex', version: '0.0.0', bin: { codex: 'streaming-codex.mjs' } }));
  else { await writeFile(join(target, 'codex'), '#!/usr/bin/env node\nimport("./streaming-codex.mjs");\n'); await chmod(join(target, 'codex'), 0o755); }
  return target;
}

async function deploy() {
  const listener = createServer();
  await new Promise(done => listener.listen(0, '127.0.0.1', done));
  const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
  await new Promise(done => listener.close(done));
  const data = join(work, 'server'), records = await installFakeCli();
  for (const path of [data, home, join(home, 'AppData/Roaming'), join(home, 'AppData/Local')]) await mkdir(path, { recursive: true });
  await start('ferry-server', [], environment({
    FERRY_BIND: bind, FERRY_DATA_DIR: data,
    ...(databaseUrl ? { FERRY_DATABASE_URL: databaseUrl, FERRY_MASTER_KEY: randomBytes(32).toString('hex') } : {}),
  }));
  await wait('server start', async () => (await fetch(`${origin}/api/status`).catch(() => undefined))?.ok,
    databaseUrl ? 180 : 60);
  let context, newClient;
  if (liveOutputLoad) {
    const { request } = await import('playwright');
    newClient = () => request.newContext();
    apiContext = await newClient();
  } else {
    browser = await launchBrowser();
    context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: 'en-US' });
  }
  const clientApi = request => async (path, body, method = body ? 'POST' : 'GET') => {
    const response = await request.fetch(`${origin}/api${path}`, { method, headers: { 'X-Ferry-Request': '1' }, ...(body ? { data: body } : {}) });
    try {
      if (!response.ok()) assert.fail(`${method} ${path}: ${response.status()} ${await response.text()}`);
      return response.status() === 204 ? null : await response.json();
    } finally { await response.dispose(); }
  };
  const api = clientApi(apiContext ?? context.request);
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-latency-probe', token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
  const workspace = await api('/workspaces', { name: 'Latency probe', slug: 'latency-probe' }), root = `/workspaces/${workspace.id}`;
  const host = await api(`${root}/nodes`, { name: 'Probe Runner', connection: 'runner', runner_auto_update: 'off' });
  const { token } = await api(`${root}/runner-tokens`, { host_id: host.id });
  // Its own home and a short search path: no installed CLI, login or user setting is reachable.
  const system = windows ? [join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin'];
  await start('ferry-runner', ['--server', origin, '--token', token, '--state-dir', join(work, 'runner')], environment({
    PATH: [fake, dirname(process.execPath), ...system].join(delimiter), HOME: home, USERPROFILE: home, APPDATA: join(home, 'AppData/Roaming'), LOCALAPPDATA: join(home, 'AppData/Local'),
  }));
  await wait('Runner online', async () => (await api(`${root}/nodes/${host.id}`)).state === 'online');
  const me = await api('/me');
  const model = await api(`${root}/ai-models`, { name: 'Stand-in CLI', kind: 'cli', runtime: 'codex', models: ['stand-in'], default_model: 'stand-in', hosts: [host.id], state: 'enabled' });
  const agent = await api(`${root}/ai-agents`, { name: 'Stand-in', model_profile_id: model.id, runtime: 'codex', model: '', host_id: host.id, owner_id: me.user.id, cwd: '', permission: 'on_request', visibility: 'workspace', state: 'enabled' });
  const { status } = await api(`${root}/ai-agents/${agent.id}/probes`, {});
  assert(!status.error && status.version === 'codex-cli 0.0.0-latency-probe', `the Runner did not find the stand-in CLI: ${JSON.stringify(status)}`);
  return { origin, context, api, apiContext, newClient, clientApi, root, agent, records };
}

// ---- One run of one scenario -----------------------------------------------------------------------------

/** Requests of the page, and when it received each event sequence, by response or by push. */
async function watchNetwork(page, conversation) {
  const session = await page.context().newCDPSession(page);
  const requests = new Map(), received = new Map(), receivedApprovals = new Map(), pushed = {}, reads = [];
  let offset;
  // Body reads can resolve out of order. Keep the request that actually finished first.
  const first = (map, key, request) => {
    if (request.finished < (map.get(key)?.finished ?? Infinity)) map.set(key, request);
  };
  const arrival = (items, request) => { for (const { sequence } of items ?? []) first(received, sequence, request); };
  const clock = timestamp => (timestamp + offset) * 1000;
  session.on('Network.requestWillBeSent', ({ requestId, request, timestamp, wallTime }) => {
    offset ??= wallTime - timestamp;
    const { pathname } = new URL(request.url);
    if (pathname.startsWith('/api/')) requests.set(requestId, { at: wallTime * 1000, path: pathname, name: `${request.method} ${pathname.replace(conversation, '').replace(/\d{3,}/g, ':id') || '/'}` });
    if (request.method !== 'GET') return;
    const channel = pathname === conversation ? 'snapshot' : pathname === conversation + '/live' ? 'live' : pathname === conversation + '/events' ? 'events' : null;
    if (channel) Object.assign(requests.get(requestId), { channel, sent: clock(timestamp) });
  });
  session.on('Network.responseReceived', ({ requestId, response, timestamp }) => {
    const request = requests.get(requestId);
    if (!request?.channel) return;
    // responseReceived can be dispatched after a small body has finished.
    const timing = response.timing;
    request.firstByte = timing?.receiveHeadersStart >= 0
      ? clock(timing.requestTime) + timing.receiveHeadersStart : clock(timestamp);
  });
  session.on('Network.loadingFailed', ({ requestId, timestamp }) => {
    const request = requests.get(requestId);
    if (request?.channel) request.failed = clock(timestamp); // changed can abort a refresh
  });
  session.on('Network.loadingFinished', ({ requestId, timestamp }) => {
    const request = requests.get(requestId);
    if (!request?.channel) return;
    request.finished = clock(timestamp);
    reads.push(session.send('Network.getResponseBody', { requestId }).then(({ body }) => {
      const data = JSON.parse(body);
      arrival(data.items, request);
      // The card is also rendered from the conversation snapshot's decisions.
      for (const turn of data.turns ?? []) for (const decision of Object.values(turn.decisions ?? {})) {
        for (const [marker] of (JSON.stringify(decision.input) ?? '').matchAll(/t\d+a\d{5}/g)) first(receivedApprovals, marker, request);
      }
    }));
  });
  session.on('Network.eventSourceMessageReceived', ({ timestamp, eventName, data }) => {
    pushed[eventName] = (pushed[eventName] ?? 0) + 1;
    if (eventName === 'events') arrival(JSON.parse(data).items, { channel: 'push', finished: clock(timestamp) });
  });
  await session.send('Network.enable', { maxTotalBufferSize: 200_000_000 });
  return { requests, received, receivedApprovals, pushed, settle: () => Promise.all(reads) };
}

/** Partition each stored-to-received interval before taking percentiles. All times in ms. */
function approvalDelivery(items, requests) {
  const refreshes = [...requests.values()].filter(r => r.channel).sort((a, b) => a.sent - b.sent);
  const channels = {};
  const samples = items.map(({ marker, stored, received, delivery }) => {
    const { channel, sent, finished } = delivery;
    if (channel === 'push') { // no request belongs to it, so the whole interval is the push's
      const total = round(received - stored);
      channels.push = (channels.push ?? 0) + 1;
      return { marker, channel, stored, finished: round(finished), stored_to_browser: total, parts: { poll_wait: 0, earlier_requests: 0, to_first_byte: 0, body: 0, push: total } };
    }
    assert(Number.isFinite(sent) && Number.isFinite(delivery.firstByte), marker + ': missing delivery request timing');
    const firstByte = Math.max(sent, Math.min(delivery.firstByte, finished));
    channels[channel] = (channels[channel] ?? 0) + 1;

    // Union earlier GETs, including a live read before a snapshot and cancelled
    // refreshes. A late abort notification cannot charge time past the new send.
    let cursor = stored, poll = 0, earlier = 0;
    for (const request of refreshes) {
      if (request.sent >= sent) break;
      const end = Math.min(sent, request.finished ?? request.failed ?? sent);
      if (end <= cursor) continue;
      const start = Math.max(cursor, request.sent);
      poll += start - cursor;
      earlier += end - start;
      cursor = end;
    }
    poll += Math.max(0, sent - cursor);
    // Keep full request timings separately. Only the suffix after storage counts.
    const parts = {
      poll_wait: round(poll), earlier_requests: round(earlier),
      to_first_byte: round(Math.max(0, firstByte - Math.max(sent, stored))),
      body: round(Math.max(0, finished - Math.max(firstByte, stored))), push: 0,
    };
    const total = round(received - stored);
    assert(Math.abs(Object.values(parts).reduce((a, b) => a + b, 0) - total) <= 1,
      marker + ': approval delivery parts disagree with stored-to-browser time');
    return {
      marker, channel, stored, sent: round(sent), first_byte: round(firstByte), finished: round(finished),
      request_ms: round(finished - sent), stored_to_browser: total, parts,
    };
  });
  const parts = Object.fromEntries(Object.keys(samples[0].parts).map(key => [key, summary(samples.map(s => s.parts[key]), key)]));
  const requested = samples.filter(s => s.channel !== 'push');
  return { channels, parts, request_ms: requested.length ? summary(requested.map(s => s.request_ms), 'delivery request') : null, samples };
}

/** The page's clock against this process's, from the fastest of several exchanges. */
async function clockOffset(page) {
  let best = { trip: Infinity };
  for (let index = 0; index < 10; index++) {
    const before = Date.now(), there = await page.evaluate(() => Date.now()), after = Date.now();
    if (after - before < best.trip) best = { trip: after - before, offset: there - (before + after) / 2 };
  }
  assert(Math.abs(best.offset) <= best.trip / 2 + 2, `the browser clock differs by ${best.offset} ms`);
  return best.offset;
}

const plans = {};
let turnNumber = 0;
async function measure(name, { origin, context, api, root, agent, records }) {
  const scenario = SCENARIOS[name];
  const conversation = `${root}/conversations/${(await api(`${root}/conversations`, { agent_id: agent.id, title: `Latency ${name}` })).id}`;
  const page = await context.newPage(), errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(watchPage);
  const network = await watchNetwork(page, `/api${conversation}`);
  await page.goto(`${origin}/en-US${conversation}`);
  const box = page.getByLabel('Message', { exact: true }), sendButton = page.getByRole('button', { name: /^Send \((?:Ctrl\+)?Enter\)$/ });
  await box.waitFor();
  await page.waitForFunction(() => window.latencyProbe.feedSeen);
  await clockOffset(page);
  await page.waitForTimeout(1500); // the page's own start-up is not part of any figure
  const { instance_id } = await api('/platform/monitor/database');
  await api('/platform/monitor/database/sql/reset', { instance_id });
  const stopCpu = watchCpu(), began = Date.now(), turns = [];
  for (let index = 0; index < scenario.turns; index++) {
    const number = ++turnNumber, plan = plans[number] = scenario.plan(number);
    await writeFile(join(records, 'plan.json'), JSON.stringify(plans));
    const markers = (plan.fragments ?? plan.approvals).map(item => item.marker);
    await box.fill(`probe-turn-${number}`);
    await sendButton.click();
    const clicked = await page.evaluate(() => window.latencyProbe.clicked);
    if (plan.approvals) for (const marker of markers) {
      await page.waitForFunction(id => id in window.latencyProbe.painted, marker, { timeout: 30_000, polling: 50 }).catch(() => { throw new Error(`approval ${marker} never became visible`); });
      await page.locator('[data-pending-decision]').filter({ hasText: marker }).getByRole('button', { name: 'Allow', exact: true }).click();
    }
    const budget = 60 + (plan.fragments?.length ?? 0) * (plan.interval_ms ?? 0) / 1000;
    const record = await wait(`turn ${number} finishing in the CLI`, async () => { try { return JSON.parse(await readFile(join(records, `${number}.json`), 'utf8')); } catch { return undefined; } }, budget);
    await sendButton.waitFor({ timeout: 30_000 });
    await page.waitForFunction(ids => ids.every(id => id in window.latencyProbe.painted), markers, { timeout: 5000 }).catch(error => {
      if (error.name !== 'TimeoutError') throw error;
    });
    const { painted, visibleInDom } = await page.evaluate(ids => {
      const { painted } = window.latencyProbe;
      const text = document.querySelector('.conversation-feed')?.textContent ?? '';
      return { painted: ids.map(id => painted[id] ?? null), visibleInDom: ids.filter(id => text.includes(id)).length };
    }, markers);
    const missing = markers.filter((_, at) => painted[at] === null);
    if (missing.length) await page.screenshot({ path: join(output, 'visibility-failure.png') });
    assert(!missing.length, `${missing.length} of ${markers.length} pieces never became visible, first ${missing[0]} (${visibleInDom} present in the final DOM)`);
    turns.push({ clicked, started: record.started, asked: record.asked, items: record.items.map(([marker, written], at) => { assert.equal(marker, markers[at]); return { marker, written, painted: painted[at] }; }) });
  }
  const seconds = (Date.now() - began) / 1000, cpu = stopCpu();
  const database = await api('/platform/monitor/database');
  await clockOffset(page);
  await network.settle();
  const { tasks, expansions } = await page.evaluate(() => window.latencyProbe);
  assert.deepEqual(errors, [], 'the page reported errors');
  await page.close();

  // When the server stored each piece; read afterwards, so reading costs the run nothing.
  const stored = new Map(), transactions = [];
  for (let after = 0, more = true; more;) {
    const batch = await api(`${conversation}/events?after=${after}`);
    for (const { sequence, event, created_at } of batch.items) {
      transactions.push(created_at);
      const text = event.type === 'text' && !event.replace ? event.text : event.type === 'approval' ? JSON.stringify(event.input) : '';
      for (const [marker] of text.matchAll(/t\d+[fa]\d{5}/g)) if (!stored.has(marker)) stored.set(marker, { sequence, at: created_at });
    }
    ({ next: after, has_more: more } = batch);
  }
  const items = turns.flatMap(turn => turn.items);
  for (const item of items) {
    const row = stored.get(item.marker);
    assert(row, `${item.marker} is not in the conversation's events`);
    item.stored = row.at;
    const event = network.received.get(row.sequence), snapshot = network.receivedApprovals.get(item.marker);
    item.delivery = snapshot && (!event || snapshot.finished < event.finished) ? snapshot : event;
    item.received = item.delivery?.finished;
    assert(Number.isFinite(item.received), `the arrival of ${item.marker} in the browser was not seen`);
  }
  // Counted only while output flows: from the first piece written to the last one painted, turn by turn.
  const windows = turns.map(({ items }) => [items[0].written, Math.max(...items.map(item => item.painted))]);
  const during = at => windows.some(([from, to]) => at >= from && at <= to);
  const flowing = windows.reduce((total, [from, to]) => total + (to - from) / 1000, 0);
  const counted = [...network.requests.values()].filter(request => during(request.at)), byPath = {};
  for (const { name } of counted) byPath[name] = (byPath[name] ?? 0) + 1;
  assert(counted.length || Object.keys(network.pushed).length, 'no request or push was seen while output flowed');
  const statements = { read: 0, write: 0 };
  for (const { template, count } of database.sql) if (/^\s*(insert|update|delete|replace)\b/i.test(template)) statements.write += count; else if (/^\s*(select|with)\b/i.test(template)) statements.read += count;
  assert(statements.write, 'the server reported no database writes');
  const busy = tasks.filter(([at]) => during(at)).map(([, duration]) => duration);
  const stage = (from, to) => summary(items.map(item => item[to] - item[from]), `${name} ${from} to ${to}`);
  const first = turns.map(turn => ({ ...turn, written: turn.items[0].written, painted: turn.items[0].painted }));
  return {
    seconds: round(seconds), cpu, expansions,
    ...(name === 'approval' ? { approval_delivery: approvalDelivery(items, network.requests) } : {}),
    cli_to_screen: stage('written', 'painted'),
    stages: { cli_to_stored: stage('written', 'stored'), stored_to_browser: stage('stored', 'received'), browser_to_screen: stage('received', 'painted') },
    first: {
      cli_to_screen: summary(first.map(turn => turn.painted - turn.written), `${name} first output`),
      send_to_screen: summary(first.map(turn => turn.painted - turn.clicked), `${name} send to first output`),
      send_to_cli_start: summary(first.map(turn => turn.started - turn.clicked), `${name} send to CLI start`),
      cli_start_to_prompt: summary(first.map(turn => turn.asked - turn.started), `${name} CLI start to prompt`),
    },
    output_seconds: round(flowing),
    http: { requests: counted.length, per_second: round(counted.length / flowing), by_path: byPath, pushed_events: network.pushed },
    database: {
      event_transactions_per_second: round(transactions.filter(during).length / flowing),
      write_statements_per_second: round(statements.write / seconds), read_statements_per_second: round(statements.read / seconds),
      // The monitor skips a statement when busy, so the two rates above are then slightly low.
      statements_not_counted: database.sql_skipped,
    },
    // Tasks under 50 ms are not reported by the browser: null means none reached it.
    main_thread: { longest_task_ms: busy.length ? round(Math.max(...busy)) : null, tasks_over_50_ms: busy.length, blocked_percent: round(busy.reduce((a, b) => a + b, 0) / flowing / 10) },
  };
}

// ---- Repeat, judge, report -------------------------------------------------------------------------------

const AGREE = { p50: result => result.cli_to_screen.p50, p95: result => result.cli_to_screen.p95 };
function stability(results) {
  if (results.length < 3) return { assessed: false };
  const latest = results.slice(-3), spreads = Object.fromEntries(Object.entries(AGREE).map(([key, pick]) => [key, round(100 * spread(latest.map(pick)))]));
  return { assessed: true, stable: spreads.p95 <= TOLERANCE * 100, runs: latest.length, tolerance_percent: TOLERANCE * 100, spread_percent: spreads };
}
const middle = values => { const sorted = [...values].sort((a, b) => a - b); return sorted[Math.floor((sorted.length - 1) / 2)]; };
/** The figures people compare, each the median of the runs that count. */
function headline(results) {
  const latest = results.slice(-3), pick = read => { const values = latest.map(read); return values.includes(null) ? null : middle(values); };
  return {
    p50: pick(r => r.cli_to_screen.p50), p95: pick(r => r.cli_to_screen.p95), max: pick(r => r.cli_to_screen.max),
    first_p50: pick(r => r.first.cli_to_screen.p50), send_to_first_p50: pick(r => r.first.send_to_screen.p50),
    stored_p95: pick(r => r.stages.cli_to_stored.p95), browser_p95: pick(r => r.stages.stored_to_browser.p95), screen_p95: pick(r => r.stages.browser_to_screen.p95),
    requests: pick(r => r.http.requests), requests_s: pick(r => r.http.per_second), event_tx_s: pick(r => r.database.event_transactions_per_second), writes_s: pick(r => r.database.write_statements_per_second),
    longest_task: pick(r => r.main_thread.longest_task_ms), blocked_pct: pick(r => r.main_thread.blocked_percent), cpu_pct: pick(r => r.cpu.average_percent),
  };
}
const build = async name => ({ path: builtBinary(name), sha256: createHash('sha256').update(await readFile(builtBinary(name))).digest('hex') });
const git = (...args) => execFileSync('git', args, { cwd: repo, encoding: 'utf8', windowsHide: true }).trim();

const file = resolve(options.out ?? join(output, 'result.json'));
const report = { schema: 1, status: 'failed', measured_at: new Date().toISOString(), scenarios: {} };
try {
  // A result is comparable only with the same plan, so the plan is part of it.
  const earlier = options.compare && JSON.parse(await readFile(resolve(options.compare), 'utf8'));
  if (earlier) assert(earlier.schema === report.schema && earlier.status === 'measured', `${options.compare} is not a completed result of this script`);
  report.checkout = git('rev-parse', 'HEAD');
  report.programs = { server: await build('ferry-server'), runner: await build('ferry-runner') };
  const stage = await deploy();
  report.system = { platform: platform(), release: release(), cpu: cpus()[0].model.trim(), logical_cpus: cpus().length, node: process.version, browser: browser?.version() ?? null, database };
  if (liveOutputLoad) {
    const { measureLiveOutputLoad } = await import('./live-output-load.mjs');
    report.live_output_load = {};
    await measureLiveOutputLoad(stage, wait, database, logs, report.live_output_load);
  }
  if (options['live-output-ui']) {
    const { verifyLiveOutput } = await import('./test-live-output-ui.mjs');
    report.live_output = await verifyLiveOutput(stage, wait, liveOutputSeconds);
    for (const { path } of logs) assert(!/live-sample-\d{4}|LATE_OUTPUT_MUST_NOT_APPEAR/.test(await readFile(path, 'utf8')),
      'command output appeared in a process log');
    console.log('Live output latency (ms):', report.live_output);
  }
  for (const name of chosen) {
    const { title, turns, plan } = SCENARIOS[name], results = [], sample = plan(1);
    const pieces = (sample.fragments ?? sample.approvals).length;
    const entry = report.scenarios[name] = { title, plan: { turns, pieces, interval_ms: sample.interval_ms ?? null, reply_bytes: sample.fragments?.reduce((total, item) => total + Buffer.byteLength(item.text), 0) ?? null }, runs: results };
    while (results.length < runs || (results.length < maxRuns && !stability(results).stable)) {
      const result = await measure(name, stage);
      results.push(result);
      console.log(`${title}, run ${results.length}: p50 ${result.cli_to_screen.p50} ms, p95 ${result.cli_to_screen.p95} ms, max ${result.cli_to_screen.max} ms, ${result.seconds}s, CPU ${result.cpu.average_percent}%`);
    }
    entry.stability = stability(results);
    entry.headline = headline(results);
    await writeFile(file, JSON.stringify({ ...report, status: 'partial' }, null, 2) + '\n');
  }
  report.status = 'measured';
  console.table(Object.fromEntries(Object.entries(report.scenarios).map(([name, entry]) => [name, entry.headline])));
  for (const [name, { stability: verdict }] of Object.entries(report.scenarios))
    console.log(`${name}: ${verdict.assessed ? `last three runs differ by ${verdict.spread_percent.p50}% (p50) and ${verdict.spread_percent.p95}% (p95): ${verdict.stable ? 'stable' : 'NOT stable'}` : 'stability not assessed, use --runs 3'}`);
  if (earlier) for (const [name, { plan, headline: now }] of Object.entries(report.scenarios)) {
    const before = earlier.scenarios[name];
    if (!before) { console.log(`${name}: not in ${options.compare}`); continue; }
    assert.deepEqual(plan, before.plan, `${name}: the earlier result used a different plan`);
    console.log(`\n${name}, before and now`);
    console.table(Object.fromEntries(Object.keys(now).map(key => [key, { before: before.headline[key], now: now[key] }])));
  }
} catch (error) {
  report.status = 'failed';
  report.error = error.message;
  console.error(`Not measured: ${error.stack}`);
  process.exitCode = 1;
} finally {
  await close();
  await writeFile(file, JSON.stringify(report, null, 2) + '\n');
  console.log(`Result: ${file}`);
}
