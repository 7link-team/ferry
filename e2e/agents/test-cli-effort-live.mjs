/** The signed-in Codex and Claude Code with a real server and Runner: a chosen reasoning effort is what the
 * CLI's own record or command line shows, and clearing it brings the host's own setting back in the same
 * conversation. Makes a few one-word model turns. CODEX_MODEL names the Codex model to use. */
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, open, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { request } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';

const codexModel = process.env.CODEX_MODEL;
assert(codexModel, 'CODEX_MODEL is required');
const output = await evidence('cli-effort-live');
const work = await mkdtemp(join(tmpdir(), 'cli-effort-')), project = join(work, 'project');
await mkdir(project);
const listener = createServer();
await new Promise(done => listener.listen(0, '127.0.0.1', done));
const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
await new Promise(done => listener.close(done));
const env = { ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^FERRY_/i.test(key))), FERRY_BIND: bind, FERRY_DATA_DIR: join(work, 'server') };
const ENDED = ['completed', 'failed', 'interrupted', 'cancelled', 'timed_out'];
const processes = [], logs = [], records = new Set(), report = { result: 'FAIL', checks: [] };
const pass = name => { report.checks.push(name); console.log('PASS', name); };
let owner;

async function start(name, args) {
  const file = await open(join(output, `${name}.log`), 'w');
  logs.push(file);
  const child = spawn(builtBinary(name), args, { env, windowsHide: true, stdio: ['ignore', file.fd, file.fd] });
  processes.push(child);
  await once(child, 'spawn');
}
async function wait(what, check, seconds, every = 250) {
  for (const end = Date.now() + seconds * 1000; ;) {
    for (const child of processes) assert.equal(child.exitCode, null, `a program stopped; see ${output}`);
    const value = await check();
    if (value) return value;
    assert(Date.now() < end, `timed out after ${seconds}s: ${what}`);
    await new Promise(done => setTimeout(done, every));
  }
}
async function files(root) {
  return (await readdir(root, { recursive: true }).catch(() => [])).map(name => join(root, name)).filter(name => name.endsWith('.jsonl'));
}
/** The effort of every turn Codex recorded for this project, oldest first. */
async function codexEfforts() {
  const found = [];
  for (const file of await files(join(process.env.CODEX_HOME || join(homedir(), '.codex'), 'sessions'))) {
    if (records.has(`-${file}`)) continue;
    const text = await readFile(file, 'utf8').catch(() => '');
    // Only a session started in this run's own directory may be read, and later removed.
    let cwd = '';
    try { cwd = JSON.parse(text.slice(0, text.indexOf('\n'))).payload.cwd ?? ''; } catch { continue; }
    if (!cwd.includes(basename(work))) { records.add(`-${file}`); continue; }
    records.add(file);
    for (const line of text.split('\n')) if (line.includes('"turn_context"')) found.push(JSON.parse(line).payload.effort);
  }
  return found;
}
/** Command lines of the Claude processes this Runner started. */
function claudeCommands() {
  const text = process.platform === 'win32'
    ? execFileSync('powershell', ['-NoProfile', '-Command', "Get-CimInstance Win32_Process -Filter \"Name='claude.exe' or Name='node.exe'\" | ForEach-Object { $_.CommandLine }"], { encoding: 'utf8', windowsHide: true })
    : execFileSync('ps', ['-axo', 'args'], { encoding: 'utf8' });
  return text.split(/\r?\n/).filter(line => line.includes('--allowedTools') && line.includes('--input-format'));
}

try {
  for (const file of await files(join(process.env.CODEX_HOME || join(homedir(), '.codex'), 'sessions'))) records.add(`-${file}`);
  await start('ferry-server', []);
  await wait('server start', async () => (await fetch(`${origin}/api/status`).catch(() => undefined))?.ok, 60);
  owner = await request.newContext();
  const api = async (path, data, method = data ? 'POST' : 'GET') => {
    const response = await owner.fetch(`${origin}/api${path}`, { method, headers: { 'X-Ferry-Request': '1' }, ...(data ? { data } : {}) });
    assert(response.ok(), `${method} ${path}: ${response.status()} ${await response.text()}`);
    return response.status() === 204 ? null : response.json();
  };
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-cli-effort-acceptance', token: (await readFile(join(env.FERRY_DATA_DIR, 'setup-token'), 'utf8')).trim() });
  const root = `/workspaces/${(await api('/workspaces', { name: 'Effort', slug: 'effort' })).id}`;
  const host = await api(`${root}/nodes`, { name: 'Runner', connection: 'runner', runner_auto_update: 'off' });
  await start('ferry-runner', ['--server', origin, '--token', (await api(`${root}/runner-tokens`, { host_id: host.id })).token, '--state-dir', join(work, 'runner')]);
  await wait('Runner online', async () => (await api(`${root}/nodes/${host.id}`)).state === 'online', 60);
  const me = await api('/me');

  const catalog = await api(`${root}/ai-models/model-discoveries`, { runtime: 'codex', host_id: host.id });
  const listed = catalog.efforts.find(row => row.id === codexModel);
  assert(listed?.efforts.includes('low'), JSON.stringify(listed));
  pass(`the host lists the levels of ${codexModel}: ${listed.efforts.join(', ')}`);

  async function room(runtime, model, effort) {
    const body = { name: runtime, kind: 'cli', runtime, state: 'enabled', host_mode: 'fixed', hosts: [host.id], models: model ? [model] : [], default_model: model, cli_options: effort && { reasoning_effort: effort } };
    let saved = await api(`${root}/ai-models`, body);
    const agent = await api(`${root}/ai-agents`, { name: runtime, model_profile_id: saved.id, owner_id: me.user.id, permission: 'on_request', visibility: 'workspace', state: 'enabled' });
    const path = `${root}/conversations/${(await api(`${root}/conversations`, { agent_id: agent.id, cwd: await realpath(project) })).id}`;
    await wait('introduction', async () => (await api(path)).turns.every(turn => ENDED.includes(turn.state)), 180);
    return {
      async turn(watch) {
        const { id } = await api(`${path}/turns`, { prompt: 'Reply with exactly: ok. Use no tools.', attachments: [], client_id: crypto.randomUUID() });
        const seen = [];
        const row = await wait('the turn', async () => {
          if (watch) seen.push(...watch());
          const current = (await api(path)).turns.find(item => item.id === id);
          return current && ENDED.includes(current.state) && current;
        }, 180, watch ? 50 : 250);
        assert.equal(row.state, 'completed', JSON.stringify(row));
        return seen;
      },
      async choose(next) { saved = await api(`${root}/ai-models/${saved.id}`, { ...body, version: saved.version, cli_options: next && { reasoning_effort: next } }, 'PATCH'); },
    };
  }

  // The host's own effort, whatever this machine is configured to use.
  const codex = await room('codex', codexModel, null);
  await codex.turn();
  const own = (await codexEfforts()).at(-1);
  const chosen = listed.efforts.find(level => level !== own && level !== 'none');
  await codex.choose(chosen);
  await codex.turn();
  assert.equal((await codexEfforts()).at(-1), chosen);
  await codex.choose(null);
  await codex.turn();
  assert.equal((await codexEfforts()).at(-1), own);
  pass(`Codex runs with ${chosen} when chosen and returns to its own ${own} in the same conversation`);

  const claude = await room('claude', '', 'low');
  const with_ = await claude.turn(claudeCommands);
  assert(with_.length && with_.every(line => /--effort"? "?low/.test(line)), with_[0] ?? 'no Claude process was seen');
  await claude.choose(null);
  const without = await claude.turn(claudeCommands);
  assert(without.length && without.every(line => !line.includes('--effort')), without[0] ?? 'no Claude process was seen');
  pass('Claude Code starts with --effort low when chosen and without the option otherwise');
  report.result = 'PASS';
} catch (error) {
  report.error = String(error?.stack ?? error);
  console.error(error);
  process.exitCode = 1;
} finally {
  await owner?.dispose();
  for (const child of processes.reverse()) if (child.exitCode === null && child.signalCode === null) { const ended = once(child, 'exit'); child.kill(); await ended; }
  for (const file of logs) await file.close();
  for (const file of records) if (!file.startsWith('-')) await rm(file, { force: true });
  const sessions = join(process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude'), 'projects');
  for (const name of (await readdir(sessions).catch(() => [])).filter(name => name.includes(basename(work)))) await rm(join(sessions, name), { recursive: true, force: true });
  await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }).catch(error => console.error(error.message));
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(report.result, join(output, 'report.json'));
}
