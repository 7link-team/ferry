/** Verify device reports survive upgrade, rollback and re-upgrade with two real server binaries. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, open, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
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
const env = {
  ...process.env,
  FERRY_DATA_DIR: work,
  FERRY_BIND: bind,
  FERRY_SERVER_MODE: 'false',
  FERRY_SECURE_COOKIE: 'false',
  CLIENT_UPDATES_ENABLED: 'false',
};
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
const log = await open(join(output, 'server.log'), 'w');
const cookies = new Map();
let child;

async function start(binary) {
  child = spawn(binary, [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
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
    token: (await readFile(join(work, 'setup-token'), 'utf8')).trim(),
    email: 'rollback@example.invalid', name: 'Rollback Admin', password: 'temporary-rollback-password',
  } });
  const oldSession = (await request('/profile/sessions')).items.find(item => item.current);
  assert(oldSession);
  await stop();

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

  const db = new DatabaseSync(join(work, 'ferry.sqlite'));
  try {
    const result = db.prepare("DELETE FROM seaql_migrations WHERE version = 'client_info'").run();
    assert.equal(result.changes, 1);
  } finally {
    db.close();
  }
  await start(resolve(previous));
  assert((await request('/profile/sessions')).items.some(item => item.id === oldSession.id && item.current));
  await stop();

  await start(current);
  const restored = (await request('/profile/sessions')).items.find(item => item.id === oldSession.id);
  assert.deepEqual(restored.client, snapshot);
  console.log('PASS: old session, new device report, previous binary rollback and snapshot after re-upgrade');
} finally {
  await stop();
  await log.close();
  await rm(work, { recursive: true, force: true, maxRetries: 3 });
}
