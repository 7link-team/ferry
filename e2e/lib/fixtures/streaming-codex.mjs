/**
 * A stand-in for `codex app-server` that contacts no model: it writes the reply its plan
 * describes at a fixed pace and records when each piece left the process.
 * `plan.json` and the `<turn>.json` records sit next to this file, because the Runner clears the environment.
 */
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { once } from 'node:events';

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
let approvalInstruction;

async function liveOutputLoad(event, intervalMs) {
  const commands = [1, 2].map(index => ({ id: `load-command-${index}`, type: 'commandExecution',
    command: `load probe ${index}`, cwd: process.cwd(), status: 'inProgress' }));
  const stop = new URL('./load-stop', import.meta.url);
  const lastLines = commands.map(() => []);
  const emission = { first_at: Date.now(), last_at: null, samples: 0, max_gap_ms: 0 };
  for (const item of commands) event('item/started', { item });
  const deadline = emission.first_at + 720_000;
  while (!existsSync(stop)) {
    const at = Date.now();
    if (at >= deadline) throw new Error('live output load did not release the command');
    if (emission.last_at !== null) emission.max_gap_ms = Math.max(emission.max_gap_ms, at - emission.last_at);
    emission.last_at = at;
    for (const [index, item] of commands.entries()) {
      const delta = `${item.id} sample-${emission.samples} progress\n`;
      if (!event('item/commandExecution/outputDelta', { itemId: item.id, delta })) await once(process.stdout, 'drain');
      const lines = lastLines[index];
      lines.push(delta);
      if (lines.length > 25) lines.shift();
    }
    emission.samples++;
    await until(at + intervalMs);
  }
  for (const [index, item] of commands.entries()) {
    event('item/completed', { item: { ...item, status: 'completed', exitCode: 0,
      durationMs: Date.now() - emission.first_at, aggregatedOutput: lastLines[index].join('') } });
  }
  return emission;
}

async function reply(prompt) {
  const token = [...prompt.matchAll(/\bprobe-turn-(\d+)\b/g)].at(-1)?.[1];
  const plan = JSON.parse(readFileSync(new URL('./plan.json', import.meta.url), 'utf8'))[token];
  if (!plan) throw new Error('the prompt names no planned turn');
  const record = { started, asked: Date.now(), items: [] };
  const event = (method, params) => send({ method, params: { threadId, turnId, ...params } });
  event('turn/started', { turn: { id: turnId, status: 'inProgress', items: [] } });
  await until(Date.now() + plan.lead_ms);
  if (plan.live_output_load_interval_ms) record.load = await liveOutputLoad(event, plan.live_output_load_interval_ms);
  if (plan.live_output_samples) {
    const item = { id: 'live-command', type: 'commandExecution', command: 'streaming command', cwd: process.cwd(), status: 'inProgress' };
    event('item/started', { item });
    const begin = Date.now() + 3000;
    const last = [];
    for (let index = 0; index < plan.live_output_samples; index++) {
      await until(begin + index * 100);
      const marker = 'live-sample-' + String(index).padStart(4, '0');
      const line = marker + ' command progress\n';
      const delta = 'x'.repeat(100_000 - line.length - 1) + '\n' + line;
      record.items.push([marker, Date.now()]);
      const accepted = event('item/commandExecution/outputDelta', { itemId: item.id, delta });
      if (!accepted) await once(process.stdout, 'drain');
      last.push(line);
      if (last.length > 200) last.shift();
    }
    // Keep the command running through the agreed paint window for the last sample.
    await until(record.items.at(-1)[1] + plan.live_output_delay_ms + 100);
    const durationMs = Date.now() - begin;
    event('item/completed', { item: { ...item, status: 'completed', durationMs, exitCode: 0,
      aggregatedOutput: 'final command output\n' + last.join('') + 'end of command output\n' } });
    event('item/commandExecution/outputDelta', { itemId: item.id, delta: 'LATE_OUTPUT_MUST_NOT_APPEAR\n' });
    await until(Date.now() + 800);
  }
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
  for (const [index, { marker, gap_ms, recordInstruction }] of (plan.approvals ?? []).entries()) {
    const item = { id: `command-${index}`, type: 'commandExecution', command: `echo ${marker}`, cwd: process.cwd(), commandActions: [], status: 'inProgress', aggregatedOutput: null, exitCode: null, durationMs: null };
    const decided = new Promise(resolve => decisions.set(index + 1000, resolve));
    record.items.push([marker, Date.now()]);
    if (recordInstruction) approvalInstruction = { marker, turnId };
    event('item/started', { item });
    send({ id: index + 1000, method: 'item/commandExecution/requestApproval', params: { threadId, turnId, itemId: item.id, command: item.command, cwd: item.cwd, availableDecisions: ['accept', 'decline'] } });
    const result = await decided;
    if (recordInstruction) {
      (record.approvals ??= []).push({ ...approvalInstruction, decision: result.decision });
      approvalInstruction = undefined;
    }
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
  else if (method === 'turn/steer' && approvalInstruction) {
    if (params.expectedTurnId !== turnId || params.threadId !== threadId) {
      send({ id, error: { code: -32602, message: 'Steering used the wrong native turn or thread' } });
      return;
    }
    approvalInstruction.instruction = params.input.map(item => item.text).join('\n');
    send({ id, result: { turnId } });
  }
  else if (method === 'turn/start') {
    send({ id, result: { turn: { id: turnId, status: 'inProgress', items: [] } } });
    reply(params.input.map(item => item.text ?? '').join('\n')).catch(error => { console.error(error); process.exit(1); });
  } else if (!method && decisions.has(id)) decisions.get(id)(result);
});
input.on('close', () => process.exit(0));
