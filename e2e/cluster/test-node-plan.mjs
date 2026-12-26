/**
 * The real runner carries out node plans on real Docker: killed at many
 * moments it still ends with every role ready and every volume created once, a
 * role that does not start takes the whole host back to its earlier containers
 * without any server, and a lost volume is never replaced by an empty one.
 *
 * Needs Linux, Docker and root (container files belong to the containers'
 * users). FERRY_TEST_RESTART_DOCKER=1 also restarts the Docker service, which
 * stops every other container of this computer for a moment.
 */
import { builtBinary } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdtemp, open, readFile, readdir, rm, stat } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createServer as createTcpServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

assert.equal(process.platform, 'linux', 'cluster hosts are Linux');
assert.equal(process.getuid(), 0, 'run as root, e.g. sudo env "PATH=$PATH" node e2e/cluster/test-node-plan.mjs');

const work = await mkdtemp(join(tmpdir(), 'node-plan-'));
const log = await open(join(work, 'output.log'), 'w');
const state = join(work, 'state');
const suffix = randomBytes(4).toString('hex');
const cluster = `test-${suffix}`;
const volumes = { db: `db-${suffix}`, data: `data-${suffix}` };
const names = ['db', 'ferry', 'entry'].flatMap(role => [`ferry-cluster-${role}`, `ferry-cluster-${role}.previous`]);

const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(200)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const freePort = async () => {
  const server = createTcpServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const { port } = server.address();
  await new Promise(done => server.close(done));
  return port;
};
const docker = (...args) => {
  const result = spawnSync('docker', args, { encoding: 'utf8' });
  assert.equal(result.status, 0, `docker ${args[0]}: ${result.error?.message || result.stderr}`);
  return result.stdout.trim();
};
const inspect = role => JSON.parse(docker('container', 'inspect', `ferry-cluster-${role}`))[0];
const containers = () => docker('ps', '--all', '--filter', `label=ferry.cluster_id=${cluster}`, '--format', '{{.Names}}').split('\n').filter(Boolean).sort();
const volumeExists = name => spawnSync('docker', ['volume', 'inspect', name]).status === 0;

/** A server that enrols the runner and sends whatever plan is current. */
let current, socket, report, helloFrame;
const frame = value => {
  const body = Buffer.from(JSON.stringify(value));
  const head = body.length < 126 ? Buffer.from([0x81, body.length]) : Buffer.from([0x81, 127, 0, 0, 0, 0, 0, 0, 0, 0]);
  if (body.length >= 126) head.writeUInt32BE(body.length, 6);
  return Buffer.concat([head, body]);
};
const server = createServer();
server.on('upgrade', (request, stream) => {
  const accept = createHash('sha1').update(`${request.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
  stream.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  socket = stream;
  stream.on('error', () => {});
  let pending = Buffer.alloc(0);
  stream.on('data', data => {
    pending = Buffer.concat([pending, data]);
    for (;;) {
      if (pending.length < 2) return;
      let length = pending[1] & 127, at = 2;
      if (length === 126) { if (pending.length < 4) return; length = pending.readUInt16BE(2); at = 4; }
      else if (length === 127) { if (pending.length < 10) return; length = pending.readUInt32BE(6); at = 10; }
      if (pending.length < at + 4 + length) return;
      const mask = pending.subarray(at, at + 4), body = pending.subarray(at + 4, at + 4 + length).map((byte, i) => byte ^ mask[i % 4]);
      const text = (pending[0] & 15) === 1;
      pending = pending.subarray(at + 4 + length);
      if (!text) continue;
      const message = JSON.parse(Buffer.from(body).toString());
      if (message.auth) {
        helloFrame = message;
        stream.write(frame({ type: 'welcome', host_id: '1', key: message.auth.type === 'enroll' ? 'fixture-key' : null, heartbeat_seconds: 600, metrics_seconds: 600 }));
        if (current) stream.write(frame({ type: 'cluster_plan', plan: current }));
      } else if (message.type === 'cluster_status') report = message.status;
    }
  });
});
await new Promise(done => server.listen(0, '127.0.0.1', done));
const address = `http://127.0.0.1:${server.address().port}`;
const send = plan => { current = plan; report = undefined; socket.write(frame({ type: 'cluster_plan', plan })); };

let runner;
const start = () => {
  runner = spawn(builtBinary('ferry-runner'), ['--server', address, '--token', 'fixture-token', '--state-dir', state], { stdio: ['ignore', log.fd, log.fd] });
  runner.ended = once(runner, 'exit');
};
const kill = async () => {
  if (runner.exitCode === null && runner.signalCode === null) runner.kill('SIGKILL');
  await runner.ended;
};
/** Asynchronous: the server above lives in this process and must go on answering. */
const local = action => new Promise(done => {
  const child = spawn(builtBinary('ferry-runner'), ['cluster', action, '--state-dir', state]);
  let stdout = '', stderr = '';
  child.stdout.on('data', data => { stdout += data; });
  child.stderr.on('data', data => { stderr += data; });
  child.once('close', code => done({ code, stderr, status: stdout ? JSON.parse(stdout) : undefined }));
});
const settled = async (generation, phase, seconds = 120) => {
  const status = await until(async () => {
    const { status } = await local('status');
    return status?.generation === generation && ['committed', 'failed'].includes(status.phase) && status;
  }, `plan ${generation} settles`, seconds);
  assert.equal(status.phase, phase, JSON.stringify(status));
  return status;
};
/** Kills the runner at growing distances from its start while it works on `plan`. */
const interrupted = async plan => {
  current = plan;
  for (const delay of [50, 150, 300, 450, 600, 800, 1000, 1300, 1700, 2200]) {
    await kill();
    start();
    await sleep(delay);
  }
  await kill();
  start();
};

let failed = false;
try {
  const tag = process.env.FERRY_TEST_IMAGE || 'busybox:1.36';
  docker('pull', '--quiet', tag);
  const image = JSON.parse(docker('image', 'inspect', '--format', '{{json .RepoDigests}}', tag))[0];
  const ports = { db: await freePort(), ferry: await freePort(), entry: await freePort() };
  const serve = 'mkdir -p /www/api; if [ -d /data ]; then echo "$RELEASE" >> /data/starts; fi; [ "$RELEASE" != broken ] || exit 1; '
    + `printf '{"checks":{"cluster":true},"cluster_id":"%s"}' "$CLUSTER" > /www/api/ready; exec httpd -f -p 8080 -h /www`;
  const role = (name, release, extra = {}) => ({
    name, image, args: ['sh', '-c', serve], env: { CLUSTER: cluster, RELEASE: release }, stop_grace_seconds: 1,
    ports: [{ bind: `127.0.0.1:${ports[name]}`, container: 8080 }],
    ready: { type: 'http', address: `127.0.0.1:${ports[name]}`, path: '/api/ready', expect: { '/checks/cluster': true, '/cluster_id': cluster } }, ...extra,
  });
  const plan = (generation, release, timeout = 60) => ({
    cluster_id: cluster, generation, ready_timeout_seconds: timeout,
    roles: [
      role('db', 'one', { volumes: [{ volume: volumes.db, path: '/data' }], ready: { type: 'tcp', address: `127.0.0.1:${ports.db}` } }),
      role('ferry', release, {
        volumes: [{ volume: volumes.data, path: '/data' }], seccomp: '{"defaultAction":"SCMP_ACT_ALLOW"}',
        files: [{ path: '/etc/app/key.pem', content: 'line one\nline two\n', user: 10001, group: 10002, mode: 0o400 }],
      }),
      role('entry', 'one'),
    ],
  });
  for (const name of names) assert.notEqual(spawnSync('docker', ['container', 'inspect', name]).status, 0, `${name} exists: this computer already is a cluster host`);

  start();
  await until(() => helloFrame, 'the runner connects', 30);
  assert.equal(helloFrame.supports_cluster, true);
  await interrupted(plan(1, 'one'));
  let status = await settled(1, 'committed');
  assert(status.roles.length === 3 && status.roles.every(each => each.ready && each.generation === 1), JSON.stringify(status));
  assert.deepEqual(containers(), ['ferry-cluster-db', 'ferry-cluster-entry', 'ferry-cluster-ferry']);
  await until(() => report?.phase === 'committed', 'the server hears of it', 30);
  const first = Object.fromEntries(['db', 'ferry', 'entry'].map(name => [name, inspect(name)]));
  assert.equal(first.ferry.HostConfig.RestartPolicy.Name, 'unless-stopped');
  assert(first.ferry.HostConfig.SecurityOpt.some(option => option.startsWith('seccomp=')) && first.ferry.HostConfig.SecurityOpt.includes('no-new-privileges:true'));
  assert.equal(docker('exec', 'ferry-cluster-ferry', 'stat', '-c', '%u %g %a', '/etc/app/key.pem'), '10001 10002 400');
  assert.equal(docker('exec', 'ferry-cluster-ferry', 'cat', '/etc/app/key.pem'), 'line one\nline two');
  for (const [path, mode] of [['cluster', 0o700], ['cluster/journal.json', 0o600], ['cluster/files/ferry.1/env', 0o600]]) assert.equal((await stat(join(state, path))).mode & 0o777, mode, path);
  const createdAt = Object.fromEntries(Object.values(volumes).map(name => [name, docker('volume', 'inspect', '--format', '{{.CreatedAt}}', name)]));
  docker('exec', 'ferry-cluster-ferry', 'sh', '-c', 'echo precious > /data/marker');
  console.log('PASS a first deployment survives being killed again and again');

  await interrupted(plan(2, 'two'));
  status = await settled(2, 'committed');
  assert.deepEqual(status.roles.map(each => each.generation), [1, 2, 1]);
  for (const name of ['db', 'entry']) assert.deepEqual([inspect(name).Id, inspect(name).State.StartedAt], [first[name].Id, first[name].State.StartedAt], `${name} was left alone`);
  assert.equal(docker('exec', 'ferry-cluster-ferry', 'cat', '/data/marker'), 'precious');
  assert.deepEqual(containers(), ['ferry-cluster-db', 'ferry-cluster-entry', 'ferry-cluster-ferry']);
  assert.deepEqual((await readdir(join(state, 'cluster/files'))).sort(), ['db.1', 'entry.1', 'ferry.2']);
  const second = inspect('ferry').Id;
  console.log('PASS a change replaces only its own container and keeps the data');

  await interrupted(plan(3, 'broken', 5));
  status = await settled(3, 'failed');
  assert.equal(status.committed_generation, 2);
  assert(status.error.includes('ferry') && status.roles.every(each => each.ready), JSON.stringify(status));
  assert.equal(inspect('ferry').Id, second, 'the earlier container itself came back');
  assert.deepEqual(containers(), ['ferry-cluster-db', 'ferry-cluster-entry', 'ferry-cluster-ferry']);
  console.log('PASS a role that never starts takes the host back, also when killed on the way');

  for (const [bad, reason] of [[plan(1, 'one'), /generation/], [{ ...plan(9, 'one'), cluster_id: 'other' }, /集群/]]) {
    send(bad);
    const refused = (await until(() => report?.refused && report, 'a refusal', 30)).refused;
    assert.match(refused.reason, reason);
  }
  assert.equal(inspect('ferry').Id, second);
  console.log('PASS an older generation and a foreign cluster are refused');

  // From here on no server is reachable.
  send(plan(4, 'broken', 3600));
  await until(() => report?.phase === 'applying' && report.generation === 4, 'plan 4 is taken on', 30);
  server.close();
  socket.destroy();
  await until(() => inspect('ferry').Id !== second, 'plan 4 is being applied', 60);
  assert.equal((await local('resume')).code, 1, 'nothing to resume while it runs');
  if (process.env.FERRY_TEST_RESTART_DOCKER === '1') {
    assert.equal(spawnSync('systemctl', ['restart', 'docker'], { encoding: 'utf8' }).status, 0);
    await until(() => containers().length === 4, 'Docker is back', 60);
    assert.equal((await local('status')).status.phase, 'applying', 'a restarting Docker is no reason to give up');
  }
  const back = await local('rollback');
  assert.equal(back.code, 0, back.stderr);
  await settled(4, 'failed');
  assert.equal(inspect('ferry').Id, second);
  assert.equal(docker('exec', 'ferry-cluster-ferry', 'cat', '/data/marker'), 'precious');
  for (const [name, created] of Object.entries(createdAt)) assert.equal(docker('volume', 'inspect', '--format', '{{.CreatedAt}}', name), created, `${name} was not created again`);
  console.log('PASS the host goes back on a local command without any server');

  docker('rm', '--force', 'ferry-cluster-ferry');
  docker('volume', 'rm', volumes.data);
  assert.equal((await local('resume')).code, 0);
  status = await settled(4, 'failed');
  assert(status.error.includes(volumes.data), status.error);
  assert(!volumeExists(volumes.data) && !containers().includes('ferry-cluster-ferry'));
  await kill();
  const offline = await local('status');
  assert.equal(offline.status.generation, 4, 'readable without a running service');
  assert.equal((await local('resume')).code, 1);
  assert(!volumeExists(volumes.data));
  console.log('PASS a lost volume stops the host and is not replaced');
} catch (error) {
  failed = true;
  console.error((await readFile(join(work, 'output.log'), 'utf8')).slice(-8000));
  if (existsSync(state)) console.error('Isolated data kept in', work);
  throw error;
} finally {
  if (runner) await kill();
  const left = containers();
  if (left.length) spawnSync('docker', ['rm', '--force', ...left]);
  for (const name of Object.values(volumes)) spawnSync('docker', ['volume', 'rm', '--force', name]);
  server.close();
  server.closeAllConnections();
  socket?.destroy();
  await log.close();
  if (!failed) await rm(work, { recursive: true, force: true });
}
