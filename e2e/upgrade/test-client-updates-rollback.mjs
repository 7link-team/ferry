/** Verify device reports during upgrade, backup rollback and re-upgrade with two real server binaries. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { cp, mkdtemp, open, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { builtBinary, evidence } from '../lib/env.mjs';

const [previous] = process.argv.slice(2);
assert(previous, 'Pass the preceding server binary after -- and set FERRY_BINARY to the new one');
assert.notEqual(resolve(previous), builtBinary('ferry-server'));
const counter = createServer().listen(0, '127.0.0.1');
await once(counter, 'listening');
const bind = `127.0.0.1:${counter.address().port}`;
await new Promise((done, reject) => counter.close(error => error ? reject(error) : done()));
const origin = `http://${bind}/api`;
const output = await evidence('client-updates-rollback');
const work = await mkdtemp(join(tmpdir(), 'client-updates-rollback-'));
const data = join(work, 'server');
const backup = join(work, 'pre-upgrade');
const env = {
  ...process.env,
  FERRY_BIND: bind,
  FERRY_SERVER_MODE: 'false',
  FERRY_SECURE_COOKIE: 'false',
  CLIENT_UPDATES_ENABLED: 'false',
};
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
const log = await open(join(output, 'server.log'), 'w');
const cookies = new Map();
let child;

async function start(binary, dataDir = data) {
  child = spawn(binary, [], {
    env: { ...env, FERRY_DATA_DIR: dataDir }, windowsHide: true, stdio: ['ignore', log.fd, log.fd],
  });
  await once(child, 'spawn');
  for (let attempt = 0; attempt < 300; attempt++) {
    assert.equal(child.exitCode, null, 'Server exited before becoming ready');
    const status = await fetch(origin + '/status', { signal: AbortSignal.timeout(1000) }).catch(() => null);
    if (status?.ok && (await status.json()).ok) return;
    await delay(100);
  }
  assert.fail('Server startup timed out');
}

async function stop() {
  if (child?.exitCode === null && child.signalCode === null && child.pid) {
    const exited = once(child, 'exit');
    child.kill();
    await exited;
  }
  child = undefined;
}

async function request(path, { body, report } = {}) {
  const headers = {
    'X-Ferry-Request': '1',
    'Content-Type': 'application/json',
    Cookie: [...cookies].map(([key, value]) => `${key}=${value}`).join('; '),
  };
  if (report) headers['X-Client-Info'] = Buffer.from(JSON.stringify(report)).toString('base64url');
  const response = await fetch(origin + path, {
    method: body ? 'POST' : 'GET', headers, body: JSON.stringify(body), signal: AbortSignal.timeout(30000),
  });
  assert(response.ok, `${path}: HTTP ${response.status}`);
  for (const raw of response.headers.getSetCookie()) {
    const pair = raw.split(';', 1)[0];
    const split = pair.indexOf('=');
    cookies.set(pair.slice(0, split), pair.slice(split + 1));
  }
  return response.json();
}

try {
  await start(resolve(previous));
  await request('/setup', { body: {
    token: (await readFile(join(data, 'setup-token'), 'utf8')).trim(),
    email: 'rollback@example.invalid', name: 'Rollback Admin', password: 'temporary-rollback-password',
  } });
  const oldSession = (await request('/profile/sessions')).items.find(item => item.current);
  assert(oldSession);
  await stop();
  await cp(data, backup, { recursive: true, errorOnExist: true, force: false });

  const current = builtBinary('ferry-server');
  await start(current);
  const path = '/client-updates?kind=web&os=any&arch=any&channel=stable&package=web';
  assert.equal((await request(path)).state, 'disabled');
  const report = { kind: 'desktop', version: '1.2.3', os: 'Windows', arch: 'x86_64', language: 'en-US' };
  await request('/me', { report });
  const snapshot = (await request('/profile/sessions')).items.find(item => item.id === oldSession.id).client;
  assert.equal(snapshot.version, report.version);
  assert.equal(snapshot.kind, report.kind);
  assert.equal(snapshot.source, 'reported');
  await stop();

  // Run rollback from the stopped old installation's backup. Keep the upgraded
  // installation available to verify its stored report separately.
  await start(resolve(previous), backup);
  assert((await request('/profile/sessions')).items.some(item => item.id === oldSession.id && item.current));
  await stop();

  await start(current, backup);
  const restored = (await request('/profile/sessions')).items.find(item => item.id === oldSession.id);
  assert(restored?.current, 'session disappeared after re-upgrading the restored backup');
  assert.notEqual(restored.client?.source, 'reported', 'restored backup contains a later report');
  await request('/me', { report });
  const reportedAgain = (await request('/profile/sessions')).items.find(item => item.id === oldSession.id).client;
  assert.equal(reportedAgain.version, report.version);
  assert.equal(reportedAgain.kind, report.kind);
  assert.equal(reportedAgain.source, 'reported');
  await stop();

  await start(current);
  const original = (await request('/profile/sessions')).items.find(item => item.id === oldSession.id);
  assert.deepEqual(original.client, snapshot);
  console.log('PASS: backup rollback and re-upgrade retain the old session; upgraded data retain the original device report');
} finally {
  await stop();
  await log.close();
  await rm(work, { recursive: true, force: true, maxRetries: 3 });
}
