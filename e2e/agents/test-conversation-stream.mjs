/** A2/A3: compare resumed pages with committed rows and race fresh pushes against an old Web read. */
import assert from 'node:assert/strict';
import { randomInt } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { acceptance, compare, rows, wait } from '../lib/conversation-stream.mjs';

function seed(db, path, turn, count, large) {
  const id = path.split('/').at(-1);
  const insert = db.prepare(`INSERT INTO ai_events
    (id,workspace_id,conversation_id,turn_id,sequence,payload,created_at)
    SELECT ?,workspace_id,id,?,?,?,? FROM ai_conversations WHERE id=?`);
  // Text is projected unchanged. Make two raw payloads exactly fill one page.
  const limit = 1024 * 1024;
  db.exec('BEGIN IMMEDIATE');
  try {
    const start = db.prepare('SELECT next_sequence AS n FROM ai_conversations WHERE id=?').get(id).n;
    for (let i = start + 1; i <= count; i++) {
      const event = { type: 'text', item_id: 'reply', text: '界' + String(i).padStart(5, '0'), replace: false };
      // A page holds about 1 MiB of encoded events: two of these fit, the third travels alone.
      const bytes = !large ? 0 : i <= 2 ? limit / 2 - 1024 : i === 3 ? limit + 1 : 0;
      if (bytes) event.text += 'x'.repeat(bytes - Buffer.byteLength(JSON.stringify(event)));
      insert.run(large ? i + 10000 : i, turn, i, JSON.stringify(event), Date.now(), id);
    }
    db.prepare('UPDATE ai_conversations SET next_sequence=? WHERE id=?').run(count, id);
    db.exec('COMMIT');
  } catch (error) { db.exec('ROLLBACK'); throw error; }
  return rows(db, path);
}

async function boundaries({ db, room, stream, api }) {
  const path = await room(), expected = seed(db, path, 1, 204, true);
  const s = await stream(path, 0);
  try {
    let cursor = 0;
    for (const size of [2, 1, 200, 1]) {
      const page = cursor ? (await s.until('events')).page : s.first;
      assert.equal(page.items.length, size);
      compare([page], [await api(path + '/events?after=' + cursor)]);
      compare(page.items, expected.slice(cursor, cursor + size));
      cursor += size;
      assert.equal(page.next, cursor);
      assert.equal(page.has_more, cursor < expected.length);
    }
    console.log('A2 payload bytes', expected.slice(0, 3).map(x => Buffer.byteLength(JSON.stringify(x.event))));
  } finally { s.close(); }
}

async function replay({ db, room, stream, status, send, pageFor, origin }) {
  const path = await room(), page = await pageFor(), view = page;
  const turn = await send(path, { fragments: [{ marker: 0, text: 'start' }], interval_ms: 0, tail_ms: 60000 });
  await wait('active reply', () => rows(db, path).some(x => x.event.type === 'text'));
  // Feed the real hook the raw pages below, including overlap on each reconnect.
  // Keep the native socket open but suppress its independent copy of the same pages.
  await page.addInitScript(path => {
    const Native = window.EventSource;
    window.EventSource = class extends Native {
      constructor(url, options) {
        super(url, options);
        if (String(url).includes(path + '/changes?')) {
          window.replay = this;
          this.addEventListener('events', e => { if (e.isTrusted) e.stopImmediatePropagation(); });
        }
      }
    };
  }, path);
  await page.goto(origin + '/en-US' + path, { waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => window.replay && document.querySelector('.conversation-feed')?.innerText.includes('start'));
  // From here on only the pages fed below can complete the text: the page's own reads never answer.
  await page.route(url => url.pathname.startsWith('/api' + path + '/') && /\/(live|events)$/.test(url.pathname), () => {});
  const expected = seed(db, path, turn.id, 10000, false);
  assert.equal(expected.length, 10000);
  await Promise.all([['bad', '1'], [-1, '1'], [0, '-1'], [0, 'bad'], ['9223372036854775808', '0']]
    .map(async ([after, last]) => assert.equal(await status(path, after, { 'Last-Event-ID': last }), 400)));
  for (const [after, headers] of [[10001, {}], [0, { 'Last-Event-ID': '10001' }]]) {
    const s = await stream(path, after, headers);
    try {
      assert.deepEqual(s.first, { items: [], next: 10000, has_more: false, reset: true });
      await s.until('changed');
    } finally { s.close(); }
  }
  const applied = [];
  // Random cuts within successive windows guarantee exactly 50 disconnects and a final tail.
  const cuts = Array.from({ length: 50 }, (_, i) => randomInt(i * 195 + 5, i * 195 + 199));
  for (const [index, stop] of [...cuts, 10000].entries()) {
    const start = applied.length;
    const s = await stream(path, index % 2 ? 0 : start, index % 2 ? { 'Last-Event-ID': String(start) } : {});
    try {
      let page = s.first;
      for (;;) {
        const cursor = applied.length;
        const count = Math.min(200, 10000 - cursor);
        assert.equal(page.items.length, count);
        assert.equal(page.next, cursor + count);
        assert.equal(page.has_more, page.next < 10000);
        compare(page.items, expected.slice(cursor, page.next));
        applied.push(...page.items.slice(0, stop - cursor));
        // The whole page, also the part that the cut makes the next connection send again.
        await view.evaluate(data => window.replay.dispatchEvent(new MessageEvent('events', { data })), JSON.stringify(page));
        if (applied.length === stop) break;
        page = (await s.until('events')).page;
      }
    } finally { s.close(); }
  }
  compare(applied, expected);
  const stored = expected.filter(x => x.event.type === 'text').map(x => x.event.text).join('');
  await page.waitForFunction(() => document.querySelector('.conversation-feed')?.innerText.includes('界10000'));
  const shown = await page.locator('.conversation-feed').innerText();
  assert.equal(shown.match(/start|界\d{5}/g)?.join(''), stored, 'rendered reply differs from database');
  console.log('A2', { applied: applied.length, cuts, bytes: Buffer.byteLength(stored) });
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await page.close();
}

// Inject delivery faults only at the browser boundary. The app must repair the hole itself.
async function stale({ room, pageFor, send, db, origin }) {
  const path = await room(), page = await pageFor();
  const reads = [], gaps = [];
  let held = false, returned = false, latency;
  await page.addInitScript(() => {
    const listen = EventSource.prototype.addEventListener;
    window.faults = { pushed: 0 };
    EventSource.prototype.addEventListener = function (name, fn, options) {
      if (name !== 'events' || !this.url.includes('/changes?')) return listen.call(this, name, fn, options);
      return listen.call(this, name, e => {
        const batch = JSON.parse(e.data);
        window.faults.pushed = batch.next;
        if (!window.faults.omitted && batch.items.some(x => x.event.type === 'text')) {
          window.faults.omitted = batch.items.find(x => x.event.type === 'text').sequence;
          batch.items = batch.items.filter(x => x.sequence !== window.faults.omitted);
          return fn.call(this, new MessageEvent(name, { data: JSON.stringify(batch), lastEventId: e.lastEventId }));
        }
        fn.call(this, e);
        if (batch.items.some(x => x.event.type === 'text')) {
          fn.call(this, e);
          window.faults.duplicated = true;
        }
      }, options);
    };
  });
  page.on('request', request => {
    const url = new URL(request.url());
    if (url.pathname === '/api' + path + '/events') gaps.push(Number(url.searchParams.get('after')));
    if (returned && url.pathname === '/api' + path + '/live') reads.push(Number(url.searchParams.get('after')));
  });
  await page.route('**' + path + '/live?*', async route => {
    const response = await route.fetch();
    if (!held) {
      held = true;
      const start = Date.now();
      await delay(3000);
      latency = Date.now() - start;
      returned = true;
    }
    await route.fulfill({ response });
  });
  await page.goto(origin + '/en-US' + path, { waitUntil: 'domcontentloaded' });
  await wait('old live request', () => held);
  const fragments = Array.from({ length: 40 }, (_, i) => ({ marker: i, text: '字' + String(i).padStart(3, '0') }));
  await send(path, { fragments, interval_ms: 140, tail_ms: 8000 });
  await page.waitForFunction(() => window.faults.duplicated, null, { timeout: 10000 });
  const before = await page.evaluate(() => window.faults);
  assert(!returned, 'no overlapping pushes during the stale read');
  await wait('stale live returned and refreshed', () => returned && reads.length);
  assert(reads.every(n => n >= before.pushed), 'cursor regressed after stale live');
  assert(gaps.includes(before.omitted - 1), 'missing /events repair at last contiguous sequence');
  const text = fragments.map(f => f.text).join('');
  const feed = page.locator('.conversation-feed');
  await wait('complete visible reply', async () => (await feed.innerText()).includes(text));
  const actual = (await feed.innerText()).match(/字\d{3}/g)?.join('');
  const stored = rows(db, path).filter(x => x.event.type === 'text').map(x => x.event.text).join('');
  assert.equal(stored, text);
  assert.equal(actual, stored);
  console.log('A3', { stale_ms: latency, before: before.pushed, reads, gaps, bytes: Buffer.byteLength(stored) });
}

await acceptance(async env => {
  const ping = async () => {
    const s = await env.stream(await env.room(), 0);
    try {
      const start = Date.now();
      assert.equal((await s.until('ping', 15000)).data, '');
      console.log('ping_ms', Date.now() - start);
    } finally { s.close(); }
  };
  await Promise.all([boundaries(env), replay(env), stale(env), ping()]);
});
