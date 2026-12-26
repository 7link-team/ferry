/**
 * A real server from first download to clean records: sign-ins are located, databases are
 * replaced while in use, and every check is recorded. Databases come from this script and
 * addresses from a trusted proxy header, so nothing leaves the computer.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdtemp, open, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { builtBinary } from '../lib/env.mjs';

/** An ip2region file that places every address of its version in one city. */
function xdb(text, v6, builtAt) {
  const width = v6 ? 16 : 4, header = Buffer.alloc(256), segment = 256 + 65_536 * 8;
  header.writeUInt16LE(3, 0); header.writeUInt32LE(builtAt, 4); header.writeUInt16LE(v6 ? 6 : 4, 16);
  const index = Buffer.alloc(65_536 * 8);
  for (let at = 0; at < index.length; at += 4) index.writeUInt32LE(segment, at);
  const name = Buffer.from(text), row = Buffer.alloc(width * 2 + 6, 0);
  row.fill(255, width, width * 2); row.writeUInt16LE(name.length, width * 2); row.writeUInt32LE(segment + row.length, width * 2 + 2);
  return Buffer.concat([header, index, row, name]);
}
const DAY = 86_400, today = Math.floor(Date.now() / 1000 / DAY) * DAY;
const files = {
  '/v4': [200, xdb('Malaysia|Penang|George Town|TM|MY', false, today - 9 * DAY)],
  '/v6': [200, xdb('中国|浙江省|杭州市|阿里云|CN', true, today - 9 * DAY)],
  '/dbip': [503, Buffer.alloc(0)],
};
const web = createServer((request, response) => {
  const [status, body] = files[request.url.split('?')[0]] ?? [404, Buffer.alloc(0)];
  response.writeHead(status).end(body);
}).listen(0, '127.0.0.1');
await once(web, 'listening');
const mirror = `http://127.0.0.1:${web.address().port}`;
const probe = createServer().listen(0, '127.0.0.1');
await once(probe, 'listening');
const bind = `127.0.0.1:${probe.address().port}`;
await new Promise(done => probe.close(done));

const work = await mkdtemp(join(tmpdir(), 'login-location-'));
const env = {
  ...process.env, FERRY_DATA_DIR: join(work, 'server'), FERRY_BIND: bind, FERRY_TRUSTED_PROXIES: '127.0.0.0/8',
  FERRY_GEOIP_URL_IP2REGION_V4: `${mirror}/v4`, FERRY_GEOIP_URL_IP2REGION_V6: `${mirror}/v6`, FERRY_GEOIP_URL_DBIP: `${mirror}/dbip?token=not-to-be-shown`,
};
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE', 'FERRY_REDIS_URL']) delete env[key];
const log = await open(join(work, 'server.log'), 'a');
const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });

let cookie = '', ip = '60.48.10.10', passed = false;
async function api(path, { method = 'GET', body, status = 200 } = {}) {
  const response = await fetch(`http://${bind}/api${path}`, {
    method, body: body && JSON.stringify(body),
    headers: { 'content-type': 'application/json', 'x-ferry-request': '1', 'x-forwarded-for': ip, cookie },
  });
  const text = await response.text();
  assert.equal(response.status, status, `${method} ${path}: ${response.status} ${text}`);
  const fresh = response.headers.getSetCookie().map(item => item.split(';')[0]);
  if (fresh.length) cookie = fresh.join('; ');
  return text ? JSON.parse(text) : undefined;
}
async function until(what, check) {
  for (let i = 0; i < 240; i++) {
    assert.equal(server.exitCode, null, 'the server stopped');
    const value = await check().catch(error => { if (error.cause) return undefined; throw error; });
    if (value) return value;
    await new Promise(done => setTimeout(done, 250));
  }
  throw new Error(`Timed out: ${what}`);
}
const node = async () => (await api('/platform/monitor/geoip')).nodes.find(item => item.current);
const held = async name => (await node()).databases.find(item => item.name === name);
const updates = async query => (await api(`/platform/monitor/geoip/updates?page_size=100${query ?? ''}`)).items;

try {
  await until('start', async () => (await fetch(`http://${bind}/api/status`)).ok);
  const owner = { email: 'owner@example.invalid', password: 'temporary-location-acceptance', name: 'Owner' };
  await api('/setup', { method: 'POST', body: { ...owner, token: (await readFile(join(work, 'server/setup-token'), 'utf8')).trim() } });

  // The first public address starts the download by itself.
  await until('first download', async () => (await held('ip2region-v4')).loaded && (await held('ip2region-v6')).loaded && (await updates()).length >= 3);
  const first = await updates();
  assert.deepEqual(Object.fromEntries(first.map(row => [row.name, [row.origin, row.result]])), {
    'ip2region-v4': ['schedule', 'updated'], 'ip2region-v6': ['schedule', 'updated'], dbip: ['schedule', 'failed'],
  });
  const failure = first.find(row => row.name === 'dbip');
  assert.match(failure.detail, /HTTP 503/);
  assert(!JSON.stringify([first, await node()]).includes('not-to-be-shown'), 'a token in an address stays private');
  console.log('PASS first public sign-in downloads the databases; success and failure are recorded');

  ip = '2400:3200::1';
  await api('/sessions', { method: 'POST', body: { ...owner, password: 'wrong-password' }, status: 401 });
  await api('/sessions', { method: 'POST', body: owner });
  const mine = await api('/profile/logins');
  assert.deepEqual(mine.items.slice(0, 2).map(row => [row.result, row.reason, row.location?.country, row.location?.city]), [['success', '', 'CN', '杭州市'], ['failed', 'password', 'CN', '杭州市']]);
  // Signed in before there was a database: located when shown.
  assert.deepEqual([mine.items.at(-1).method, mine.items.at(-1).location?.city], ['setup', 'George Town']);
  const session = (await api('/profile/sessions')).items.find(item => item.current);
  assert.equal(session.location.city, '杭州市');
  assert.equal((await api('/platform/monitor/logins?result=failed')).total, 1);
  assert.equal((await api('/platform/users')).items[0].last_login_location.city, '杭州市');
  console.log('PASS sign-ins, failures and devices show their place to the user and the administrator');

  // A manual check replaces the database while sign-in records keep being read.
  files['/v4'][1] = xdb('Malaysia|Johor|Masai|TM|MY', false, today - 2 * DAY);
  let reads = 0, reading = true;
  const reader = (async () => { while (reading) { assert.equal((await api('/profile/logins')).total, 3); reads++; } })();
  await api('/platform/monitor/geoip/updates', { method: 'POST', body: {}, status: 202 });
  const manual = await until('manual check', async () => { const rows = await updates(); const done = rows.filter(row => row.origin === 'manual'); return done.length >= 3 && done; });
  reading = false; await reader;
  assert.deepEqual(Object.fromEntries(manual.map(row => [row.name, row.result])), { 'ip2region-v4': 'updated', 'ip2region-v6': 'unchanged', dbip: 'failed' });
  const change = manual.find(row => row.name === 'ip2region-v4');
  assert.deepEqual([change.built_before, change.built_at], [(today - 9 * DAY) * 1000, (today - 2 * DAY) * 1000]);
  assert.equal((await api('/profile/logins')).items.at(-1).location.city, 'Masai');
  assert.equal((await updates('&result=failed')).length, 2);
  console.log(`PASS manual check replaces a database without interrupting ${reads} reads and is recorded`);

  const settings = await api('/platform/settings/1');
  assert.deepEqual([settings.geoip_enabled, settings.geoip_update_hours, settings.login_history_days], [true, 8, 90]);
  const save = (patch, status) => api('/platform/settings/1', { method: 'PATCH', body: { registration_enabled: settings.registration_enabled, ...patch }, status });
  // Switched off in the same step, so the made-up token never goes to the provider.
  await save({ version: settings.version, geoip_enabled: false, geoip_update_hours: 12, geoip_ip2location_token: 'secret-token-value' });
  const saved = await api('/platform/settings/1');
  assert.deepEqual([saved.geoip_enabled, saved.geoip_update_hours, saved.geoip_has_ip2location_token], [false, 12, true]);
  assert(!JSON.stringify(saved).includes('secret-token-value'));
  await save({ version: saved.version, geoip_update_hours: 0 }, 400);
  await api('/platform/monitor/geoip/updates', { method: 'POST', body: {}, status: 409 });
  console.log('PASS settings are checked, saved and applied; stored credentials are never returned');
  passed = true;
} finally {
  if (server.exitCode === null) { const ended = once(server, 'exit'); server.kill(); await ended; }
  web.close(); await log.close();
  if (passed) await rm(work, { recursive: true, force: true, maxRetries: 5 }); else console.error('Server log:', join(work, 'server.log'));
}
