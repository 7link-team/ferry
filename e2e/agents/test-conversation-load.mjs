/** A13. Run with FERRY_BINARY pointing at P0 and --baseline, then P1 --compare <json>.
 * Pass --minutes 10 to both runs for full acceptance. */
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { parseArgs, promisify } from 'node:util';
import { acceptance, compare, percentile, rows, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const { values } = parseArgs({ options: {
  minutes: { type: 'string', default: '1' }, baseline: { type: 'boolean', default: false },
  compare: { type: 'string' }, output: { type: 'string' },
} });
const { baseline } = values, duration = Number(values.minutes) * 60000;
assert(Number.isSafeInteger(duration) && duration >= 1000 && duration < 2 ** 31 - 150000);
assert(!(baseline && values.compare));
const previous = values.compare && JSON.parse(await readFile(values.compare, 'utf8'));
if (values.compare !== undefined) assert(previous?.baseline && previous.duration === duration, 'need matching P0 duration');

async function resident(pid) {
  const windows = process.platform === 'win32';
  const { stdout } = await promisify(execFile)(windows ? 'powershell.exe' : 'ps',
    windows ? ['-NoProfile', '-NonInteractive', '-Command', `(Get-Process -Id ${pid}).WorkingSet64`]
      : ['-o', 'rss=', '-p', String(pid)], { windowsHide: true, timeout: 5000 });
  const bytes = Number(stdout.trim()) * (windows ? 1 : 1024);
  assert(bytes > 0, 'missing server RSS');
  return bytes;
}

async function monitor(api) {
  const { sql, sql_skipped, sampled_at, backend } = await api('/platform/monitor/database');
  assert.equal(backend, 'SQLite');
  return { at: sampled_at, count: sql.reduce((n, row) => n + row.count, sql_skipped) };
}

// The owner can open private conversations in multiple sessions. Each reader has its own cursor.
async function viewer({ login, stream }, path, turns) {
  const { api, headers } = await login();
  let opened = Date.now(), s = baseline ? null : await stream(path, 0, headers);
  return async () => {
    const items = [], times = [];
    let finished = 0;
    try {
      let page = s?.first, at = Date.now();
      for (;;) {
        if (!s) {
          page = await api(path + '/live?after=' + items.length);
          at = Date.now();
        }
        assert(!page.reset);
        for (const item of page.items) {
          assert.equal(item.sequence, items.length + 1, 'viewer sequence');
          items.push(item);
          times.push(at - item.created_at);
          if (item.event.type === 'finished') finished++;
        }
        assert.equal(page.next, items.length);
        if (finished === turns && !page.has_more) break;
        if (!s) { await delay(500); continue; }
        let frame;
        do { frame = await s.read(30000); } while (frame && frame.event !== 'events');
        if (frame) ({ page, at } = frame);
        else {
          // runs.rs caps each response at 600 s, including setup before the load starts.
          assert(Date.now() - opened >= 600000, 'premature stream closure');
          s.close();
          opened = Date.now();
          s = await stream(path, items.length, headers);
          page = s.first;
          at = Date.now();
        }
      }
      return { path, items, p50: percentile(times, 50), p95: percentile(times, 95), max: percentile(times, 100) };
    } finally { s?.close(); }
  };
}

const interval = 50, pieces = Math.ceil(duration / interval);
function verifyOutput(events, count) {
  const ids = new Set(events.map(x => x.turn_id));
  assert.equal(ids.size, count);
  for (const id of ids) {
    let index = 0;
    for (const { turn_id, event } of events) {
      if (turn_id !== id || event.type !== 'text' || !event.parent_item_id) continue;
      assert.equal(event.parent_item_id, 'spawn-' + (index % 2));
      assert.equal(event.text, String(index++) + ' ');
    }
    assert.equal(index, pieces, 'missing alternating sub-agent output');
  }
}

async function load(ctx, group, ready) {
  const { api, db, server, room, agent, addAgent, checkLogs } = ctx;
  const targets = [agent.id], paths = [];
  if (group) {
    for (let i = 1; i < 5; i++) targets.push((await addAgent('Worker ' + i)).id);
    paths.push(await room([], targets.slice(1)));
  } else {
    for (let i = 0; i < 5; i++) paths.push(await room());
  }
  const readers = [];
  for (let i = 0; i < 10; i++) readers.push(await viewer(ctx, paths[i % paths.length], group ? 5 : 1));
  const { instance_id } = await api('/platform/monitor/database');
  await api('/platform/monitor/database/sql/reset', { instance_id });
  const rssStart = await resident(server.pid);
  await ready();
  abort.signal.throwIfAborted();
  const before = await monitor(api);
  const leases = db.prepare('SELECT CAST(id AS TEXT) AS id,state,lease_owner,expires_at FROM ai_turns');
  const owners = new Map(), timings = [];
  async function exercise() {
    for (const path of paths) {
      const body = { prompt: 'probe-turn-1', client_id: crypto.randomUUID() };
      if (group) await api(path + '/messages', { ...body, targets });
      else await api(path + '/turns', { ...body, attachments: [] });
    }
    let concurrent = false;
    await wait('five completed turns', async () => {
      abort.signal.throwIfAborted();
      checkLogs();
      const turns = leases.all();
      assert.equal(turns.length, 5);
      for (const t of turns) {
        if (t.state === 'completed') continue;
        if (t.state === 'queued' && !owners.has(t.id)) continue;
        assert.equal(t.state, 'running', 'interrupted turn');
        assert(t.expires_at > Date.now() && t.lease_owner, 'expired lease');
        if (!owners.has(t.id)) owners.set(t.id, t.lease_owner);
        assert(owners.get(t.id) === t.lease_owner, 'lease was replaced');
      }
      if (turns.every(t => t.state === 'running')) concurrent = true;
      if (turns.every(t => t.state === 'completed')) return true;
      const start = performance.now();
      await api('/me');
      timings.push(performance.now() - start);
      await delay(170);
    }, duration + 45000);
    assert(concurrent, 'five turns never ran together');
  }
  const [results] = await Promise.all([Promise.all(readers.map(read => read())), exercise()]);
  const after = await monitor(api), rssEnd = await resident(server.pid);
  checkLogs();
  const commits = [];
  for (const path of paths) {
    const expected = rows(db, path);
    verifyOutput(expected, group ? 5 : 1);
    for (const row of expected) commits.push(row.created_at);
    for (const reader of results.filter(r => r.path === path)) compare(reader.items, expected);
  }
  commits.sort((a, b) => a - b);
  const maxGap = commits.reduce((max, t, i) => i ? Math.max(max, t - commits[i - 1]) : max, 0);
  const statementsPerSecond = (after.count - before.count) * 1000 / (after.at - before.at);
  assert(Number.isFinite(statementsPerSecond) && statementsPerSecond > 0);
  return { statementsPerSecond, apiP95: percentile(timings, 95), maxGap, rssStart, rssEnd,
    viewers: results.map(({ items, p50, p95, max }, viewer) => ({ viewer, events: items.length, p50, p95, max })) };
}

const gate = Promise.withResolvers();
const abort = new AbortController();
let waiting = 0;
async function scenario(group) {
  let result;
  const plan = { lead_ms: duration + 500, tail_ms: 0, fragments: [{ marker: 0, text: 'done' }],
    interval_ms: 0, alternating: { interval, pieces } };
  try {
    await acceptance(async ctx => {
      result = await load(ctx, group, () => {
        if (++waiting === 2) gate.resolve();
        return gate.promise;
      });
    }, { 1: plan }, { baseline, timeout: duration + 150000, captureLogs: true });
    return result;
  } catch (error) { abort.abort(error); gate.resolve(); throw error; }
}
const runs = await Promise.allSettled([scenario(true), scenario(false)]);
abort.signal.throwIfAborted();
const [group, privateRooms] = runs.map(run => run.value);
const report = { baseline, duration, group, privateRooms };
const output = values.output ?? join(await evidence('conversation-load'), baseline ? 'baseline.json' : 'push.json');
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log('A13 (ms, RSS bytes)', output, JSON.stringify(report));
for (const name of ['group', 'privateRooms']) {
  assert(report[name].apiP95 <= 200, name + ' API p95 > 200 ms');
  if (previous) assert(report[name].statementsPerSecond <= previous[name].statementsPerSecond, name + ' exceeds P0');
}
if (!baseline && !previous) console.log('A13 statement comparison not run (supply --compare)');
