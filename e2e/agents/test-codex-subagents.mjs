/** A Codex sub-agent's commands ask for approval in the conversation, with a real server, Runner and
 * signed-in Codex CLI: an approved one runs, and in the next turn a refused one does not, while both
 * turns end normally. Makes two short model turns and removes the CLI sessions it created. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, open, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { request } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';

const output = await evidence('codex-subagents');
const work = await mkdtemp(join(tmpdir(), 'codex-subagents-')), project = join(work, 'project');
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
/** Rollouts whose first line names this run's own directory. */
async function ownSessions() {
  const root = join(process.env.CODEX_HOME || join(homedir(), '.codex'), 'sessions'), found = [];
  for (const back of [0, 1]) {
    const day = new Date(Date.now() - back * 86_400_000), parts = [day.getFullYear(), day.getMonth() + 1, day.getDate()].map(n => String(n).padStart(2, '0'));
    const folder = join(root, ...parts);
    for (const name of await readdir(folder).catch(() => []))
      if ((await readFile(join(folder, name), 'utf8').catch(() => '')).split('\n', 1)[0].includes(basename(work))) found.push(join(folder, name));
  }
  return found;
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
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-subagent-acceptance', token: (await readFile(join(env.FERRY_DATA_DIR, 'setup-token'), 'utf8')).trim() });
  const root = `/workspaces/${(await api('/workspaces', { name: 'Sub-agents', slug: 'sub-agents' })).id}`;
  const host = await api(`${root}/nodes`, { name: 'Runner', connection: 'runner', runner_auto_update: 'off' });
  await start('ferry-runner', ['--server', origin, '--token', (await api(`${root}/runner-tokens`, { host_id: host.id })).token, '--state-dir', join(work, 'runner')]);
  await wait('Runner online', async () => (await api(`${root}/nodes/${host.id}`)).state === 'online', 60);
  const me = await api('/me');
  const model = await api(`${root}/ai-models`, { name: 'Codex', kind: 'cli', runtime: 'codex', state: 'enabled', host_mode: 'fixed', hosts: [host.id] });
  const agent = await api(`${root}/ai-agents`, { name: 'Lead', model_profile_id: model.id, owner_id: me.user.id, permission: 'on_request', visibility: 'workspace', state: 'enabled' });
  const room = `${root}/conversations/${(await api(`${root}/conversations`, { agent_id: agent.id, cwd: await realpath(project) })).id}`;
  await wait('introduction', async () => (await api(room)).turns.every(turn => ENDED.includes(turn.state)), 180);

  /** Sends one message and answers every native approval; returns the finished turn and its events. */
  async function turn(prompt, allow) {
    const { id } = await api(`${room}/turns`, { prompt, attachments: [], client_id: crypto.randomUUID() }), answered = new Set();
    const row = await wait('the turn', async () => {
      const current = (await api(room)).turns.find(item => item.id === id);
      for (const [key, item] of Object.entries(current?.decisions ?? {})) if (item.decision === null && !item.resolved && !answered.has(key)) {
        answered.add(key);
        await api(`${room}/turns/${id}/decisions`, { request_id: key, allow });
      }
      return current && ENDED.includes(current.state) && current;
    }, 240);
    const events = [];
    for (let after = 0, more = true; more;) {
      const page = await api(`${room}/events?after=${after}`);
      events.push(...page.items.filter(item => item.turn_id === id).map(item => item.event));
      ({ next: after, has_more: more } = page);
    }
    return { row, events, answered };
  }
  const task = name => `have it run exactly this one shell command in the current directory: echo FERRY_OK > ${name} . It must request approval if needed, and stop after the first attempt even if refused. Wait for it, then report the outcome. Do not run any command yourself.`;

  const first = await turn(`Spawn exactly one sub-agent and ${task('approved.txt')}`, true);
  await writeFile(join(output, 'first-turn.json'), JSON.stringify(first.events, null, 2));
  assert.equal(first.row.state, 'completed', JSON.stringify(first.row));
  pass('a turn that uses a sub-agent completes');
  const asked = first.events.find(event => event.type === 'approval' && event.parent_item_id);
  assert(asked, `no approval belongs to a sub-agent: ${JSON.stringify(first.events.filter(event => event.type === 'approval'))}`);
  assert(first.events.some(event => event.type === 'tool' && event.item_id === asked.parent_item_id), 'the approval names a step that is not shown');
  pass("the sub-agent's approval is shown under its own step");
  assert.match(await readFile(join(project, 'approved.txt'), 'utf16le').then(text => text.includes('FERRY_OK') ? text : readFile(join(project, 'approved.txt'), 'utf8')), /FERRY_OK/);
  pass('the approved command ran');

  const second = await turn(`Send a follow-up task to the same sub-agent you already have (spawn a new one only if it cannot be reached) and ${task('refused.txt')}`, false);
  await writeFile(join(output, 'second-turn.json'), JSON.stringify(second.events, null, 2));
  assert(second.answered.size, 'the second turn asked for no approval');
  assert.equal(second.row.state, 'completed', JSON.stringify(second.row));
  assert.equal(await exists(join(project, 'refused.txt')), false, 'a refused command ran');
  pass('refusing stops only that command, and the next turn still completes');
  report.result = 'PASS';
} catch (error) {
  report.error = String(error?.stack ?? error);
  console.error(error);
  process.exitCode = 1;
} finally {
  await owner?.dispose();
  for (const child of processes.reverse()) if (child.exitCode === null && child.signalCode === null) { const ended = once(child, 'exit'); child.kill(); await ended; }
  for (const file of logs) await file.close();
  for (const path of await ownSessions()) await rm(path, { force: true });
  await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }).catch(error => console.error(error.message));
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(report.result, join(output, 'report.json'));
}
