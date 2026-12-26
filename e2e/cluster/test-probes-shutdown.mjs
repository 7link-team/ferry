/**
 * One real server: probes stay truthful while the database takes no writes; a
 * stop with FERRY_DRAIN_SECONDS keeps serving but takes no new work, and what
 * was left queued runs once after the restart; a lost worker ID ends the process.
 *
 * Linux and macOS stop the server with SIGTERM. Windows has no such signal, so
 * there the desktop control pipe is closed instead: the same drain wait, but
 * running tasks are waited for rather than interrupted afterwards.
 */
import { builtBinary } from '../lib/env.mjs';
import { previewFetch } from '../lib/preview-test-network.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, open, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { connect, createServer as netServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const windows = process.platform === 'win32';
const DRAIN = 20;
const work = await mkdtemp(join(tmpdir(), 'probes-shutdown-'));
const data = join(work, 'data');
const log = await open(join(work, 'server.log'), 'w');
const processes = [];
let cookie = '', app, failed = false;

const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds = 45) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(100)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const freePort = async () => {
  const server = netServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const { port } = server.address();
  await new Promise(done => server.close(done));
  return port;
};
const port = await freePort();
const origin = `http://127.0.0.1:${port}`;

const launch = (name, args, env, stdin = 'ignore') => {
  const child = spawn(builtBinary(name), args, { env, stdio: [stdin, log.fd, log.fd], windowsHide: true });
  child.ended = new Promise(done => child.once('exit', (code, signal) => done({ code, signal })));
  processes.push(child);
  return child;
};
const startServer = async () => {
  const env = { ...process.env, FERRY_DATA_DIR: data, FERRY_BIND: `127.0.0.1:${port}`, FERRY_DRAIN_SECONDS: String(DRAIN) };
  for (const name of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL']) delete env[name];
  const server = launch('ferry-server', windows ? ['--desktop-control'] : [], env, windows ? 'pipe' : 'ignore');
  await until(async () => { assert.equal(server.exitCode, null, 'server exited'); return (await fetch(`${origin}/api/status`)).ok; }, 'server startup');
  return server;
};
const requestStop = server => windows ? server.stdin.end() : server.kill('SIGTERM');

const api = async (path, body, method = body === undefined ? 'GET' : 'POST') => {
  const response = await fetch(`${origin}/api${path}`, {
    method, headers: { 'content-type': 'application/json', 'X-Ferry-Request': '1', Cookie: cookie },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(20000),
  });
  const cookies = response.headers.getSetCookie();
  if (cookies.length) cookie = cookies.map(value => value.split(';')[0]).join('; ');
  const text = await response.text();
  assert(response.ok, `${path}: ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
};
const probe = async path => {
  const response = await fetch(origin + path, { signal: AbortSignal.timeout(5000) });
  return { status: response.status, body: await response.json() };
};
/** A status answer under another Host header, which fetch does not allow. */
const statusAs = host => new Promise((done, fail) => {
  request({ host: '127.0.0.1', port, path: '/api/status', headers: { host } }, response => { response.resume(); done(response.statusCode); }).on('error', fail).end();
});

try {
  // --- probes ---
  let server = await startServer();
  assert.deepEqual(await probe('/api/ready'), { status: 200, body: { ready: true, checks: { database: true, worker: true, cluster: null }, cluster_id: null } });
  for (const host of ['127.0.0.1', 'localhost', '[::1]', 'console.example']) assert.equal(await statusAs(host), 200, host);
  console.log('PASS both probes answer; other host names still reach the ordinary status route');

  await api('/setup', { name: 'Admin', email: 'admin@example.invalid', password: 'temporary-admin-password', token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
  const workspace = (await api('/workspaces', { name: 'Probes', slug: 'probes' })).id;
  const root = `/workspaces/${workspace}`;
  const host = (await api(`${root}/nodes`, { name: 'Runner', connection: 'runner' })).id;
  const { token } = await api(`${root}/runner-tokens`, { host_id: host });
  const startRunner = () => launch('ferry-runner', ['--server', origin, '--token', token, '--state-dir', join(work, 'runner')], process.env);
  const runner = startRunner();
  await until(async () => (await api(`${root}/nodes/${host}`)).state === 'online', 'Runner online');

  // A held write lock is what a read-only or failed-over database looks like.
  const database = new DatabaseSync(join(data, 'ferry.sqlite'));
  database.exec('PRAGMA busy_timeout=30000; BEGIN IMMEDIATE');
  try {
    const down = await until(async () => { const answer = await probe('/api/ready'); return answer.status === 503 && answer; }, 'readiness notices that writes fail', 60);
    assert.equal(down.body.ready, false);
    assert.equal(down.body.checks.database, false);
    assert.equal((await probe('/api/status')).status, 200, 'the process is alive');
  } finally { database.exec('ROLLBACK'); }
  await until(async () => (await probe('/api/ready')).status === 200, 'readiness returns with the database', 60);
  console.log('PASS failing database writes: status 200, ready 503, and ready again after recovery');

  // --- stopping ---
  app = createServer((_, response) => response.end('PREVIEWED APPLICATION'));
  await new Promise(done => app.listen(0, '127.0.0.1', done));
  const settings = await api('/platform/settings/1');
  await api('/platform/settings/1', { version: settings.version, registration_enabled: settings.registration_enabled, public_url: origin, preview_domain: 'preview.test' }, 'PATCH');
  const preview = await api(`${root}/holes`, { name: 'App', host_id: host, target_port: app.address().port, ttl_hours: 1 });
  const previewed = async () => assert.equal(await (await previewFetch(preview.url)).text(), 'PREVIEWED APPLICATION');
  await previewed();

  /** Appends a line each time it runs and fails the first `failures` times. */
  const command = async (name, failures) => {
    const script = join(work, `${name}.mjs`), marks = join(work, `${name}.txt`);
    await writeFile(marks, '');
    await writeFile(script, `import{appendFileSync,readFileSync}from'node:fs';appendFileSync(${JSON.stringify(marks)},'run\\n');process.exit(readFileSync(${JSON.stringify(marks)},'utf8').split('\\n').length-1>${failures}?0:1);`);
    const job = await api(`${root}/cron-jobs`, {
      name, scope: 'host', schedule: '0 0 1 1 *', timezone: 'UTC', enabled: false, action: 'command', target_kind: 'host', target_ref: host,
      command: `node "${script.replaceAll('\\', '/')}"`, timeout_seconds: 60, max_retries: failures, retry_delay_seconds: 8,
    });
    return {
      run: async () => (await api(`${root}/cron-jobs/${job.id}/runs`, {})).id,
      count: async () => (await readFile(marks, 'utf8')).split('\n').length - 1,
    };
  };
  const cronState = async id => (await api(`${root}/cron-runs/${id}`)).state;
  const graph = { engine: 'ferry-graph', schema: 1, nodes: [{ id: 'start', name: 'start', type: 'core.trigger.manual', type_version: 1, params: { input_schema: { type: 'object', properties: {} } }, position: [0, 0] }], connections: [] };
  const workflow = await api(`${root}/workflows`, { name: 'Probe', definition: JSON.stringify(graph) });
  const execute = async () => (await api(`${root}/workflows/${workflow.id}/executions`, { mode: 'manual', revision: 'draft', version: workflow.version, entry_node_id: 'start', inputs: {} })).id;
  const executionState = async id => (await api(`${root}/workflow-executions/${id}`)).state;
  const pipeline = await api(`${root}/pipelines`, { name: 'Probe', target_kind: 'host', target_ref: host, definition: JSON.stringify({ workdir: join(work, 'build-{{run}}'), steps: [{ name: 'Say', run: 'echo PROBE' }] }) });
  const build = async () => (await api(`${root}/pipelines/${pipeline.id}/runs`, {})).id;
  const buildState = async id => (await api(`${root}/pipeline-runs/${id}`)).state;

  // The same three kinds of work are taken and finished while running normally.
  const control = await command('control', 0);
  const before = [await control.run(), await execute(), await build()];
  await until(async () => await cronState(before[0]) === 'succeeded' && await executionState(before[1]) === 'succeeded' && await buildState(before[2]) === 'succeeded', 'work is taken before the stop');

  const flaky = await command('flaky', 1);
  const retried = await flaky.run();
  await until(async () => await flaky.count() === 1, 'the first attempt fails');
  const stopAt = Date.now();
  requestStop(server);
  const draining = await until(async () => { const answer = await probe('/api/ready'); return answer.status === 503 && answer; }, 'readiness turns off', 5);
  assert.deepEqual(draining.body, { ready: false, checks: { database: true, worker: true, cluster: null }, cluster_id: null });
  assert.equal((await probe('/api/status')).status, 200);

  const late = await command('late', 0);
  const queued = [await late.run(), await execute(), await build()];
  // A client that announces a body and never sends it must not block the exit.
  const stuck = connect(port, '127.0.0.1');
  const stuckClosed = new Promise(done => { stuck.on('error', () => {}); stuck.on('close', done); });
  stuck.write(`POST /api/sessions HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nX-Ferry-Request: 1\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n`);

  let served = 0;
  while (Date.now() - stopAt < (DRAIN - 5) * 1000) {
    await api('/me');
    await previewed();
    assert.deepEqual([await cronState(queued[0]), await executionState(queued[1]), await buildState(queued[2])], ['queued', 'queued', 'queued'], 'no new work while stopping');
    served++;
    await sleep(500);
  }
  assert.equal(await cronState(retried), 'succeeded', 'the retry waited out its delay and succeeded');
  assert.equal(await flaky.count(), 2);
  console.log(`PASS while stopping: ${served} rounds of requests and previews served, the retry succeeded, new work stayed queued`);

  const { code, signal } = await Promise.race([server.ended, sleep((DRAIN + 45) * 1000).then(() => ({ code: 'still running' }))]);
  const seconds = (Date.now() - stopAt) / 1000;
  assert.deepEqual({ code, signal }, { code: 0, signal: null });
  assert(seconds >= DRAIN, `the server left after ${seconds.toFixed(1)}s`);
  await stuckClosed;
  console.log(`PASS clean exit ${seconds.toFixed(1)}s after the stop, despite an unfinished request`);

  // The queue is taken at once; the Runner is back only later.
  runner.kill('SIGKILL');
  await runner.ended;
  server = await startServer();
  await sleep(3000);
  startRunner();
  assert.equal((await probe('/api/ready')).status, 200);
  await until(async () => (await api(`${root}/nodes/${host}`)).state === 'online', 'Runner reconnects', 90);
  await until(async () => await cronState(queued[0]) === 'succeeded' && await executionState(queued[1]) === 'succeeded' && await buildState(queued[2]) === 'succeeded', 'queued work runs after the restart', 90);
  assert.equal(await late.count(), 1, 'exactly once');
  console.log('PASS work left queued waits for the Runner after the restart and runs exactly once');

  // --- losing the worker ID ---
  assert.equal(database.prepare("UPDATE worker_ids SET instance_id='another-server' WHERE heartbeat_at>0").run().changes, 1);
  database.close();
  const lost = await Promise.race([server.ended, sleep(30000).then(() => ({ code: 'still running' }))]);
  assert.equal(lost.code, 1, 'a server whose worker ID belongs to another process exits for its supervisor');
  console.log('PASS a taken worker ID ends the process with exit code 1');
  console.log(`PASS probes and shutdown (${windows ? 'desktop control pipe; SIGTERM not covered here' : 'SIGTERM'})`);
} catch (error) {
  failed = true;
  console.error((await readFile(join(work, 'server.log'), 'utf8')).slice(-8000));
  console.error('Isolated data kept in', work);
  throw error;
} finally {
  for (const child of processes.reverse()) {
    if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await child.ended; }
  }
  if (app) { app.closeAllConnections(); await new Promise(done => app.close(done)); }
  await log.close();
  if (!failed) await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
