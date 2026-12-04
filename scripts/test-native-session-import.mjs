/** Isolated Server/Runner acceptance for fixed-host models and importing a
 * CLI's own session (T21). Uses the real signed-in Claude Code CLI: it makes a
 * throwaway session in a temporary directory, imports it, continues it from
 * Ferry, waits while the Runner is away, and deletes that session afterwards.
 * Never touches existing CLI sessions. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, mkdir, open, readFile, readdir, rm, writeFile, realpath } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { createServer } from 'node:net';
import { request } from 'playwright';

const work = await mkdtemp(join(tmpdir(), 'native-import-'));
const state = join(work, 'runner');
const project = join(work, 'project');
await mkdir(state);
await mkdir(project);
const listener = createServer();
await new Promise(r => listener.listen(0, '127.0.0.1', r));
const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
await new Promise(r => listener.close(r));
const env = { ...process.env, FERRY_BIND: bind, FERRY_DATA_DIR: join(work, 'server') };
const runtimePath = process.env.PATH;
for (const key of Object.keys(env)) if (key.toUpperCase() === 'PATH') delete env[key];
env.PATH = runtimePath;
for (const key of ['FERRY_DATABASE_URL', 'FERRY_REDIS_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
const suffix = process.platform === 'win32' ? '.exe' : '';
const serverLog = await open(join(work, 'server.log'), 'a'), runnerLog = await open(join(work, 'runner.log'), 'a');
const evidence = join(process.env.LOCALAPPDATA ?? tmpdir(), 'ferry-verification', 't21');
let server, runner, sessionId;
const contexts = [];
const report = { result: 'RUNNING', work, checks: [] };
const pass = name => { report.checks.push(name); console.log('PASS', name); };
async function wait(fn, rounds = 400) {
  for (let i = 0; i < rounds; i++) { if (await fn()) return; await new Promise(r => setTimeout(r, 250)); }
  throw Error('Acceptance condition timed out');
}
async function stop(proc) {
  if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
  const ended = once(proc, 'exit'); proc.kill(); await ended;
}
async function claude(args, input) {
  // The prompt goes through stdin: a Windows shell would split it into words.
  const child = spawn('claude', args, { cwd: project, env, windowsHide: true, shell: process.platform === 'win32', stdio: ['pipe', 'pipe', 'pipe'] });
  child.stdin.end(input);
  let out = '';
  child.stdout.on('data', chunk => { out += chunk; });
  child.stderr.on('data', chunk => { out += chunk; });
  const [code] = await once(child, 'exit');
  assert.equal(code, 0, out);
  return out;
}
/** The session file the throwaway session wrote under the real CLI home. */
async function sessionFiles(id) {
  const root = join(process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude'), 'projects');
  const found = [];
  for (const dir of await readdir(root).catch(() => [])) {
    const names = await readdir(join(root, dir)).catch(() => []);
    if (names.includes(`${id}.jsonl`)) found.push({ dir: join(root, dir), names });
  }
  return found;
}
try {
  // A real Claude Code session to import: made here, deleted at the end.
  const made = JSON.parse(await claude(['-p', '--output-format', 'json'], 'Remember the code word ORCHID4417 for later. Reply with only OK.'));
  sessionId = made.session_id;
  assert(sessionId, JSON.stringify(made));
  pass('a throwaway Claude Code session exists on the host');

  server = spawn(resolve(process.env.FERRY_BINARY || `target/debug/ferry-server${suffix}`), [], { env, windowsHide: true, stdio: ['ignore', serverLog.fd, serverLog.fd] });
  await wait(async () => { assert.equal(server.exitCode, null); try { return (await fetch(origin + '/api/status')).ok; } catch { return false; } });
  const owner = await request.newContext(); contexts.push(owner);
  const admin = async (path, data, method = data ? 'POST' : 'GET', expected) => {
    const response = await owner.fetch(origin + '/api' + path, { method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' }, ...(data ? { data } : {}) });
    assert(expected ? response.status() === expected : response.ok(), `${method} ${path}: ${response.status()} ${await response.text()}`);
    return response.status() === 204 ? null : response.json();
  };
  await admin('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-import-acceptance', token: (await readFile(join(env.FERRY_DATA_DIR, 'setup-token'), 'utf8')).trim() });
  const workspace = await admin('/workspaces', { name: 'Import acceptance', slug: 'import-acceptance' });
  const root = `/workspaces/${workspace.id}`;
  const host = await admin(root + '/nodes', { name: 'Fixed runner', connection: 'runner', runner_auto_update: 'off' });
  const startRunner = async () => {
    const token = await admin(root + '/runner-tokens', { host_id: host.id });
    runner = spawn(resolve(process.env.FERRY_RUNNER_BINARY || `target/debug/ferry-runner${suffix}`), ['--server', origin, '--token', token.token, '--state-dir', state], { env, windowsHide: true, stdio: ['ignore', runnerLog.fd, runnerLog.fd] });
    await wait(async () => { assert.equal(runner.exitCode, null); return (await admin(root + '/nodes/' + host.id)).state === 'online'; });
  };
  await startRunner();
  // T23: a login-only CLI model loads its model list from its execution host.
  const catalog = await admin(root + '/ai-models/model-discoveries', { runtime: 'codex', host_id: host.id });
  assert(Array.isArray(catalog.models) && catalog.models.length > 0, JSON.stringify(catalog));
  pass('the execution host lists the login-only Codex models for the model page');
  const me = await admin('/me');
  const dynamic = await admin(root + '/ai-models', { name: 'Claude anywhere', kind: 'cli', runtime: 'claude', state: 'enabled' });
  const fixed = await admin(root + '/ai-models', { name: 'Claude on the fixed runner', kind: 'cli', runtime: 'claude', state: 'enabled', host_mode: 'fixed', hosts: [host.id] });
  assert.equal(fixed.host_mode, 'fixed');
  const agent = (name, model) => admin(root + '/ai-agents', { name, model_profile_id: model.id, owner_id: me.user.id, permission: 'read_only', visibility: 'workspace', state: 'enabled' });
  const floating = await agent('Floating', dynamic);
  const pinned = await agent('Pinned', fixed);

  await admin(root + '/native-sessions?agent_id=' + floating.id, undefined, 'GET', 409);
  pass('a dynamic-host model cannot import CLI sessions');
  const listed = await admin(root + '/native-sessions?agent_id=' + pinned.id);
  const item = listed.items.find(row => row.id === sessionId);
  assert(item, 'the throwaway session is listed');
  assert.equal((await realpath(item.cwd)).toLowerCase(), (await realpath(project)).toLowerCase());
  assert.equal(listed.host.name, 'Fixed runner');
  pass('the fixed host lists its Claude Code sessions with their directory');

  const conversation = await admin(root + '/conversations', { agent_id: pinned.id, native_session_id: sessionId });
  const path = root + '/conversations/' + conversation.id;
  let detail = await admin(path);
  const roles = detail.messages.map(m => m.role);
  assert.deepEqual(roles.slice(0, 2), ['user', 'assistant'], JSON.stringify(detail.messages));
  assert.match(detail.messages[0].prompt, /ORCHID4417/);
  assert.equal(roles.at(-1), 'notice');
  assert.equal(detail.turns.length, 0);
  pass('importing copies the session history read-only and starts no turn');

  const send = prompt => admin(path + '/turns', { prompt, attachments: [], client_id: crypto.randomUUID() });
  const settled = async (turn, expected = 'completed') => {
    await wait(async () => {
      detail = await admin(path);
      const saved = detail.turns.find(row => row.id === turn.id);
      if (!saved || ['queued', 'running', 'stopping', 'waiting'].includes(saved.state)) return false;
      assert.equal(saved.state, expected, JSON.stringify(saved));
      return true;
    }, 1200);
    return detail.messages.filter(m => m.role === 'assistant').at(-1)?.prompt ?? '';
  };
  const reply = await settled(await send('What code word did I ask you to remember? Reply with only the word.'));
  assert.match(reply, /ORCHID4417/, reply);
  const files = await sessionFiles(sessionId);
  assert.equal(files.length, 1, 'the conversation continued the same native session file');
  pass('the first Ferry message continues the imported native session on its host');

  // An unpinned Agent that may use native tools: Claude runs a shell command
  // after approval, and its thinking and the command appear as steps.
  const created = await admin(root + '/ai-agents', { name: 'Builder', model_profile_id: dynamic.id, owner_id: me.user.id, permission: 'on_request', visibility: 'workspace', state: 'enabled' });
  const builder = await admin(root + '/ai-agents/' + created.id);
  assert.equal(builder.host_id, '0');
  assert.equal(builder.permission, 'on_request');
  const room = await admin(root + '/conversations', { agent_id: builder.id, cwd: project });
  const roomPath = root + '/conversations/' + room.id;
  // A new conversation first introduces its Agent.
  await wait(async () => (await admin(roomPath)).turns.every(t => !['queued', 'running', 'stopping', 'waiting'].includes(t.state)), 1200);
  const asked = await admin(roomPath + '/turns', { prompt: 'Think step by step about whether 2^31-1 is prime, then run exactly this shell command with the Bash tool: `echo FERRY_SHELL_OK > shell-proof.txt && cat shell-proof.txt` and reply with its output only.', attachments: [], client_id: crypto.randomUUID() });
  const approved = new Set();
  let finished;
  await wait(async () => {
    const row = (await admin(roomPath)).turns.find(t => t.id === asked.id);
    for (const [id, item] of Object.entries(row?.decisions ?? {})) {
      if (item.decision === null && !approved.has(id)) {
        approved.add(id);
        await admin(roomPath + '/turns/' + asked.id + '/decisions', { request_id: id, allow: true });
      }
    }
    if (row && !['queued', 'running', 'stopping', 'waiting'].includes(row.state)) { finished = row; return true; }
    return false;
  }, 1200);
  assert.equal(finished.state, 'completed', JSON.stringify(finished));
  // Writing a file is not something Claude runs without asking.
  report.approvals = approved.size;
  assert(approved.size > 0, 'Claude asked before running the command');
  assert.equal((await readFile(join(project, 'shell-proof.txt'), 'utf8')).trim(), 'FERRY_SHELL_OK');
  const events = (await admin(roomPath + '/events?after=0')).items.map(item => item.event);
  const bash = events.find(e => e.type === 'tool' && e.name === 'Bash' && e.state === 'finished');
  assert(bash && /FERRY_SHELL_OK/.test(bash.output?.text ?? ''), JSON.stringify(events.filter(e => e.type === 'tool')));
  pass('an unpinned Agent with native tool permission runs an approved shell command as a step with its output');
  const thinking = events.find(e => e.type === 'tool' && e.name === 'thinking');
  assert(thinking && (thinking.output?.text ?? '').trim(), JSON.stringify(events.filter(e => e.type === 'tool').map(e => e.name)));
  pass('the thinking of Claude appears as a thinking step');

  // The fixed host goes away: the message waits, then runs once it is back.
  await stop(runner);
  await wait(async () => (await admin(root + '/nodes/' + host.id)).state === 'offline');
  const waiting = await send('Reply with only the word READY.');
  await wait(async () => (await admin(path)).turns.find(row => row.id === waiting.id)?.state === 'waiting', 400);
  detail = await admin(path);
  assert.match(detail.turns.find(row => row.id === waiting.id).error, /Waiting for host Fixed runner/);
  pass('a message for an offline fixed host waits instead of failing');
  await startRunner();
  assert.match(await settled(waiting), /READY/);
  pass('the waiting message runs by itself once the fixed host is back');

  report.result = 'PASS';
} catch (error) {
  report.result = 'FAIL';
  report.error = String(error?.stack ?? error);
  console.error(error);
  process.exitCode = 1;
} finally {
  for (const context of contexts) await context.dispose().catch(() => {});
  await stop(runner);
  await stop(server);
  // Remove only what this run created in the CLI's home.
  // The CLI may spell the temporary path short or long: clear both folders.
  const cliProjects = join(process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude'), 'projects');
  for (const name of await readdir(cliProjects).catch(() => []))
    if (name.includes(basename(work))) await rm(join(cliProjects, name), { recursive: true, force: true });
  if (sessionId) for (const { dir } of await sessionFiles(sessionId)) {
    await rm(join(dir, `${sessionId}.jsonl`), { force: true });
    await rm(join(dir, sessionId), { recursive: true, force: true });
    // The CLI's folder for this run's unique temporary project is ours too.
    if (dir.includes(basename(work))) await rm(dir, { recursive: true, force: true });
  }
  await mkdir(evidence, { recursive: true });
  await writeFile(join(evidence, 'report.json'), JSON.stringify(report, null, 2));
  console.log(report.result, join(evidence, 'report.json'));
}
