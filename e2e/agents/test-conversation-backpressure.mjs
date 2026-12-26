/** A9: stop pulling one response for 60 seconds while ten peers consume the same real turn. */
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { acceptance, compare, rows, percentile, wait } from '../lib/conversation-stream.mjs';

async function resident(pid) {
  const windows = process.platform === 'win32';
  const { stdout } = await promisify(execFile)(windows ? 'powershell.exe' : 'ps',
    windows ? ['-NoProfile', '-NonInteractive', '-Command', `(Get-Process -Id ${pid}).WorkingSet64`]
      : ['-o', 'rss=', '-p', String(pid)], { windowsHide: true, timeout: 5000 });
  const bytes = Number(stdout.trim()) * (windows ? 1 : 1024);
  assert(bytes > 0, 'missing server RSS');
  return bytes;
}

await acceptance(async ({ server, db, room, member, stream, api, agent }) => {
  const users = [];
  for (let i = 0; i < 10; i++) users.push(await member('reader' + i));
  const path = await room(users.map(u => u.id));
  const peers = await Promise.all([...users, {}].map(u => stream(path, 0, u.headers)));
  const slow = peers.pop();
  const marker = x => x.event.type === 'tool' && x.event.item_id === 'load-659';
  let start, end, base, peak, paused;
  async function consume(s, index) {
    const items = [...s.first.items], times = [];
    while (!items.some(marker)) {
      const { page, at } = await s.until('events', 15000);
      for (const item of page.items) {
        assert.equal(item.sequence, items.length + 1, 'noncontiguous reader ' + index);
        items.push(item);
        if (start && at >= start && at < start + 60000) times.push(at - item.created_at);
      }
      if (s === slow && !start && items.length >= 30) {
        peak = base = await resident(server.pid);
        start = Date.now();
        do {
          await delay(Math.min(1000, Math.max(0, start + 60000 - Date.now())));
          peak = Math.max(peak, await resident(server.pid));
        } while (Date.now() - start < 60000);
        end = Date.now();
        paused = items.length;
      }
    }
    return { items, times, index };
  }
  try {
    await api(path + '/messages', { prompt: 'probe-turn-1', targets: [agent.id], client_id: crypto.randomUUID() });
    const results = await Promise.all([...peers, slow].map(consume));
    await wait('completed pressure turn', async () => (await api(path)).turns.some(t => t.state === 'completed'));
    const expected = rows(db, path);
    assert.equal(expected.filter(x => x.event.item_id?.startsWith('load-')).length, 660);
    const metrics = [];
    for (const { items, times, index } of results) {
      const s = index === 10 ? slow : peers[index];
      while (items.length < expected.length) items.push(...(await s.until('events')).page.items);
      compare(items, expected);
      if (s !== slow) metrics.push({ index, samples: times.length, p95_ms: percentile(times, 95) });
    }
    console.log('A9', { pause_ms: end - start, paused, recovered: expected.length, base, peak, growth_bytes: peak - base, metrics });
    assert(end - start >= 60000);
    assert(peak - base <= 10000000, 'server growth exceeded 10 MB');
    assert(metrics.every(m => m.p95_ms <= 100), 'same-node commit to receipt p95 exceeded 100 ms');
  } finally { for (const s of [...peers, slow]) s.close(); }
}, { 1: { pressure: true, lead_ms: 67000 } });
