/** Real Codex AppServer, Runner, and Server recover a missing native session through the continuation API. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, open, readFile, readdir, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { basename, delimiter, dirname, join, resolve } from 'node:path';
import { request } from 'playwright';
import { wait } from '../lib/conversation-stream.mjs';
import { builtBinary, evidence, freePort } from '../lib/env.mjs';
import { responsesEndpoint } from '../lib/fixtures/responses.mjs';

const executable = process.platform === 'win32' ? 'codex.exe' : 'codex';
assert(process.env.CODEX_BINARY, 'Set CODEX_BINARY to the native Codex executable');
const codex = await realpath(resolve(process.env.CODEX_BINARY));
assert.equal(basename(codex).toLowerCase(), executable, 'Set CODEX_BINARY to the native Codex executable');
const output = await realpath(await evidence('native-session-continuation'));
const work = join(output, 'run');
const data = join(work, 'server');
const state = join(work, 'runner');
const bind = '127.0.0.1:' + await freePort();
const origin = 'http://' + bind;
const path = Object.entries(process.env).find(([key]) => /^path$/i.test(key))?.[1] ?? '';
const env = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !/^(ferry_|path$|codex_|openai_|http_proxy$|https_proxy$|all_proxy$)/i.test(key))),
  PATH: [dirname(codex), path].join(delimiter), FERRY_BIND: bind, FERRY_DATA_DIR: data,
  CODEX_HOME: join(work, 'codex-probe'),
};

const report = { result: 'FAIL', checks: [] };
const services = [];
const terminalStates = ['completed', 'failed', 'interrupted', 'cancelled', 'timed_out'];
let stage = 'initialize isolated fixture';
let upstream;
let owner;

function pass(check) {
  report.checks.push(check);
  console.log('PASS', check);
}

async function start(name, args = []) {
  const log = await open(join(output, name + '.log'), 'w');
  try {
    const child = spawn(builtBinary(name), args, { cwd: work, env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
    services.push(child);
    await once(child, 'spawn');
    return child;
  } finally {
    await log.close();
  }
}

await mkdir(work, { mode: 0o700 });
try {
  await rm(join(output, 'report.json'), { force: true });
  await mkdir(state);
  await writeFile(join(state, 'agent-runtime.json'), JSON.stringify({ isolate_config: true }));
  const marker = 'ferry-continuation-' + randomUUID();
  upstream = await responsesEndpoint(body => ({ containsSourcePrompt: JSON.stringify(body.input ?? []).includes(marker) }));

  stage = 'enroll Runner and provision isolated Codex profile';
  const server = await start('ferry-server');
  await wait('Server to start', async () => {
    assert.equal(server.exitCode, null, 'Server exited');
    return (await fetch(origin + '/api/status', { signal: AbortSignal.timeout(2000) }).catch(() => null))?.ok;
  }, 60_000);
  owner = await request.newContext();
  async function api(endpoint, body, expected) {
    const response = await owner.fetch(origin + '/api' + endpoint, {
      method: body === undefined ? 'GET' : 'POST', data: body, timeout: 8_000, maxRedirects: 0,
      headers: { 'X-Ferry-Request': '1', Origin: origin },
    });
    const result = response.status() === 204 ? null : await response.json().catch(() => null);
    const status = response.status();
    if (expected === undefined ? !response.ok() : status !== expected) {
      assert.fail(endpoint + ' returned HTTP ' + status + ' (' + (result?.error_key ?? 'unknown') + ')');
    }
    return result;
  }

  await api('/setup', { name: 'Owner', email: 'continuation@example.invalid', password: randomUUID(),
    token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
  const workspace = await api('/workspaces', { name: 'Native continuation', slug: 'native-continuation' });
  const root = '/workspaces/' + workspace.id;
  const host = await api(root + '/nodes', { name: 'Runner', connection: 'runner', runner_auto_update: 'off' });
  const { token } = await api(root + '/runner-tokens', { host_id: host.id });
  const runner = await start('ferry-runner', ['--server', origin, '--token', token, '--state-dir', state]);
  await wait('Runner to come online', async () => {
    assert.equal(runner.exitCode, null, 'Runner exited');
    return (await api(root + '/nodes/' + host.id)).state === 'online';
  }, 60_000);
  const modelName = process.env.CODEX_MODEL || 'gpt-5.4';
  const model = await api(root + '/ai-models', {
    name: 'Loopback Codex', kind: 'cli', runtime: 'codex', state: 'enabled', host_mode: 'fixed', hosts: [host.id],
    models: [modelName], default_model: modelName,
    connection: { name: 'Loopback Responses', api_key: 'fixture-key', protocol: 'openai', base_url: upstream.baseUrl,
      qps: 1000, concurrency: 10, monthly_limit_micros: 0, prices: [] },
    cli_options: { format: 'openai_responses' },
  });
  const { user } = await api('/me');
  const agent = await api(root + '/ai-agents', { name: 'Continuation Agent', model_profile_id: model.id,
    owner_id: user.id, permission: 'read_only', visibility: 'workspace', state: 'enabled' });
  assert.match(agent.id, /^\d+$/);
  const agentHome = join(state, 'agent-configs', agent.id);
  const profile = join(agentHome, '.codex');
  const savedProfile = join(agentHome, 'original-codex-profile');

  stage = 'establish a native session with a successful model turn';
  const { id: conversation } = await api(root + '/conversations', { agent_id: agent.id, title: 'Missing native session' });
  const room = root + '/conversations/' + conversation;
  const introduction = await wait('introduction to finish', async () => {
    const { turns } = await api(room);
    return turns.length && turns.every(turn => terminalStates.includes(turn.state)) && turns;
  }, 90_000);
  assert(introduction.every(turn => turn.state === 'completed'),
    'Introduction failed: ' + introduction.map(turn => turn.error_key || turn.state).join(', '));

  const send = prompt => api(room + '/turns', { prompt, attachments: [], client_id: randomUUID() });
  const settled = id => wait('turn ' + id + ' to finish', async () => {
    const detail = await api(room);
    const turn = detail.turns.find(item => item.id === id);
    return turn && terminalStates.includes(turn.state) && { turn, detail };
  }, 90_000);
  async function sessionEvents(id) {
    const sessions = [];
    let after = 0;
    for (;;) {
      const page = await api(room + '/events?after=' + after);
      for (const item of page.items) {
        if (item.turn_id === id && item.event.type === 'session') sessions.push(item.event.native_session_id);
      }
      if (!page.has_more) return sessions;
      assert.notEqual(page.next, after, 'Event paging did not advance');
      after = page.next;
    }
  }
  async function session(id) {
    const sessions = [...new Set(await sessionEvents(id))];
    assert.equal(sessions.length, 1, 'Expected exactly one native session');
    assert.match(sessions[0], /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i);
    return sessions[0];
  }

  const beforeControl = upstream.calls.length;
  const control = await send('Reply only with ok. Do not call tools.');
  assert.equal((await settled(control.id)).turn.state, 'completed');
  const original = await session(control.id);
  assert(upstream.calls.length > beforeControl, 'Control turn never reached the fixture');
  const continuation = id => room + '/turns/' + id + '/continuations';
  await api(continuation(control.id), { client_id: randomUUID() }, 409);
  pass('A native session exists and a completed turn cannot be continued');

  stage = 'prove the missing session rejected the turn before model delivery';
  const canonicalProfile = await realpath(profile);
  assert.equal(dirname(canonicalProfile), agentHome, 'Profile escaped its isolated Agent home');
  const rollouts = await readdir(join(canonicalProfile, 'sessions'), { recursive: true });
  assert(rollouts.some(file => file.endsWith(original + '.jsonl')), 'The original rollout was not in the isolated profile');
  await wait('original Codex profile to be released', async () => {
    try {
      await rename(canonicalProfile, savedProfile);
      return true;
    } catch (error) {
      if (error.code === 'EBUSY' || error.code === 'EPERM') return false;
      throw error;
    }
  }, 10_000);
  const beforeStop = upstream.calls.length;
  const prompt = 'Reply only with ok. Do not call tools. Marker: ' + marker;
  const stop = await send(prompt);
  const failed = await settled(stop.id);
  assert.equal(failed.turn.state, 'failed');
  assert.equal(failed.turn.error_key, 'execution.cliFailed');
  assert.equal(failed.turn.can_continue_missing_session, true);
  assert.equal(failed.detail.state, 'interrupted');
  assert.deepEqual(await sessionEvents(stop.id), []);
  assert.equal(upstream.calls.length, beforeStop, 'The rejected turn contacted the model');
  pass('Real Codex rejected resume and the model received no new request');

  stage = 'continue from the failed turn and retry the same receipt';
  const payload = { client_id: 'native-continuation-' + stop.id };
  const receipt = await api(continuation(stop.id), payload, 202);
  assert.notEqual(receipt.id, stop.id);
  assert.deepEqual(await api(continuation(stop.id), payload, 200), receipt);
  await api(continuation(stop.id), { client_id: randomUUID() }, 409);
  const recovered = await settled(receipt.id);
  assert.equal(recovered.turn.state, 'completed');
  assert.equal(recovered.turn.prompt, prompt);
  assert.equal(recovered.detail.state, 'active');
  assert.equal(recovered.detail.messages.find(message => message.id === receipt.id)?.reply_to, stop.id);
  const fresh = await session(receipt.id);
  assert.notEqual(fresh, original);
  assert.deepEqual(upstream.calls.slice(beforeStop), [{ containsSourcePrompt: true }]);
  pass('The same receipt produced exactly one successful fresh session with the original prompt');
  report.result = 'PASS';
} catch (error) {
  report.failedAt = stage;
  report.error = error.message;
  console.error(stage, error.message);
  process.exitCode = 1;
} finally {
  async function cleanup(label, operation) {
    try { await operation(); }
    catch (error) {
      report.result = 'FAIL';
      (report.cleanupFailures ??= []).push(label + ': ' + error.message);
      process.exitCode = 1;
    }
  }
  await cleanup('close API context', () => owner?.dispose());
  for (const child of services.reverse()) {
    await cleanup('stop Ferry process', async () => {
      if (!child.pid || child.exitCode !== null || child.signalCode !== null) return;
      const exited = once(child, 'exit', { signal: AbortSignal.timeout(10_000) });
      child.kill();
      await exited;
    });
  }
  await cleanup('close loopback provider', () => upstream?.close());
  await cleanup('remove isolated lab', async () => {
    const target = await realpath(work);
    assert.equal(dirname(target), output, 'Cleanup escaped the fixture directory');
    await rm(target, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  });
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(report.result, join(output, 'report.json'));
}
