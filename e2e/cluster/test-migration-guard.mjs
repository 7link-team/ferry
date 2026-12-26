/**
 * Three real servers start together on one empty database: every one must come up on a schema upgraded once.
 * On SQLite (default) it also checks which builds the version floor lets in.
 * FERRY_TEST_DATABASE_URL: an empty disposable PostgreSQL or MySQL database instead of SQLite.
 */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { builtBinary } from '../lib/env.mjs';

const work = await mkdtemp(join(tmpdir(), 'ferry-migration-guard-'));
const file = join(work, 'shared.sqlite');
const external = process.env.FERRY_TEST_DATABASE_URL;
const base = { ...process.env, RUST_LOG: 'ferry_server=info,sea_orm_migration=info', FERRY_MASTER_KEY: randomBytes(32).toString('hex'), FERRY_DATABASE_URL: external || `sqlite://${file.replaceAll('\\', '/')}?mode=rwc` };
for (const key of ['FERRY_NATS_URL', 'FERRY_REDIS_URL']) delete base[key];
const running = new Set();

async function port() {
  const listener = createServer();
  await new Promise(resolve => listener.listen(0, '127.0.0.1', resolve));
  const { port } = listener.address();
  await new Promise(resolve => listener.close(resolve));
  return port;
}
async function start(name) {
  const bind = `127.0.0.1:${await port()}`;
  const child = spawn(builtBinary('ferry-server'), [], { env: { ...base, FERRY_DATA_DIR: join(work, name), FERRY_BIND: bind }, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  const server = { name, child, log: '', url: `http://${bind}/api/status`, exited: once(child, 'exit') };
  for (const stream of [child.stdout, child.stderr]) stream.on('data', data => { server.log += data; });
  running.add(server);
  return server;
}
async function ready(server) {
  for (const end = Date.now() + (external ? 300_000 : 120_000); ;) {
    assert.equal(server.child.exitCode, null, `${server.name} exited:\n${server.log.slice(-3000)}`);
    if (await fetch(server.url).then(response => response.ok, () => false)) return;
    assert(Date.now() < end, `${server.name} did not start:\n${server.log.slice(-3000)}`);
    await new Promise(resolve => setTimeout(resolve, 150));
  }
}
async function stop(server) {
  if (server.child.exitCode === null) server.child.kill('SIGKILL');
  await server.exited;
  running.delete(server);
}
async function refused(name) {
  const server = await start(name);
  const timer = setTimeout(() => server.child.kill('SIGKILL'), 60_000);
  const [code] = await server.exited;
  clearTimeout(timer);
  running.delete(server);
  assert(code !== 0 && code !== null, `${name} should refuse to start, exit ${code}`);
  return server.log;
}
const admin = (...args) => spawnSync(builtBinary('ferry-server'), ['admin', ...args], { env: { ...base, FERRY_DATA_DIR: join(work, 'admin') }, windowsHide: true, encoding: 'utf8', timeout: 60_000, input: 'unused\n' });

try {
  if (!external) {
    const early = admin('reset-password', 'nobody@example.invalid');
    assert.notEqual(early.status, 0);
    assert.match(early.stderr, /admin migrate/, 'other admin commands must not upgrade the database');
    console.log('PASS admin commands leave an outdated database alone');
  }
  const servers = await Promise.all(['a', 'b', 'c'].map(start));
  await Promise.all(servers.map(ready));
  // The history has one row per migration even if two processes ran it.
  const applied = servers.map(server => server.log.split("Applying migration '").length - 1);
  assert.equal(applied.filter(Boolean).length, 1, `only one process may upgrade: ${applied}`);
  console.log(`PASS three servers started together on an empty database; one applied ${Math.max(...applied)} migrations`);
  const again = admin('migrate');
  assert.equal(again.status, 0, again.stderr);
  console.log('PASS admin migrate is a no-op while servers run');
  await Promise.all(servers.map(stop));

  if (!external) {
    const { DatabaseSync } = await import('node:sqlite');
    const edit = sql => { const db = new DatabaseSync(file); try { return db.prepare(sql).all(); } finally { db.close(); } };
    const names = edit('SELECT version FROM seaql_migrations').map(row => row.version);
    assert.equal(new Set(names).size, names.length);

    edit("INSERT INTO seaql_migrations VALUES ('from_the_future_v1', 1)");
    const compatible = await start('a');
    await ready(compatible);
    await stop(compatible);
    console.log('PASS starts on a newer schema declared compatible');

    edit("UPDATE schema_state SET oldest_version = '99.0.0'");
    assert.match(await refused('b'), /99\.0\.0/);
    console.log('PASS refuses a schema that requires a newer version');

    edit('DELETE FROM schema_state');
    assert.match(await refused('c'), /from_the_future_v1/);
    console.log('PASS refuses an unknown schema without a declaration');
  }
} finally {
  for (const server of [...running]) await stop(server);
  await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
