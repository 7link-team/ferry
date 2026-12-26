/**
 * A stand-in for `codex app-server` that contacts no model: it writes the reply its plan
 * describes at a fixed pace and records when each piece left the process.
 * `plan.json` and the `<turn>.json` records sit next to this file, because the Runner clears the environment.
 */
import { readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const [command, ...rest] = process.argv.slice(2);
if (command === '--version') { console.log('codex-cli 0.0.0-latency-probe'); process.exit(0); }
if (command === 'login' && rest[0] === 'status') { console.log('Logged in using a stand-in'); process.exit(0); }
if (command !== 'app-server') { console.error('unsupported stand-in command'); process.exit(2); }

const started = Date.now();
const send = message => process.stdout.write(JSON.stringify(message) + '\n');
const until = at => new Promise(resolve => setTimeout(resolve, Math.max(0, at - Date.now())));
const decisions = new Map();
let threadId = `latency-${process.pid}-${started}`;
const turnId = 'latency-turn';

async function reply(prompt) {
  const token = [...prompt.matchAll(/\bprobe-turn-(\d+)\b/g)].at(-1)?.[1];
  const plan = JSON.parse(readFileSync(new URL('./plan.json', import.meta.url), 'utf8'))[token];
  if (!plan) throw new Error('the prompt names no planned turn');
  const record = { started, asked: Date.now(), items: [] };
  const event = (method, params) => send({ method, params: { threadId, turnId, ...params } });
  event('turn/started', { turn: { id: turnId, status: 'inProgress', items: [] } });
  await until(Date.now() + plan.lead_ms);
  if (plan.fragments) {
    const begin = Date.now();
    for (const [index, { marker, text }] of plan.fragments.entries()) {
      // Absolute deadlines: a late timer does not slow the whole reply down.
      await until(begin + index * plan.interval_ms);
      record.items.push([marker, Date.now()]);
      event('item/agentMessage/delta', { itemId: 'reply', delta: text });
    }
    await until(Date.now() + plan.tail_ms);
    event('item/completed', { item: { id: 'reply', type: 'agentMessage', text: plan.fragments.map(item => item.text).join('') } });
  }
  for (const [index, { marker, gap_ms }] of (plan.approvals ?? []).entries()) {
    const item = { id: `command-${index}`, type: 'commandExecution', command: `echo ${marker}`, cwd: process.cwd(), commandActions: [], status: 'inProgress', aggregatedOutput: null, exitCode: null, durationMs: null };
    const decided = new Promise(resolve => decisions.set(index + 1000, resolve));
    record.items.push([marker, Date.now()]);
    event('item/started', { item });
    send({ id: index + 1000, method: 'item/commandExecution/requestApproval', params: { threadId, turnId, itemId: item.id, command: item.command, cwd: item.cwd, availableDecisions: ['accept', 'decline'] } });
    await decided;
    // Nothing is executed: the command only names the card.
    event('item/completed', { item: { ...item, status: 'completed', aggregatedOutput: '', exitCode: 0, durationMs: 1 } });
    await until(Date.now() + gap_ms);
  }
  writeFileSync(new URL(`./${token}.json`, import.meta.url), JSON.stringify(record));
  event('turn/completed', { turn: { id: turnId, status: 'completed', items: [] } });
}

const input = createInterface({ input: process.stdin });
input.on('line', line => {
  const { id, method, params, result } = JSON.parse(line);
  if (method === 'initialize') send({ id, result: { userAgent: 'latency-probe' } });
  else if (method === 'model/list') send({ id, result: { data: [], nextCursor: null } });
  else if (method === 'thread/start' || method === 'thread/resume') send({ id, result: { thread: { id: threadId = params.threadId ?? threadId } } });
  else if (method === 'turn/start') {
    send({ id, result: { turn: { id: turnId, status: 'inProgress', items: [] } } });
    reply(params.input.map(item => item.text ?? '').join('\n')).catch(error => { console.error(error); process.exit(1); });
  } else if (!method && decisions.has(id)) decisions.get(id)(result);
});
input.on('close', () => process.exit(0));
