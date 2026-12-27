/** The signed-in Claude Code with a real server and Runner: its answer arrives while it is written and
 * ends as the complete text, a question it asks with its own tool is answered in the conversation, and
 * its background commands outlive the answer. Makes four short model turns and removes the CLI sessions it created. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, open, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { request } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';

const output = await evidence('claude-live');
const work = await mkdtemp(join(tmpdir(), 'claude-live-')), project = join(work, 'project');
await mkdir(project);
const listener = createServer();
await new Promise(done => listener.listen(0, '127.0.0.1', done));
const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
await new Promise(done => listener.close(done));
const env = { ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^FERRY_/i.test(key))), FERRY_BIND: bind, FERRY_DATA_DIR: join(work, 'server') };
const ENDED = ['completed', 'failed', 'interrupted', 'cancelled', 'timed_out'];
const processes = [], logs = [], report = { result: 'FAIL', checks: [] };
const pass = name => { report.checks.push(name); console.log('PASS', name); };
let owner;

async function start(name, args) {
  const file = await open(join(output, `${name}.log`), 'w');
  logs.push(file);
  const child = spawn(builtBinary(name), args, { env, windowsHide: true, stdio: ['ignore', file.fd, file.fd] });
  processes.push(child);
  await once(child, 'spawn');
}
async function wait(what, check, seconds) {
  for (const end = Date.now() + seconds * 1000; ;) {
    for (const child of processes) assert.equal(child.exitCode, null, `a program stopped; see ${output}`);
    const value = await check();
    if (value) return value;
    assert(Date.now() < end, `timed out after ${seconds}s: ${what}`);
    await new Promise(done => setTimeout(done, 250));
  }
}
const exists = path => access(path).then(() => true, () => false);
/** Claude keeps a project's sessions in a folder named after its path. */
async function ownSessions() {
  const root = join(process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude'), 'projects');
  return (await readdir(root).catch(() => [])).filter(name => name.includes(basename(work))).map(name => join(root, name));
}

try {
  await start('ferry-server', []);
  await wait('server start', async () => (await fetch(`${origin}/api/status`).catch(() => undefined))?.ok, 60);
  owner = await request.newContext();
  const api = async (path, data, method = data ? 'POST' : 'GET') => {
    const response = await owner.fetch(`${origin}/api${path}`, { method, headers: { 'X-Ferry-Request': '1' }, ...(data ? { data } : {}) });
    assert(response.ok(), `${method} ${path}: ${response.status()} ${await response.text()}`);
    return response.status() === 204 ? null : response.json();
  };
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-claude-live-acceptance', token: (await readFile(join(env.FERRY_DATA_DIR, 'setup-token'), 'utf8')).trim() });
  const root = `/workspaces/${(await api('/workspaces', { name: 'Claude live', slug: 'claude-live' })).id}`;
  const host = await api(`${root}/nodes`, { name: 'Runner', connection: 'runner', runner_auto_update: 'off' });
  await start('ferry-runner', ['--server', origin, '--token', (await api(`${root}/runner-tokens`, { host_id: host.id })).token, '--state-dir', join(work, 'runner')]);
  await wait('Runner online', async () => (await api(`${root}/nodes/${host.id}`)).state === 'online', 60);
  const me = await api('/me');
  const model = await api(`${root}/ai-models`, { name: 'Claude', kind: 'cli', runtime: 'claude', state: 'enabled', host_mode: 'fixed', hosts: [host.id] });
  const agent = await api(`${root}/ai-agents`, { name: 'Lead', model_profile_id: model.id, owner_id: me.user.id, permission: 'on_request', visibility: 'workspace', state: 'enabled' });
  const room = `${root}/conversations/${(await api(`${root}/conversations`, { agent_id: agent.id, cwd: await realpath(project) })).id}`;
  await wait('introduction', async () => (await api(room)).turns.every(turn => ENDED.includes(turn.state)), 180);

  /** Sends one message; `answer` handles each question; returns the finished turn, its events and when each was seen. */
  async function turn(prompt, answer) {
    const { id } = await api(`${room}/turns`, { prompt, attachments: [], client_id: crypto.randomUUID() }), answered = new Set(), events = [];
    let after = 0;
    const read = async () => { for (let more = true; more;) { const page = await api(`${room}/events?after=${after}`); events.push(...page.items.filter(item => item.turn_id === id)); ({ next: after, has_more: more } = page); } };
    const row = await wait('the turn', async () => {
      const current = await allow(id);
      for (const [key, item] of Object.entries(current?.decisions ?? {})) if (item.tool === 'ferry_ask_user' && !item.resolved && !item.response && !answered.has(key)) {
        answered.add(key);
        await answer(id, key, item.input.questions);
      }
      return current && ENDED.includes(current.state) && current;
    }, 240);
    await read();
    await writeFile(join(output, `turn-${report.checks.length}.json`), JSON.stringify(events, null, 2));
    assert.equal(row.state, 'completed', JSON.stringify(row));
    return { row, events, answered };
  }
  /** Allows the native approvals a turn waits for. */
  async function allow(id) {
    const row = (await api(room)).turns.find(item => item.id === id);
    for (const [key, item] of Object.entries(row?.decisions ?? {})) if (item.tool !== 'ferry_ask_user' && item.decision === null && !item.resolved)
      await api(`${room}/turns/${id}/decisions`, { request_id: key, allow: true }).catch(() => {});
    return row;
  }
  const reply = async id => (await api(room)).messages.find(item => item.turn_id === id && item.role === 'assistant');

  const first = await turn('Write a story of about 250 words about a lighthouse. Use no tools and no headings.');
  const text = first.events.filter(item => item.event.type === 'text' && !item.event.parent_item_id);
  const parts = text.filter(item => !item.event.replace), whole = text.filter(item => item.event.replace);
  assert(parts.length >= 5, `the answer arrived in ${parts.length} parts`);
  assert.equal(parts.map(item => item.event.text).join(''), whole.map(item => item.event.text).join(''), 'the parts differ from the complete text');
  const lead = whole.at(-1).created_at - parts[0].created_at;
  assert(lead > 1000, `the first words came only ${lead} ms before the complete text`);
  assert.equal((await reply(first.row.id)).prompt.trim(), whole.map(item => item.event.text).join('').trim());
  pass(`the answer arrives in ${parts.length} parts, the first ${lead} ms before the complete text, and ends identical`);

  const second = await turn('Call AskUserQuestion once with two questions: 1) single choice "Which colour?" with the options Red and Blue; 2) multiSelect true "Which fruits?" with the options Apple, Pear and Plum. Then reply with exactly the answers you received.', async (id, key, questions) => {
    assert.deepEqual(questions.map(question => [question.question, question.multiSelect]), [['Which colour?', false], ['Which fruits?', true]]);
    await api(`${room}/turns/${id}/question-answers`, { request_id: key, action: 'continue', answers: [{ options: [1] }, { options: [0, 2], text: 'also figs' }] });
  });
  assert.equal(second.answered.size, 1, 'Claude asked nothing');
  const said = (await reply(second.row.id)).prompt;
  for (const word of ['Blue', 'Apple', 'Plum', 'figs']) assert.match(said, new RegExp(word), said);
  assert.doesNotMatch(said, /Red|Pear/, said);
  assert.equal(Object.values(second.row.decisions)[0].resolved, 'answered');
  pass("Claude's own question is answered in the conversation and it continues with the answers");

  // A background command outlives the answer; both ends are reported.
  const third = await turn('Run this exact command with run_in_background true: sleep 12; echo late-news; exit 3 . Do not wait for it: answer at once with exactly: started.');
  const states = third.events.filter(item => item.event.background).map(item => item.event.background.state);
  assert.deepEqual([states[0], states.at(-1)], ['running', 'failed'], JSON.stringify(states));
  const ended = third.events.findLast(item => item.event.background).created_at;
  const answered = third.events.find(item => item.event.type === 'text' && /started/i.test(item.event.text));
  assert(ended - answered.created_at > 5000, 'the command did not outlive the answer');
  pass(`a background command runs ${Math.round((ended - answered.created_at) / 1000)} s beyond the answer and is shown as failed`);

  // Ending what never ends keeps the answer.
  const { id: open } = await api(`${room}/turns`, { prompt: 'Run this exact command with run_in_background true: sleep 900 . Do not wait for it: answer at once with exactly: serving.', attachments: [], client_id: crypto.randomUUID() });
  await wait('the answer beside a running command', async () => (await allow(open))?.state === 'running' && /serving/i.test((await reply(open))?.prompt ?? '') &&
    (await api(`${room}/events?after=0`)).items.some(item => item.turn_id === open && item.event.type === 'background_waiting' && item.event.waiting), 180);
  await api(`${room}/turns/${open}/cancellations`, {});
  const last = await wait('the turn to end', async () => { const row = (await api(room)).turns.find(item => item.id === open); return ENDED.includes(row.state) && row; }, 60);
  assert.equal(last.state, 'completed', JSON.stringify(last));
  pass('ending background work keeps the answer and completes the turn');
  report.result = 'PASS';
} catch (error) {
  report.error = String(error?.stack ?? error);
  console.error(error);
  process.exitCode = 1;
} finally {
  await owner?.dispose();
  for (const child of processes.reverse()) if (child.exitCode === null && child.signalCode === null) { const ended = once(child, 'exit'); child.kill(); await ended; }
  for (const file of logs) await file.close();
  for (const path of await ownSessions()) await rm(path, { recursive: true, force: true });
  await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }).catch(error => console.error(error.message));
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(report.result, join(output, 'report.json'));
}
