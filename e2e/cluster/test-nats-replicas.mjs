/**
 * Three real NATS servers behind a private CA: Ferry starts although the first
 * address is dead, refuses a wrong CA and too few replicas, and the operator
 * command takes every bucket from one copy to three while servers keep running.
 * A bucket lowered behind Ferry's back shows in readiness until it is repaired.
 *
 * Needs nats-server (NATS_SERVER_BINARY) and openssl on PATH.
 */
import { builtBinary } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, open, readFile, rm, writeFile } from 'node:fs/promises';
import { connect, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { connect as tlsConnect } from 'node:tls';

const work = await mkdtemp(join(tmpdir(), 'nats-replicas-'));
const log = await open(join(work, 'output.log'), 'w');
const processes = [];
let failed = false;

const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(200)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const freePort = async () => {
  const server = createServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const { port } = server.address();
  await new Promise(done => server.close(done));
  return port;
};
const launch = (binary, args, env = process.env) => {
  const child = spawn(binary, args, { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
  child.ended = once(child, 'exit');
  processes.push(child);
  return child;
};
const stop = async child => {
  if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  await child.ended;
};
const openssl = (...args) => {
  const result = spawnSync('openssl', args, { cwd: work, encoding: 'utf8', windowsHide: true, env: { ...process.env, MSYS2_ARG_CONV_EXCL: '*' } });
  assert.equal(result.status, 0, `openssl ${args[0]}: ${result.error?.message || result.stderr}`);
};
const authority = name => openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', `/CN=${name}`, '-keyout', `${name}.key`, '-out', `${name}.pem`,
  '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign');

try {
  authority('ca');
  authority('other');
  openssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=nats', '-keyout', 'nats.key', '-out', 'nats.csr');
  await writeFile(join(work, 'san.cnf'), 'subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n');
  openssl('x509', '-req', '-in', 'nats.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-CAcreateserial', '-days', '2', '-extfile', 'san.cnf', '-out', 'nats.pem');

  const ports = [], monitors = [], routes = [];
  for (let n = 0; n < 3; n++) { ports.push(await freePort()); monitors.push(await freePort()); routes.push(await freePort()); }
  const namespace = `test_${randomBytes(6).toString('hex')}`;
  for (let n = 0; n < 3; n++) {
    const file = join(work, `nats-${n}.json`);
    await writeFile(file, JSON.stringify({
      server_name: `broker-${n}`, host: '127.0.0.1', port: ports[n], http: `127.0.0.1:${monitors[n]}`, jetstream: { store_dir: join(work, `jetstream-${n}`) },
      tls: { cert_file: join(work, 'nats.pem'), key_file: join(work, 'nats.key') },
      cluster: { name: namespace, host: '127.0.0.1', port: routes[n], routes: routes.filter((_, i) => i !== n).map(port => `nats://127.0.0.1:${port}`) },
    }));
    launch(process.env.NATS_SERVER_BINARY || 'nats-server', ['-c', file]);
  }
  const monitor = async (n, path) => (await fetch(`http://127.0.0.1:${monitors[n]}${path}`, { signal: AbortSignal.timeout(2000) })).json();
  await until(async () => {
    for (let n = 0; n < 3; n++) if (!(await monitor(n, '/healthz')).status?.includes('ok')) return false;
    return (await monitor(0, '/jsz')).meta_cluster?.leader;
  }, 'NATS cluster', 60);

  /** One JetStream API request over a plain NATS connection. */
  const request = async (subject, body = '') => {
    const raw = connect(ports[0], '127.0.0.1');
    await once(raw, 'data');
    const socket = tlsConnect({ socket: raw, host: '127.0.0.1', ca: await readFile(join(work, 'ca.pem')) });
    try {
      await once(socket, 'secureConnect');
      let received = '';
      const answer = new Promise((done, fail) => {
        socket.on('error', fail);
        socket.on('data', chunk => {
          received += chunk;
          const match = received.match(/MSG answer 1 (\d+)\r\n/);
          if (!match) return;
          const start = match.index + match[0].length;
          if (received.length >= start + Number(match[1])) done(JSON.parse(received.slice(start, start + Number(match[1]))));
        });
      });
      socket.write(`CONNECT {"verbose":false}\r\nSUB answer 1\r\nPUB ${subject} answer ${Buffer.byteLength(body)}\r\n${body}\r\n`);
      const value = await Promise.race([answer, sleep(10000).then(() => { throw new Error(`${subject}: no answer`); })]);
      assert(!value.error, `${subject}: ${JSON.stringify(value.error)}`);
      return value;
    } finally { socket.destroy(); }
  };
  const streams = ['owners', 'sessions', 'coordination'].map(name => `KV_${namespace}_${name}`);
  const info = stream => request(`$JS.API.STREAM.INFO.${stream}`);
  const copies = async () => Promise.all(streams.map(async stream => (await info(stream)).config.num_replicas));

  const file = join(work, 'shared.sqlite');
  const dead = await freePort();
  const base = {
    ...process.env, FERRY_MASTER_KEY: randomBytes(32).toString('hex'), FERRY_CLUSTER_NAMESPACE: namespace, FERRY_NATS_REPLICAS: '1',
    FERRY_DATABASE_URL: `sqlite://${file.replaceAll('\\', '/')}?mode=rwc`, FERRY_NATS_CA_FILE: join(work, 'ca.pem'),
    FERRY_NATS_URL: [dead, ...ports].map(port => `tls://127.0.0.1:${port}`).join(','),
  };
  const server = async (name, extra = {}) => {
    const bind = `127.0.0.1:${await freePort()}`;
    const child = launch(builtBinary('ferry-server'), [], { ...base, ...extra, FERRY_DATA_DIR: join(work, name), FERRY_BIND: bind });
    child.ready = async () => (await fetch(`http://${bind}/api/ready`, { signal: AbortSignal.timeout(5000) })).json();
    return child;
  };
  const connected = child => until(async () => {
    assert.equal(child.exitCode, null, 'server exited');
    const state = await child.ready();
    return state.ready && state.checks.cluster;
  }, 'server connects to NATS', 90);
  const refused = async (name, extra, reason) => {
    const args = { env: { ...base, ...extra, FERRY_DATA_DIR: join(work, name), FERRY_BIND: `127.0.0.1:${await freePort()}` }, encoding: 'utf8', windowsHide: true, timeout: 60000 };
    const result = spawnSync(builtBinary('ferry-server'), [], args);
    assert(result.status, `${name} must refuse to start: ${result.status} ${result.signal}`);
    assert.match(result.stdout + result.stderr, reason);
  };
  const admin = (...args) => new Promise(done => {
    const child = spawn(builtBinary('ferry-server'), ['admin', 'nats-replicas', ...args], { env: { ...base, FERRY_DATA_DIR: join(work, 'admin') }, windowsHide: true });
    let output = '';
    for (const stream of [child.stdout, child.stderr]) stream.on('data', data => { output += data; });
    child.once('exit', status => done({ status, output }));
  });

  let a = await server('a');
  await connected(a);
  assert.deepEqual(await copies(), [1, 1, 1]);
  console.log('PASS connects through a private CA although the first address is dead');

  await refused('wrong-ca', { FERRY_NATS_CA_FILE: join(work, 'other.pem') }, /cannot connect to cluster NATS/);
  await refused('too-few', { FERRY_NATS_REPLICAS: '3' }, /admin nats-replicas 3/);
  assert.deepEqual(await copies(), [1, 1, 1], 'starting never changes the buckets');
  console.log('PASS refuses a wrong CA, and more replicas than exist without changing them');

  // A stopped command leaves its lock: nobody else may write until an operator says so.
  const database = new DatabaseSync(file);
  database.exec('PRAGMA busy_timeout=30000');
  database.prepare("INSERT INTO locks(name,owner,acquired_at,expires_at) VALUES('nats-streams','dead',1,9223372036854775807)").run();
  for (const args of [['3'], ['3', '--take-over', 'wrong', '--confirm-stopped'], ['3', '--take-over', 'dead']]) {
    const result = await admin(...args);
    assert.notEqual(result.status, 0, `${args}: ${result.output}`);
  }
  assert.deepEqual(await copies(), [1, 1, 1]);
  const before = await info(streams[2]);
  const raised = await admin('3', '--take-over', 'dead', '--confirm-stopped');
  assert.equal(raised.status, 0, raised.output);
  assert.equal(database.prepare("SELECT COUNT(*) AS held FROM locks WHERE name='nats-streams'").get().held, 0);
  database.close();
  assert.deepEqual(await copies(), [3, 3, 3]);
  for (const stream of streams) {
    const { cluster } = await info(stream);
    assert(cluster.leader && cluster.replicas.length === 2 && cluster.replicas.every(peer => peer.current && !peer.offline), stream);
  }
  const after = await info(streams[2]);
  assert.equal(after.created, before.created, 'the bucket was not recreated');
  assert(after.state.messages > 0 && after.state.last_seq >= before.state.last_seq, 'its content is still there');
  assert.equal((await a.ready()).checks.cluster, true);
  console.log('PASS one copy becomes three under a running server, after an explicit take-over');

  await stop(a);
  a = await server('a');
  await connected(a);
  const b = await server('b', { FERRY_NATS_REPLICAS: '3' });
  await connected(b);
  assert.deepEqual(await copies(), [3, 3, 3]);
  console.log('PASS servers configured for one and for three copies both start');

  await request(`$JS.API.STREAM.UPDATE.${streams[0]}`, JSON.stringify({ ...(await info(streams[0])).config, num_replicas: 1 }));
  await until(async () => (await b.ready()).checks.cluster === false, 'readiness shows the lowered bucket', 80);
  assert.equal((await b.ready()).ready, true, 'pages keep working');
  assert.equal((await a.ready()).checks.cluster, true, 'one copy is what this server was configured for');
  const repaired = await admin('3');
  assert.equal(repaired.status, 0, repaired.output);
  await until(async () => (await b.ready()).checks.cluster === true, 'readiness shows the repair', 80);
  assert.deepEqual(await copies(), [3, 3, 3]);
  console.log('PASS a lowered bucket is reported and repaired by running the command again');
} catch (error) {
  failed = true;
  console.error((await readFile(join(work, 'output.log'), 'utf8')).slice(-8000));
  console.error('Isolated data kept in', work);
  throw error;
} finally {
  for (const child of processes.reverse()) await stop(child);
  await log.close();
  if (!failed) await rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
