/** A12/A11: --old-server FILE --old-runner FILE [--part web|frames|runner|mixed]. */
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { acceptance, compare, openStream, rows, wait } from '../lib/conversation-stream.mjs';
import { servePage } from '../lib/env.mjs';

const fragments = Array.from({ length: 32 }, (_, marker) => ({ marker, text: '字' + String(marker).padStart(3, '0') }));
const expected = fragments.map(f => f.text).join('');
const plan = { fragments, interval_ms: 150 };

async function completed(db, path, turn) {
  const state = db.prepare('SELECT state FROM ai_turns WHERE id=?');
  await wait('turn completed', () => state.get(turn.id)?.state === 'completed');
  const events = rows(db, path);
  assert(events.filter(x => x.event.type === 'text' && !x.event.replace).map(x => x.event.text).join('') === expected,
    'stored reply differs from CLI');
  return events;
}

async function runner({ db, room, send }) {
  const path = await room();
  await completed(db, path, await send(path, plan));
}

async function web({ db, room, send, origin, pageFor }) {
  const path = await room(), page = await pageFor(), site = await servePage();
  try {
    // Serve only the current dist over the old origin. Leave native SSE and all API traffic alone.
    await page.route(url => url.origin === origin && !url.pathname.startsWith('/api/'), async route => {
      const url = new URL(route.request().url());
      await route.fulfill({ response: await route.fetch({ url: site.origin + url.pathname + url.search }) });
    });
    await page.addInitScript(path => {
      const Native = window.EventSource;
      window.EventSource = class extends Native {
        constructor(url, options) {
          super(url, options);
          if (String(url).includes(path + '/changes?after=')) {
            this.addEventListener('ready', () => { window.legacyReady = true; });
            this.addEventListener('events', () => { window.pushed = true; });
          }
        }
      };
    }, path);
    await page.goto(origin + '/en-US' + path, { waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => window.legacyReady);
    const polls = [];
    page.on('response', r => {
      const url = new URL(r.url());
      if (r.ok() && url.pathname === '/api' + path + '/live') polls.push(Number(url.searchParams.get('after')));
    });
    const turn = await send(path, plan);
    await completed(db, path, turn);
    await page.waitForFunction(text => document.querySelector('.conversation-feed')?.innerText.includes(text), expected);
    assert(!(await page.evaluate(() => window.pushed)), 'old server unexpectedly pushed events');
    assert(new Set(polls.filter(n => n > 0)).size >= 3, 'no sustained polling with advancing cursors');
    assert((await page.locator('.conversation-feed').innerText()).match(/字\d{3}/g)?.join('') === expected);
  } finally { await page.close(); await site.close(); }
}

// Keep delimiters, whitespace, field ordering and raw revision bytes across arbitrary TCP cuts.
async function* raw(url, headers, signal) {
  const response = await fetch(url, { headers, signal });
  assert.equal(response.status, 200);
  assert.match(response.headers.get('content-type') ?? '', /^text\/event-stream/);
  let pending = Buffer.alloc(0);
  for await (const bytes of response.body) {
    pending = Buffer.concat([pending, bytes]);
    for (let end; (end = pending.indexOf('\n\n')) >= 0;) {
      yield pending.subarray(0, end + 2);
      pending = pending.subarray(end + 2);
    }
  }
}

async function frames({ room, origin, startPeer, auth, api }) {
  const path = await room(), peer = await startPeer();
  const streams = [origin, peer].map(base => raw(base + '/api' + path + '/changes', auth, AbortSignal.timeout(10000)));
  try {
    for (const name of ['ready', 'changed']) {
      if (name === 'changed') {
        const { version, state } = await api(path);
        await api(path, { version, state, title: 'Revision two' }, 'PATCH');
      }
      const [old, current] = await Promise.all(streams.map(s => s.next()));
      assert(old.value?.toString().startsWith('event: ' + name + '\n'), 'missing legacy ' + name);
      assert(current.value?.equals(old.value), name + ' frame bytes differ');
    }
  } finally { await Promise.all(streams.map(s => s.return())); }
}

async function mixed({ room, send, db, startPeer, auth }) {
  const path = await room();
  // Only the old process can claim the turn. Attach the new reader before the CLI writes.
  const turn = await send(path, { ...plan, lead_ms: 5000 });
  await wait('old writer running', () => db.prepare('SELECT state FROM ai_turns WHERE id=?').get(turn.id).state === 'running');
  const peer = await startPeer();
  const s = await openStream(peer + '/api' + path + '/changes?after=0', auth, AbortSignal.timeout(22000));
  try {
    const seen = [...s.first.items];
    assert(!seen.some(x => x.event.type === 'text'), 'reader missed the start of output');
    const lag = [];
    let stored;
    // Keep reading through a heartbeat after completion to catch a repeated final page.
    for (;;) {
      const frame = await s.read(11500);
      assert(frame, 'mixed stream ended early');
      if (frame.page) {
        for (const item of frame.page.items) {
          assert.equal(item.sequence, seen.length + 1);
          seen.push(item);
          if (item.event.type === 'text') lag.push(frame.at - item.created_at);
        }
        assert.equal(frame.page.next, seen.length);
      }
      if (!stored && db.prepare('SELECT state FROM ai_turns WHERE id=?').get(turn.id).state === 'completed') {
        stored = await completed(db, path, turn);
      }
      if (stored && frame.event === 'ping' && seen.length >= stored.length) break;
    }
    compare(seen, stored);
    assert(lag.length && Math.max(...lag) <= 2000, 'mixed-version text exceeded 2 s');
    console.log('A11 mixed', { events: seen.length, max_ms: Math.max(...lag) });
  } finally { s.close(); }
}

const { values } = parseArgs({ options: { part: { type: 'string' }, 'old-server': { type: 'string' }, 'old-runner': { type: 'string' } } });
const cases = { web, frames, runner, mixed };
const parts = values.part ? [values.part] : Object.keys(cases);
for (const part of parts) {
  assert(Object.hasOwn(cases, part), 'unknown --part');
  const option = part === 'runner' ? 'old-runner' : 'old-server';
  assert(values[option], 'required --' + option);
}
for (const part of parts) {
  const options = part === 'runner' ? { runnerBinary: resolve(values['old-runner']) }
    : { legacyServer: resolve(values['old-server']), shared: part !== 'web' };
  await acceptance(cases[part], {}, options);
  console.log('PASS', part);
}
