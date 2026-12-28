/** Isolated real server + Runner, deterministic app-server and pull-based conversation SSE. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { closeSync, openSync, renameSync, writeFileSync } from 'node:fs';
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';
import { builtBinary, launchBrowser, repo } from './env.mjs';

const windows = process.platform === 'win32';

export async function wait(label, check, ms = 15000) {
  const end = Date.now() + ms;
  do {
    const result = await check();
    if (result) return result;
    await delay(30);
  } while (Date.now() < end);
  throw new Error('Timed out waiting for ' + label);
}

export function percentile(values, p) {
  assert(values.length && values.every(Number.isFinite), 'missing measurements');
  return [...values].sort((a, b) => a - b)[Math.ceil(values.length * p / 100) - 1];
}

// For these fixtures no tool output needs clipping. Do not dump payloads on mismatch.
export function rows(db, path) {
  return db.prepare(`SELECT sequence, CAST(turn_id AS TEXT) AS turn_id, payload, created_at
    FROM ai_events WHERE conversation_id=? ORDER BY sequence`).all(path.split('/').at(-1))
    .map(({ payload, ...row }) => ({ ...row, event: JSON.parse(payload) }));
}

export function compare(actual, expected) {
  assert.equal(actual.length, expected.length, 'event count');
  for (const [i, item] of expected.entries()) {
    assert(isDeepStrictEqual(actual[i], item), 'event mismatch at ' + (item.sequence ?? i));
  }
}

// Never run a background pump. Not calling read() must eventually fill the TCP window.
export async function openStream(url, headers, signal) {
  const control = new AbortController();
  const close = () => control.abort();
  const timeout = setTimeout(close, 8000);
  let response;
  try {
    response = await fetch(url, { headers, signal: AbortSignal.any([control.signal, signal]) });
  } finally { clearTimeout(timeout); }
  const reader = response.body?.getReader();
  const decoder = new TextDecoder('utf-8', { fatal: true });
  let pending = '', retry, ready;
  async function read(ms = 10000) {
    const timer = setTimeout(close, ms);
    try {
      for (;;) {
        const boundary = /\r?\n\r?\n/.exec(pending);
        if (!boundary) {
          const { done, value } = await reader.read();
          if (done) {
            assert(!pending.trim(), 'truncated SSE frame');
            return null;
          }
          pending += decoder.decode(value, { stream: true });
          continue;
        }
        const lines = pending.slice(0, boundary.index).split(/\r?\n/);
        pending = pending.slice(boundary.index + boundary[0].length);
        const fields = {}, data = [];
        for (const line of lines) {
          const split = line.indexOf(':');
          if (split <= 0) continue;
          const key = line.slice(0, split), value = line.slice(split + 1).replace(/^ /, '');
          if (key === 'retry') retry = value;
          else if (key === 'data') data.push(value);
          else fields[key] = value;
        }
        if (!fields.event) continue;
        const frame = { event: fields.event, id: fields.id, data: data.join('\n'), at: Date.now() };
        if (frame.event === 'events') {
          const page = frame.page = JSON.parse(frame.data);
          assert(Array.isArray(page.items) && Number.isSafeInteger(page.next) && typeof page.has_more === 'boolean');
          assert.equal(frame.id, String(page.next), 'SSE id must match next');
        }
        if (frame.event === 'changed') assert(frame.data, 'missing revision');
        return frame;
      }
    } catch (error) {
      if (control.signal.aborted) throw new Error('SSE read timeout after ' + ms + ' ms');
      throw error;
    } finally { clearTimeout(timer); }
  }
  async function until(name, ms = 10000) {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const frame = await read(end - Date.now());
      assert(frame, 'stream closed before ' + name);
      if (frame.event === name) return frame;
    }
    throw new Error('Timed out waiting for ' + name);
  }
  try {
    assert.equal(response.status, 200, 'changes?after HTTP status');
    assert.match(response.headers.get('content-type') ?? '', /^text\/event-stream/);
    ready = await read(5000);
    assert(ready?.event === 'ready' && ready.data, 'expected ready with revision');
    assert(response.headers.get('x-accel-buffering') === 'no' && retry === '1000',
      'changes?after ignored: legacy ready without P1 retry/headers and initial events');
    assert.match(response.headers.get('cache-control') ?? '', /no-cache,\s*no-transform/);
    const first = await until('events', 5000).catch(() => {
      throw new Error('changes?after ignored or invalid: no valid initial events within 5 s');
    });
    return { first: first.page, ready, read, until, close };
  } catch (error) { close(); throw error; }
}

// Installed alongside the unchanged P0 fixture. It owns the Codex handshake and normal
// deltas/approvals. Add only the tool notifications and Runner bridge calls missing from P0.
function extraCli(input, readFileSync) {
  input.on('line', async line => {
    const { method, params } = JSON.parse(line);
    if (method !== 'turn/start') return;
    const number = [...params.input.map(x => x.text).join(' ').matchAll(/\bprobe-turn-(\d+)\b/g)].at(-1)[1];
    const plan = JSON.parse(readFileSync(new URL('./plan.json', import.meta.url), 'utf8'))[number];
    const start = Date.now();
    const at = ms => new Promise(done => setTimeout(done, Math.max(0, start + ms - Date.now())));
    const send = (method, data) => console.log(JSON.stringify({ method, params: { threadId: params.threadId, turnId: 'latency-turn', ...data } }));
    const tool = (id, command) => send('item/started', { item: { id, type: 'commandExecution', command, status: 'inProgress', commandActions: [] } });
    const call = async (name, args) => {
      const response = await fetch(process.env.FERRY_PLATFORM_BRIDGE_URL, { method: 'POST',
        headers: { Authorization: 'Bearer ' + process.env.FERRY_PLATFORM_BRIDGE_TOKEN, 'Content-Type': 'application/json' },
        body: JSON.stringify({ name, arguments: args }) });
      if (!response.ok) throw new Error('Runner bridge HTTP ' + response.status);
      await response.json();
    };
    for (const path of plan.requests ?? []) await call('ferry_request', { method: 'GET', path });
    if (plan.alternating) {
      const { pieces, interval } = plan.alternating;
      const children = [0, 1].map(i => ({ threadId: 'child-' + i, turnId: 'turn-' + i, itemId: 'reply-' + i }));
      for (const [i, child] of children.entries()) {
        const item = { type: 'subAgentActivity', kind: 'started', id: 'spawn-' + i,
          agentThreadId: child.threadId, agentPath: '/root/' + child.threadId };
        send('item/started', { item });
        send('item/completed', { item });
        send('turn/started', { threadId: child.threadId, turn: { id: child.turnId, status: 'inProgress' } });
      }
      for (let i = 0; i < pieces; i++) {
        await at(i * interval);
        send('item/agentMessage/delta', { ...children[i % 2], delta: i + ' ' });
      }
      for (const child of children) {
        send('turn/completed', { threadId: child.threadId, turn: { id: child.turnId, status: 'completed' } });
      }
    }
    if (plan.tool) {
      if (plan.tool === 'finish') send('item/agentMessage/delta', { itemId: 'reply', delta: 'complete-marker' });
      await at(400);
      tool('before', 'echo before');
      if (plan.tool === 'question') {
        await at(500);
        await call('ferry_ask_user', { title: 'Choose', question: 'How should I continue?', reason: 'Need a choice',
          options: [{ id: 'one', label: 'First', description: 'Use first option' }], recommended_option_id: 'one' });
      }
    }
    if (plan.pressure) {
      for (let i = 0; i < 660; i++) {
        await at(i * 100);
        tool('load-' + i, 'echo ' + 'x'.repeat(24576));
      }
    }
  });
}

async function install(fake, plans, codexFixture) {
  const target = windows ? join(fake, 'node_modules/@openai/codex') : fake;
  await mkdir(target, { recursive: true });
  if (codexFixture) {
    const source = join(repo, 'e2e/lib/fixtures', codexFixture.file);
    const destination = join(target, 'cli.mjs');
    if (codexFixture.extend) await writeFile(destination, codexFixture.extend(await readFile(source, 'utf8')));
    else await copyFile(source, destination);
  } else {
    await copyFile(join(repo, 'e2e/lib/fixtures/streaming-codex.mjs'), join(target, 'streaming-codex.mjs'));
    await writeFile(join(target, 'cli.mjs'), `import './streaming-codex.mjs';
import { createInterface } from 'node:readline';
import { readFileSync } from 'node:fs';
(${extraCli})(createInterface({ input: process.stdin }), readFileSync);
`);
  }
  if (windows) await writeFile(join(target, 'package.json'), JSON.stringify({ name: '@openai/codex', version: '0.0.0', bin: { codex: 'cli.mjs' } }));
  else {
    await writeFile(join(target, 'codex'), '#!/usr/bin/env node\nimport("./cli.mjs");\n');
    await chmod(join(target, 'codex'), 0o755);
  }
  const save = () => {
    writeFileSync(join(target, 'plan.new'), JSON.stringify(plans));
    renameSync(join(target, 'plan.new'), join(target, 'plan.json'));
  };
  save();
  return save;
}

async function freeBind() {
  const listener = createServer();
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const bind = '127.0.0.1:' + listener.address().port;
  await new Promise(done => listener.close(done));
  return bind;
}

export async function acceptance(run, plans = {}, {
  legacyServer, runnerBinary, shared, nats, baseline = false, timeout = 150000, captureLogs = false, forbiddenLogText,
  codexFixture, registrationEnabled, agentPermissions = ['conversations.read'], serverEnv, inspectDatabase = true,
} = {}) {
  const work = await mkdtemp(join(tmpdir(), 'conversation-stream-'));
  const fake = join(work, 'bin'), data = join(work, 'server'), home = join(work, 'home');
  const codexHome = join(home, '.codex');
  const children = [], clients = [];
  const control = new AbortController();
  const { signal } = control;
  let db, browser, closing;
  const close = () => closing ??= (async () => {
    control.abort();
    db?.close();
    await browser?.then(b => b.close()).catch(() => {});
    await Promise.allSettled(clients.map(c => c.dispose()));
    const failures = [];
    for (const child of children.reverse()) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      const exited = once(child, 'exit', { signal: AbortSignal.timeout(6000) });
      child.kill();
      const force = setTimeout(() => child.kill('SIGKILL'), 2000);
      try { await exited; }
      catch (error) { failures.push(new Error(`Could not stop ${child.spawnfile} (PID ${child.pid})`, { cause: error })); }
      finally { clearTimeout(force); }
    }
    try { await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }); }
    catch (error) { failures.push(new Error(`Could not remove test directory ${work}`, { cause: error })); }
    if (failures.length) throw new AggregateError(failures, failures.map(error => error.message).join('\n'));
  })();
  const stop = () => void close().finally(() => process.exit(130));
  const deadline = setTimeout(() => { console.error('Conversation acceptance timed out after ' + timeout + ' ms'); stop(); }, timeout);
  let logFailure;
  function checkLogs() { assert(!logFailure, logFailure); }
  for (const name of ['SIGINT', 'SIGTERM']) process.once(name, stop);
  async function start(name, args, set, binary = builtBinary(name), cwd) {
    const taken = new Set(Object.keys(set).map(k => k.toUpperCase()));
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^FERRY_/i.test(key) && !taken.has(key.toUpperCase())));
    // FERRY_E2E_LOGS names a folder that keeps what each program printed.
    const log = !captureLogs && process.env.FERRY_E2E_LOGS ? openSync(join(process.env.FERRY_E2E_LOGS, `${name}-${process.pid}.log`), 'a') : undefined;
    const child = spawn(binary, args, { cwd, env: { ...env, ...set }, windowsHide: true,
      stdio: captureLogs ? ['ignore', 'pipe', 'pipe'] : log ? ['ignore', log, log] : 'ignore' });
    if (log) closeSync(log);
    if (captureLogs) for (const pipe of [child.stdout, child.stderr]) {
      let tail = '';
      pipe.setEncoding('utf8').on('data', chunk => {
        const text = tail + chunk;
        if (forbiddenLogText && text.includes(forbiddenLogText)) logFailure = "Private text appeared in process logs";
        if (/SQLITE_(BUSY|LOCKED)|database(?: table| schema)? is locked|database is busy/i.test(text)) logFailure = 'SQLite lock error';
        if (/leaseLost|lease expired|conversation execution interrupted/i.test(text)) logFailure = 'turn lease or execution failure';
        tail = text.slice(-Math.max(100, forbiddenLogText?.length ?? 0));
      });
    }
    // Node's spawn error includes spawnargs, which can contain the Runner token.
    await once(child, 'spawn').catch(error => { throw new Error(name + ' failed to start: ' + error.code); });
    children.push(child);
    return child;
  }
  try {
    const bind = await freeBind(), origin = 'http://' + bind;
    for (const dir of [data, codexHome, join(home, 'AppData/Roaming'), join(home, 'AppData/Local')]) await mkdir(dir, { recursive: true });
    const save = await install(fake, plans, codexFixture);
    // An empty PostgreSQL or MySQL database for the server; `db` is then not available.
    const external = process.env.FERRY_TEST_DATABASE_URL;
    const common = { ...(shared || external ? { FERRY_MASTER_KEY: randomBytes(32).toString('hex') } : {}), ...(external ? { FERRY_DATABASE_URL: external } : {}),
      ...(nats ? { FERRY_DATABASE_URL: external ?? 'sqlite://' + join(data, 'ferry.sqlite').replaceAll('\\', '/') + '?mode=rwc', FERRY_NATS_URL: nats, FERRY_CLUSTER_NAMESPACE: 'acceptance_' + randomBytes(4).toString('hex') } : {}) };
    async function startServer(address, directory, binary, extra = {}) {
      const child = await start('ferry-server', [], { FERRY_BIND: address, FERRY_DATA_DIR: directory,
        ...common, ...serverEnv, ...extra }, binary);
      await wait('server startup', async () => {
        assert.equal(child.exitCode, null, 'server exited');
        return (await fetch('http://' + address + '/api/status', { signal: AbortSignal.timeout(2000) }).catch(() => null))?.ok;
      // Creating every table takes about half a minute on an idle MySQL.
      }, external ? 180000 : 30000);
      return child;
    }
    const server = await startServer(bind, data, legacyServer);
    let peers = 0;
    async function startPeer() {
      assert(shared, 'peer requires shared SQLite');
      const address = await freeBind();
      await startServer(address, join(work, 'peer' + ++peers), undefined, {
        FERRY_DATABASE_URL: 'sqlite://' + join(data, 'ferry.sqlite').replaceAll('\\', '/') + '?mode=rw',
      });
      return 'http://' + address;
    }
    if (!external && inspectDatabase) db = new DatabaseSync(join(data, 'ferry.sqlite'), { timeout: 5000 });
    const { request } = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
    async function client() {
      const ctx = await request.newContext({ baseURL: origin, extraHTTPHeaders: { 'X-Ferry-Request': '1' }, timeout: 10000 });
      clients.push(ctx);
      const api = async (path, body, method = body ? 'POST' : 'GET') => {
        const response = await ctx.fetch('/api' + path, { method, data: body });
        try {
          assert(response.ok(), method + ' ' + path + ' HTTP ' + response.status());
          return response.status() === 204 ? null : await response.json();
        } finally { await response.dispose(); }
      };
      const headers = async () => ({ Cookie: (await ctx.storageState()).cookies.filter(c => c.path === '/').map(c => c.name + '=' + c.value).join('; ') });
      return { api, headers, ctx };
    }
    const owner = await client(), { api } = owner;
    const credentials = { email: 'owner@example.invalid', password: crypto.randomUUID() };
    await api('/setup', { ...credentials, name: 'Owner', token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
    // A new conversation would first introduce its Agent: busy, and with events of its own.
    const { version, registration_enabled } = await api('/platform/settings/1');
    await api('/platform/settings/1', {
      version, registration_enabled: registrationEnabled ?? registration_enabled, conversation_introduction_enabled: false,
    }, 'PATCH');
    const workspace = await api('/workspaces', { name: 'Stream acceptance', slug: 'stream-acceptance' });
    const root = '/workspaces/' + workspace.id;
    const host = await api(root + '/nodes', { name: 'Stream Runner', connection: 'runner', runner_auto_update: 'off' });
    const { token } = await api(root + '/runner-tokens', { host_id: host.id });
    const system = windows ? [join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin'];
    // Without a token it connects with the key it was given the first time.
    const startRunner = (enroll = [], binary = runnerBinary) => start('ferry-runner', ['--server', origin, ...enroll, '--state-dir', join(work, 'runner')], {
      PATH: [fake, dirname(process.execPath), ...system].join(delimiter), HOME: home, USERPROFILE: home, CODEX_HOME: codexHome,
      APPDATA: join(home, 'AppData/Roaming'), LOCALAPPDATA: join(home, 'AppData/Local'),
    }, binary);
    const runner = await startRunner(['--token', token]);
    await wait('Runner online', async () => {
      assert.equal(runner.exitCode, null, 'Runner exited');
      return (await api(root + '/nodes/' + host.id)).state === 'online';
    }, 30000);
    const role = await api(root + '/roles', { name: codexFixture ? 'Stand-in Agent' : 'Stream reader', permissions: agentPermissions });
    const model = await api(root + '/ai-models', { name: 'Stand-in CLI', kind: 'cli', runtime: 'codex', models: ['stand-in'], default_model: 'stand-in', hosts: [host.id], state: 'enabled' });
    const addAgent = async name => api(root + '/ai-agents', { name, model_profile_id: model.id, runtime: 'codex', model: '', host_id: host.id,
      platform_role_id: role.id, owner_id: (await api('/me')).user.id, cwd: '', permission: 'on_request', visibility: 'workspace', state: 'enabled' });
    const agent = await addAgent('Stand-in');
    const probe = await api(root + '/ai-agents/' + agent.id + '/probes', {});
    const cliVersion = codexFixture?.version ?? 'codex-cli 0.0.0-latency-probe';
    assert(!probe.status.error && probe.status.version === cliVersion, 'stand-in CLI not found');
    async function room(members, agents) {
      const c = await api(root + '/conversations', { title: 'Stream ' + crypto.randomUUID(), agent_id: agent.id,
        ...(members ? { kind: 'group', member_ids: members, agent_ids: agents } : {}) });
      return root + '/conversations/' + c.id;
    }
    const auth = await owner.headers();
    const changes = (path, after) => origin + '/api' + path + '/changes?after=' + encodeURIComponent(after);
    const stream = (path, after, headers = {}) => openStream(changes(path, after),
      headers.Authorization ? headers : { ...auth, ...headers }, signal);
    const status = async (path, after, headers) => {
      const response = await fetch(changes(path, after), { headers: headers.Authorization ? headers : { ...auth, ...headers },
        signal: AbortSignal.any([signal, AbortSignal.timeout(5000)]) });
      await response.body?.cancel();
      return response.status;
    };
    if (!legacyServer && !baseline) {
      const check = await stream(await room(), 0);
      try { assert.deepEqual(check.first, { items: [], next: 0, has_more: false }); }
      finally { check.close(); }
    }
    async function login() {
      const user = await client();
      await user.api('/sessions', credentials);
      return { api: user.api, headers: await user.headers(), storageState: await user.ctx.storageState() };
    }
    async function member(name, roleId = role.id) {
      const user = await client(), email = name + '@example.invalid', password = crypto.randomUUID();
      await user.api('/users', { name, email, password });
      await user.api('/workspace-memberships', { code: (await api(root + '/members/invitation')).code });
      const row = (await api(root + '/members')).items.find(m => m.email === email);
      await api(root + '/members/' + row.id, { role_id: roleId, version: row.version }, 'PATCH');
      return { id: row.user_id, memberId: row.id, roleId, headers: await user.headers(),
        login: async () => { await user.api('/sessions', { email, password }); return user.headers(); } };
    }
    async function pageFor({ multiPage = false, width = 1440, height = 900, storageState } = {}) {
      const b = await (browser ??= launchBrowser());
      const options = { storageState: storageState ?? await owner.ctx.storageState(), locale: 'en-US', viewport: { width, height } };
      return multiPage ? (await b.newContext(options)).newPage() : b.newPage(options);
    }
    let number = Object.keys(plans).length;
    async function send(path, plan) {
      plans[++number] = { lead_ms: 0, tail_ms: 0, ...plan };
      save();
      return api(path + '/turns', { prompt: 'probe-turn-' + number, attachments: [], client_id: crypto.randomUUID() });
    }
    async function record(n) {
      const dir = windows ? join(fake, 'node_modules/@openai/codex') : fake;
      try { return JSON.parse(await readFile(join(dir, n + '.json'), 'utf8')); }
      catch (error) { if (error.code !== 'ENOENT') throw error; }
    }
    await run({ api, db, root, origin, agent, host, runner, server, room, stream, status, login, member, pageFor, send,
      auth, startPeer, startRunner, work, serverData: data, start, freeBind, record, addAgent, checkLogs,
      restartServer: (binary = legacyServer, extra = {}) => startServer(bind, data, binary, extra) });
  } finally {
    clearTimeout(deadline);
    for (const name of ['SIGINT', 'SIGTERM']) process.off(name, stop);
    await close();
  }
}
