/** Real signed-in Codex AppServer, Runner and Server goal projection. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { constants } from 'node:fs';
import { copyFile, mkdir, open, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, delimiter, dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { request } from 'playwright';
import { wait } from '../lib/conversation-stream.mjs';
import { builtBinary, evidence, freePort } from '../lib/env.mjs';

const executable = process.platform === 'win32' ? 'codex.exe' : 'codex';
assert(process.env.CODEX_BINARY, 'Set CODEX_BINARY to the native Codex executable');
const codex = await realpath(resolve(process.env.CODEX_BINARY));
assert.equal(basename(codex).toLowerCase(), executable, 'Set CODEX_BINARY to the native Codex executable');
const auth = resolve(process.env.CODEX_AUTH_FILE || join(process.env.CODEX_HOME || join(homedir(), '.codex'), 'auth.json'));
const providerUrl = process.env.CODEX_GOAL_PROVIDER_URL;
const providerToken = process.env.CODEX_GOAL_PROVIDER_TOKEN;
assert(Boolean(providerUrl) === Boolean(providerToken), 'Set both CODEX_GOAL_PROVIDER_URL and CODEX_GOAL_PROVIDER_TOKEN for a custom provider');
const output = await realpath(await evidence('codex-native-goal'));
const work = join(output, 'run');
const bind = `127.0.0.1:${await freePort()}`;
const origin = `http://${bind}`;
const data = join(work, 'server');
const state = join(work, 'runner');
const path = Object.entries(process.env).find(([key]) => /^path$/i.test(key))?.[1] ?? '';
const env = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(ferry_|path$|codex_|openai_)/i.test(key))),
  PATH: [dirname(codex), path].join(delimiter), FERRY_BIND: bind, FERRY_DATA_DIR: data,
};
const ended = ['completed', 'failed', 'interrupted', 'cancelled', 'timed_out'];
const report = { result: 'FAIL', checks: [] };
const services = [];
let owner;
let stage = 'initialize isolated Codex home';

function pass(check) {
  report.checks.push(check);
  console.log('PASS', check);
}

async function stop(child) {
  if (!child.pid || child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, 'exit', { signal: AbortSignal.timeout(10_000) });
  child.kill();
  await exited;
}

async function start(name, args) {
  const log = await open(join(output, `${name}.log`), 'w');
  try {
    const child = spawn(builtBinary(name), args, { cwd: work, env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
    services.push(child);
    await once(child, 'spawn');
    return child;
  } finally {
    await log.close();
  }
}

// Mutate the provider outside Ferry, just as an external native Codex client would.
async function changeGoal({ cwd, thread: threadId, home }, settings) {
  const child = spawn(codex, ['app-server'], {
    cwd, env: { ...env, CODEX_HOME: join(home, '.codex'), HOME: home, USERPROFILE: home,
      APPDATA: join(home, 'AppData', 'Roaming'), LOCALAPPDATA: join(home, 'AppData', 'Local') },
    windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'],
  });
  child.stdin.on('error', () => {});
  const input = createInterface({ input: child.stdout });
  const lines = input[Symbol.asyncIterator]();
  const timeout = setTimeout(() => child.kill(), 30_000);
  let sequence = 0;
  function send(message) {
    return new Promise((done, fail) => child.stdin.write(JSON.stringify(message) + '\n', error => error ? fail(error) : done()));
  }
  async function rpc(method, params) {
    const id = ++sequence;
    await send({ id, method, params });
    for (;;) {
      const { done, value } = await lines.next();
      assert(!done, `Codex stopped before answering ${method}`);
      const message = JSON.parse(value);
      if (message.id !== id) continue;
      const reason = typeof message.error?.message === 'string' ? message.error.message.split(/\r?\n/, 1)[0].slice(0, 220) : '';
      assert(!message.error && Object.hasOwn(message, 'result'),
        `${method} did not succeed (RPC code ${message.error?.code ?? 'unknown'}) ${reason}`.trim());
      return message.result;
    }
  }
  try {
    await once(child, 'spawn');
    await rpc('initialize', {
      clientInfo: { name: 'ferry_goal_acceptance', version: '1.0.0' }, capabilities: { experimentalApi: true },
    });
    await send({ method: 'initialized' });
    const { thread } = await rpc('thread/resume', { threadId, cwd });
    assert.equal(thread.id, threadId, 'Native control opened a different Codex thread');
    if (settings) await rpc('thread/goal/set', { threadId, origin: 'user', ...settings });
    else await rpc('thread/goal/clear', { threadId, origin: 'user' });
    const { goal } = await rpc('thread/goal/get', { threadId });
    if (settings) {
      assert.equal(goal?.threadId, threadId);
      assert.equal(goal?.objective, settings.objective);
      assert.equal(goal?.status, settings.status);
    } else assert.equal(goal, null, 'Codex still reports a goal after clearing it');
  } finally {
    clearTimeout(timeout);
    input.close();
    child.stdin.destroy();
    await stop(child);
  }
}

await mkdir(work, { mode: 0o700 });
try {
  await rm(join(output, 'report.json'), { force: true });
  await mkdir(state);
  await writeFile(join(state, 'agent-runtime.json'), JSON.stringify({ isolate_config: true }));

  stage = 'enroll real Runner';
  const server = await start('ferry-server', []);
  await wait('Server to start', async () => {
    assert.equal(server.exitCode, null, 'Server exited');
    return (await fetch(origin + '/api/status', { signal: AbortSignal.timeout(2_000) }).catch(() => null))?.ok;
  }, 60_000);
  owner = await request.newContext();
  async function api(endpoint, body) {
    const response = await owner.fetch(origin + '/api' + endpoint, {
      method: body === undefined ? 'GET' : 'POST', data: body, timeout: 8_000, maxRedirects: 0,
      headers: { 'X-Ferry-Request': '1', Origin: origin },
    });
    if (!response.ok()) {
      const { error_key: key } = await response.json().catch(() => ({})) ?? {};
      const reason = /^[a-z0-9_.-]+$/i.test(key ?? '') ? ` (${key})` : '';
      assert.fail(`${endpoint} returned HTTP ${response.status()}${reason}`);
    }
    return response.status() === 204 ? null : response.json();
  }
  await api('/setup', { name: 'Goal smoke owner', email: 'native-goal@example.invalid', password: randomUUID(),
    token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
  const root = `/workspaces/${(await api('/workspaces', { name: 'Goal smoke', slug: 'goal-smoke' })).id}`;
  const host = await api(`${root}/nodes`, { name: 'Goal smoke Runner', connection: 'runner', runner_auto_update: 'off' });
  const { token } = await api(`${root}/runner-tokens`, { host_id: host.id });
  const runner = await start('ferry-runner', ['--server', origin, '--token', token, '--state-dir', state]);
  await wait('Runner to come online', async () => {
    assert.equal(runner.exitCode, null, 'Runner exited');
    return (await api(`${root}/nodes/${host.id}`)).state === 'online';
  }, 60_000);
  const modelName = process.env.CODEX_MODEL;
  const model = await api(`${root}/ai-models`, {
    name: 'Goal smoke Codex', kind: 'cli', runtime: 'codex', state: 'enabled', host_mode: 'fixed', hosts: [host.id],
    ...(modelName ? { models: [modelName], default_model: modelName } : {}),
  });
  const { user } = await api('/me');
  const agent = await api(`${root}/ai-agents`, { name: 'Goal smoke Agent', model_profile_id: model.id,
    owner_id: user.id, permission: 'read_only', visibility: 'workspace', state: 'enabled' });
  assert.match(agent.id, /^\d+$/);
  const home = join(state, 'agent-configs', agent.id);
  const codexHome = join(home, '.codex');
  await mkdir(codexHome, { recursive: true, mode: 0o700 });
  await copyFile(auth, join(codexHome, 'auth.json'), constants.COPYFILE_EXCL);
  const provider = providerUrl ? [
    'model_provider = "test_provider"',
    '[model_providers.test_provider]',
    'name = "Goal smoke provider"',
    `base_url = ${JSON.stringify(providerUrl)}`,
    'wire_api = "responses"',
    `experimental_bearer_token = ${JSON.stringify(providerToken)}`,
    'requires_openai_auth = false',
  ].join('\n') + '\n' : '';
  await writeFile(join(codexHome, 'config.toml'), `cli_auth_credentials_store = "file"\n${provider}[features]\ngoals = true\n`, { mode: 0o600 });

  async function openRoom(name) {
    const { id } = await api(`${root}/conversations`, { agent_id: agent.id, title: name });
    assert.match(id, /^\d+$/);
    const endpoint = `${root}/conversations/${id}`;
    const introduction = await wait(`${name} introduction to finish`, async () => {
      const { turns } = await api(endpoint);
      return turns.length > 0 && turns.every(turn => ended.includes(turn.state)) && turns;
    }, 180_000);
    assert(introduction.every(turn => turn.state === 'completed'),
      `${name} introduction did not complete (${introduction.map(turn => turn.error_key || turn.state).join(', ')})`);
    return { cwd: join(state, 'workspaces', 'conversations', `${id}-${agent.id}`), endpoint, home };
  }

  async function runTurn(room) {
    const { id } = await api(`${room.endpoint}/turns`, {
      prompt: 'Reply with exactly OK. Do not change any native goal or use tools.', attachments: [], client_id: randomUUID(),
    });
    const turn = await wait('real Codex turn to finish', async () => {
      const current = (await api(room.endpoint)).turns.find(turn => turn.id === id);
      return current && ended.includes(current.state) && current;
    }, 180_000);
    assert.equal(turn.state, 'completed', `Real Codex turn did not complete (${turn.error_key || turn.state})`);
    let thread;
    for (let after = 0, more = true; more;) {
      const page = await api(`${room.endpoint}/events?after=${after}`);
      for (const item of page.items) {
        if (item.turn_id === id && item.event.type === 'session') {
          assert(!thread || thread === item.event.native_session_id, 'Codex changed threads within one turn');
          thread = item.event.native_session_id;
        }
      }
      ({ next: after, has_more: more } = page);
    }
    assert.match(thread ?? '', /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i, 'Missing native Codex thread event');
    if (room.thread) assert.equal(thread, room.thread, 'Ferry did not resume the same Codex thread');
    room.thread = thread;
  }

  async function expectGoal(room, settings) {
    const goal = (await api(room.endpoint)).native_goal;
    if (settings) {
      assert.equal(goal?.status, settings.status, 'Ferry did not project the native goal status');
      assert.equal(goal?.objective, settings.objective, 'Ferry did not project the native goal objective');
    } else assert.equal(goal, undefined, 'Ferry projected a goal for a room with no native goal');
  }

  stage = 'establish two completed native sessions';
  const a = await openRoom('room-a');
  await runTurn(a);
  const b = await openRoom('room-b');
  await runTurn(b);
  assert.notEqual(a.thread, b.thread);
  await expectGoal(a);
  await expectGoal(b);

  stage = 'project first native goal';
  const first = { status: 'paused', objective: `Paused goal A ${randomUUID()}` };
  await changeGoal(a, first);
  await runTurn(a);
  await expectGoal(a, first);
  await expectGoal(b);
  pass('Codex-created goal appears in its Ferry room only');

  stage = 'update the goal and project an independent second goal';
  const second = { status: 'complete', objective: `Completed goal A ${randomUUID()}` };
  const independent = { status: 'paused', objective: `Paused goal B ${randomUUID()}` };
  await changeGoal(b, independent);
  await runTurn(b);
  await changeGoal(a, second);
  await runTurn(a);
  await expectGoal(a, second);
  await expectGoal(b, independent);
  pass('Codex updates the same thread goal while the other room keeps its own goal');

  stage = 'clear the first native goal';
  await changeGoal(a);
  await runTurn(a);
  await expectGoal(a);
  await expectGoal(b, independent);
  pass('Codex clears one thread goal without clearing the other room');
  report.result = 'PASS';
} catch (error) {
  report.failedAt = stage;
  report.error = error.message;
  process.exitCode = 1;
} finally {
  async function cleanup(step, operation) {
    try { await operation(); }
    catch (error) {
      report.result = 'FAIL';
      (report.cleanupFailures ??= []).push(`${step}: ${error.message}`);
      process.exitCode = 1;
    }
  }
  await cleanup('close Ferry API session', () => owner?.dispose());
  for (const child of services.reverse()) await cleanup('stop service', () => stop(child));
  await cleanup('remove isolated lab', async () => {
    const target = await realpath(work);
    assert.equal(dirname(target), output, 'Cleanup target escaped the goal fixture directory');
    await rm(target, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  });
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(report.result, join(output, 'report.json'));
}
