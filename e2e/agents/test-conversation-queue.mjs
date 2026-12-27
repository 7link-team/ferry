/** The message queue with a real server and Runner: waiting messages are sent one after another without any
 * page, a stop pauses them, and killing the server at random moments neither loses nor repeats one.
 * --part flow|kill; --rounds N for the kills. */
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { parseArgs } from 'node:util';
import { acceptance, percentile, wait } from '../lib/conversation-stream.mjs';

const { values } = parseArgs({ options: { part: { type: 'string' }, rounds: { type: 'string', default: '15' } } });
const parts = ['flow', 'kill'];
assert(!values.part || parts.includes(values.part), '--part accepts ' + parts.join(', '));
const plans = Object.fromEntries([1, 2].map(n => [n, { lead_ms: n === 1 ? 400 : 8000, tail_ms: 100, fragments: [{ marker: 0, text: 'done' }], interval_ms: 0 }]));
const message = (n, client_id = crypto.randomUUID()) => ({ prompt: 'probe-turn-' + n, client_id, attachments: [] });
const settled = async (api, path, count, ms = 60000) => wait(count + ' completed turns', async () => {
  const { turns } = await api(path).catch(() => ({ turns: [] }));
  return turns.length >= count && turns.every(turn => turn.state === 'completed') && turns;
}, ms);

async function flow({ api, room }) {
  const path = await room();
  const first = message(1);
  await api(path + '/turns', first);
  const waiting = [1, 2, 3].map(() => message(1));
  for (const body of waiting) await api(path + '/queue', body);
  // The same request again returns the same message.
  const again = await api(path + '/queue', waiting[0]);
  assert.equal(again.result.state === 'queued' || again.result.state === 'sent', true);
  const turns = (await settled(api, path, 4)).sort((a, b) => a.created_at - b.created_at);
  assert.equal(turns.length, 4);
  const gaps = turns.slice(1).map((turn, i) => turn.created_at - turns[i].updated_at);
  assert(percentile(gaps, 95) <= 1000, 'the next message waited ' + gaps + ' ms');
  assert.equal((await api(path + '/queue')).items.length, 0);
  console.log('PASS waiting messages go one by one without a page; gaps ms', JSON.stringify(gaps));

  const stopped = await room();
  await api(stopped + '/turns', message(2));
  for (let i = 0; i < 3; i++) await api(stopped + '/queue', message(1));
  const running = await wait('running turn', async () => (await api(stopped)).turns.find(turn => turn.state === 'running'));
  await api(stopped + '/turns/' + running.id + '/cancellations', {});
  const queue = await wait('paused queue', async () => { const view = await api(stopped + '/queue'); return view.items.every(item => item.state === 'paused') && view; });
  assert.deepEqual(queue.items.map(item => item.reason), ['stopped', 'stopped', 'stopped']);
  await delay(8000);
  assert.equal((await api(stopped)).turns.length, 1, 'a stopped queue sent a message');
  await api(stopped + '/queue/resume', { pause_version: (await api(stopped + '/queue')).pause_version });
  await wait('the rest after resuming', async () => { const { turns } = await api(stopped); return turns.length === 4 && turns.filter(turn => turn.state === 'completed').length === 3; }, 60000);
  console.log('PASS a stop pauses every waiting message until a person resumes');
}

async function kill({ api, room, server, restartServer }) {
  const rounds = Number(values.rounds), path = await room();
  let process = server, total = 0;
  for (let round = 0; round < rounds; round++) {
    await wait('server', () => api(path).catch(() => null), 60000);
    await wait('idle Runner', async () => { const { turns } = await api(path); return turns.every(turn => !['queued', 'running', 'stopping'].includes(turn.state)); }, 60000);
    const bodies = [1, 2, 3].map(() => message(1));
    for (const body of bodies) await wait('accepted', () => api(path + '/queue', body).catch(() => null), 20000);
    total += bodies.length;
    await delay(Math.random() * 1500);
    const gone = once(process, 'exit');
    process.kill('SIGKILL');
    await gone;
    process = await restartServer();
    // A turn the kill interrupted pauses the queue; a person resumes. Nothing may be lost or sent twice.
    await wait('round ' + round, async () => {
      const [{ turns }, view] = await Promise.all([api(path), api(path + '/queue')]).catch(() => [{ turns: [] }, null]);
      if (!view) return false;
      const busy = turns.some(turn => ['queued', 'running', 'stopping'].includes(turn.state));
      if (view.paused && !busy && view.items.length) await api(path + '/queue/resume', { pause_version: view.pause_version }).catch(() => {});
      return !busy && !view.items.length;
    }, 90000);
    const again = await api(path + '/queue', bodies[0]);
    assert.equal(again.result.state, 'sent');
  }
  let messages = [], before = '';
  do {
    const page = before ? await api(path + '/earlier?before=' + before) : await api(path);
    messages.unshift(...page.messages);
    before = page.has_earlier ? page.messages[0].id : '';
  } while (before);
  const sent = messages.filter(item => item.role === 'user');
  assert.equal(new Set(sent.map(item => item.id)).size, sent.length);
  assert.equal(sent.length, total, `${total} messages were queued and ${sent.length} sent`);
  console.log(`PASS ${rounds} kills: ${total} queued messages, each sent exactly once`);
}

for (const part of values.part ? [values.part] : parts) {
  await acceptance({ flow, kill }[part], structuredClone(plans), { timeout: 600000 });
}
