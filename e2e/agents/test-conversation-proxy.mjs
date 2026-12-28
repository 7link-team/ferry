/** A10: [--part caddy|nginx|buffer|tabs]. Installed proxies only, no downloads. */
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { acceptance, percentile, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const pieces = n => Array.from({ length: n }, (_, marker) => ({ marker, text: 'p' + String(marker).padStart(4, '0') }));
const reply = fragments => fragments.map(f => f.text).join('');
// Two replies are two messages with a name and a time between them: compare the numbered pieces.
async function visible(page, text, timeout = 12000) {
  const shown = text => document.querySelector('.conversation-feed')?.innerText.match(/p\d{4}/g)?.join('') === text;
  await page.waitForFunction(shown, text, { timeout });
  await page.waitForTimeout(300);
  assert(await page.evaluate(shown, text), 'incomplete or duplicated text');
}

async function watch(page, origin, path, measure = false) {
  await page.addInitScript(({ path, measure }) => {
    const Native = window.EventSource;
    window.connections = [];
    window.arrivals = [];
    window.painted = {};
    window.revisions = [];
    window.EventSource = class extends Native {
      constructor(url, options) {
        super(url, options);
        if (!String(url).includes(path + '/changes?')) return;
        window.connections.push(this);
        if (measure) for (const kind of ['ready', 'changed']) {
          this.addEventListener(kind, event => window.revisions.push([Date.now(), kind, event.data]));
        }
        this.addEventListener('events', e => {
          const at = Date.now(), batch = JSON.parse(e.data);
          this.cursor = batch.next;
          for (const item of batch.items) {
            if (item.event.type === 'text' && !item.event.replace) {
              window.arrivals.push({ text: item.event.text, created: item.created_at, received: at,
                latency: at - item.created_at });
            }
          }
        });
      }
    };
    if (!measure) return;
    const sample = () => {
      requestAnimationFrame(sample);
      const feed = document.querySelector('.conversation-feed');
      if (!feed) return;
      feed.scrollTop = feed.scrollHeight;
      const walker = document.createTreeWalker(feed, NodeFilter.SHOW_TEXT);
      for (let node; (node = walker.nextNode());) {
        for (const match of node.data.matchAll(/p\d{4}/g)) {
          if (match[0] in window.painted) continue;
          const range = document.createRange();
          range.setStart(node, match.index);
          range.setEnd(node, match.index + match[0].length);
          const box = range.getClientRects()[0];
          if (box?.width && node.parentElement.contains(document.elementFromPoint(box.left + 1, box.top + box.height / 2))) {
            window.painted[match[0]] = Date.now();
          }
        }
      }
    };
    requestAnimationFrame(sample);
  }, { path, measure });
  await page.goto(origin + '/en-US' + path, { waitUntil: 'domcontentloaded', timeout: 12000 });
  await page.waitForFunction(() => window.connections.length > 0, null, { timeout: 10000 });
}

async function buffered({ origin, room, send, pageFor }) {
  const path = await room(), page = await pageFor();
  let began, bytes = 0;
  const polls = [];
  const proxy = createServer((req, res) => {
    const changes = req.url.startsWith('/api' + path + '/changes?');
    if (changes) began ??= Date.now();
    const upstream = request(origin + req.url, { method: req.method, headers: req.headers }, response => {
      const chunks = [];
      response.on('data', chunk => {
        chunks.push(chunk);
        if (changes) bytes += chunk.length;
      });
      response.on('end', () => {
        if (req.url.startsWith('/api' + path + '/live?') && response.statusCode === 200) polls.push(Date.now());
        res.writeHead(response.statusCode, response.headers);
        res.end(Buffer.concat(chunks));
      });
      response.on('error', () => res.destroy());
    });
    res.on('close', () => upstream.destroy());
    upstream.on('error', () => res.destroy());
    req.pipe(upstream);
  });
  proxy.listen(0, '127.0.0.1');
  await once(proxy, 'listening');
  try {
    await watch(page, 'http://127.0.0.1:' + proxy.address().port, path);
    await wait('withheld upstream SSE', () => bytes > 0);
    const fragments = pieces(40);
    const start = Date.now();
    await send(path, { fragments, interval_ms: 180 });
    await wait('repeated live polling', () => polls.filter(t => t > start + 1000).length >= 3, 25000);
    const fallback = polls.filter(t => t > start + 1000)[2] - began;
    assert(fallback <= 25000, 'polling fallback exceeded 25 s');
    await visible(page, reply(fragments));
    assert(await page.evaluate(() => window.connections.every(s => s.cursor === undefined)), 'buffer leaked an events page');
    console.log('A10 whole-response buffer', { fallback_ms: fallback, bytes });
  } finally {
    await page.close();
    proxy.close();
    proxy.closeAllConnections();
  }
}

// Headless Chromium keeps background tabs visible. Drive Page Visibility explicitly,
// while keeping seven real pages on the same HTTP/1.1 socket pool.
async function hide(page, hidden) {
  await page.evaluate(hidden => {
    Object.defineProperty(document, 'hidden', { configurable: true, value: hidden });
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: hidden ? 'hidden' : 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

async function tabs({ origin, room, send, pageFor, db }) {
  const path = await room(), first = await pageFor({ multiPage: true });
  const pages = [first];
  const prefix = [{ marker: 0, text: 'p9999' }];
  await watch(first, origin, path);
  await first.waitForFunction(() => window.connections.at(-1).cursor === 0);
  const turn = await send(path, { fragments: prefix, interval_ms: 0 });
  await visible(first, reply(prefix));
  await wait('prefix completed', () => db.prepare('SELECT state FROM ai_turns WHERE id=?').get(turn.id).state === 'completed');
  const last = db.prepare('SELECT MAX(sequence) AS n FROM ai_events WHERE turn_id=?').get(turn.id).n;
  await first.waitForFunction(last => window.connections.at(-1).cursor === last, last);
  const cursor = await first.evaluate(() => window.connections.at(-1).cursor);
  for (let i = 1; i <= 6; i++) {
    await hide(pages.at(-1), true);
    assert(await pages.at(-1).evaluate(() => document.hidden && window.connections.every(s => s.readyState === EventSource.CLOSED)));
    const page = await first.context().newPage();
    pages.push(page);
    await watch(page, origin, path);
    await page.waitForFunction(() => window.connections.at(-1).cursor > 0, null, { timeout: 8000 });
  }
  const current = pages.at(-1);
  assert(await current.evaluate(() => !document.hidden && performance.getEntriesByType('navigation')[0].nextHopProtocol === 'http/1.1'));
  const fragments = pieces(12), text = reply([...prefix, ...fragments]);
  await send(path, { fragments, interval_ms: 160 });
  await visible(current, text);
  await hide(current, true);
  await hide(first, false);
  await first.waitForFunction(cursor => window.connections.at(-1).cursor > cursor, cursor);
  const after = await first.evaluate(() => new URL(window.connections.at(-1).url).searchParams.get('after'));
  assert.equal(after, String(cursor));
  await visible(first, text);
  console.log('A10 HTTP/1.1 seven tabs', { resumed: cursor });
}

async function installed({ origin, room, pageFor, send, work, start, freeBind, record }, name) {
  const bind = await freeBind();
  await mkdir(join(work, 'logs'));
  // The Windows package puts its request buffers beneath prefix/temp.
  if (name === 'nginx' && process.platform === 'win32') await mkdir(join(work, 'temp'));
  const config = name === 'caddy' ? '{\n admin off\n persist_config off\n}\nhttp://' + bind +
    ' {\n bind 127.0.0.1\n reverse_proxy ' + origin + '\n}\n'
    : 'daemon off;\nmaster_process off;\nevents {}\nhttp { access_log off; server { listen ' + bind +
      '; location / { proxy_set_header Host $http_host; proxy_pass ' + origin + '; } } }\n';
  const file = name === 'caddy' ? 'Caddyfile' : 'nginx.conf';
  await writeFile(join(work, file), config);
  const args = name === 'caddy' ? ['run', '--config', file] : ['-p', work.replaceAll('\\', '/') + '/', '-c', file];
  const child = await start(name, args, {}, name, work);
  const base = 'http://' + bind;
  await wait(name + ' startup', async () => {
    assert.equal(child.exitCode, null, name + ' exited');
    return (await fetch(base + '/api/status', { signal: AbortSignal.timeout(1500) }).catch(() => null))?.ok;
  });
  const page = await pageFor(), path = await room(), requests = [];
  const failures = [];
  page.on('pageerror', error => failures.push(error.message));
  page.on('response', response => {
    if (response.status() >= 400) failures.push(`${response.status()} ${new URL(response.url()).pathname}`);
  });
  page.on('request', req => {
    // Only this conversation: the lists beside it refresh on their own timer.
    if (new URL(req.url()).pathname.startsWith('/api' + path)) requests.push([Date.now(), new URL(req.url()).pathname.slice(4 + path.length)]);
  });
  try {
    await watch(page, base, path, true);
  } catch (error) {
    await page.screenshot({ path: join(await evidence('conversation-proxy'), `${name}-startup.png`), timeout: 3000 }).catch(() => {});
    console.error(`${name} page startup`, { path: new URL(page.url()).pathname, failures: failures.slice(0, 8) });
    throw error;
  }
  await page.waitForFunction(() => window.connections.at(-1).cursor === 0, null, { timeout: 5000 });
  const fragments = pieces(520);
  await send(path, { fragments, interval_ms: 80, tail_ms: 1500 });
  await visible(page, reply(fragments), 50000);
  const { items } = await wait('CLI timestamps', () => record(1));
  const { arrivals, painted, revisions } = await page.evaluate(() => ({
    arrivals: window.arrivals, painted: window.painted, revisions: window.revisions,
  }));
  const elapsed = items.map(([i, at]) => painted[fragments[i].text] - at);
  const from = items[0][1], to = painted[fragments.at(-1).text];
  const seen = requests.filter(([t]) => t >= from && t <= to);
  // The start of a turn re-reads the conversation; what counts is the steady output after it.
  const rate = seen.filter(([t]) => t >= from + 1000).length * 1000 / (to - from - 1000);
  const writes = arrivals.filter(x => x.created >= from && x.created <= to).length * 1000 / (to - from);
  const p50 = percentile(elapsed, 50), p95 = percentile(elapsed, 95), delivery = percentile(arrivals.map(x => x.latency), 95);
  console.log('A10', name, { p50, p95, delivery, requests_s: rate, text_events_s: writes });
  console.log('A10', name, 'requests after the first text', JSON.stringify(seen.map(([t, path]) => [t - from, path || '/'])));
  console.log('A10', name, 'stream revisions', JSON.stringify(revisions.map(([t, kind, revision]) => [t - from, kind, revision])));
  assert.equal(items.length, fragments.length);
  assert(reply(arrivals) === reply(fragments), 'incomplete or duplicated pushed text');
  const stages = new Map(arrivals.flatMap(batch =>
    [...batch.text.matchAll(/p\d{4}/g)].map(([marker]) => [marker, batch])));
  const stored = [], rendered = [];
  for (const [index, written] of items) {
    const marker = fragments[index].text;
    const stage = stages.get(marker);
    if (!stage) continue;
    stored.push(stage.created - written);
    rendered.push(painted[marker] - stage.received);
  }
  if (stored.length) console.log('A10', name, 'latency stages (ms)', {
    samples: stored.length,
    cliToStorage: { p50: percentile(stored, 50), p95: percentile(stored, 95) },
    receiveToPaint: { p50: percentile(rendered, 50), p95: percentile(rendered, 95) },
  });
  assert(p50 <= 150 && p95 <= 300 && delivery <= 100 && rate <= 0.1 && writes <= 10, name + ' missed A1 targets');
}

const { values: { part } } = parseArgs({ options: { part: { type: 'string' } } });
const cases = ['caddy', 'nginx', 'buffer', 'tabs'];
assert(!part || cases.includes(part), 'unknown --part');
async function run(name) {
  if (name === 'buffer' || name === 'tabs') await acceptance(name === 'tabs' ? tabs : buffered);
  else {
    const check = spawnSync(name, [name === 'caddy' ? 'version' : '-v'], { windowsHide: true, stdio: 'ignore' });
    if (check.error?.code === 'ENOENT') {
      console.log('SKIP A10 ' + name + ' not on PATH: default reverse proxy streaming and latency untested');
      return;
    }
    assert.equal(check.status, 0, name + ' version check failed');
    await acceptance(env => installed(env, name));
  }
  console.log('PASS', name);
}

const results = await Promise.allSettled((part ? [part] : cases).map(run));
const errors = results.filter(r => r.status === 'rejected').map(r => r.reason);
if (errors.length) throw new AggregateError(errors, 'A10 failed');
