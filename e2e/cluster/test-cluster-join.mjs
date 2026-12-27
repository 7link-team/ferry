/**
 * Three machines become one cluster: a second and a third join by private,
 * public and mixed addresses, also when the first address is dead and with
 * other ports, and every one of them serves the pages and is a host that runs
 * commands. Tokens that are used up, expired or foreign and an impostor get
 * nowhere. All machines restart, the one that was joined through goes away
 * and is removed, certificates are renewed online and with the recovery file.
 * A removed host leaves, stays away after restart, and rejoins with a new token.
 * Two database copies stream and replay Ferry writes, even after a copy stops.
 *
 * Needs Linux, Docker, root and openssl, and the built ferry-server and
 * ferry-runner. Every machine is a privileged container with a Docker of its
 * own, so nothing of this computer's Docker is touched but new objects.
 */
import { builtBinary } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { request as httpsRequest } from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { connect, createServer as createTlsServer } from 'node:tls';

assert.equal(process.platform, 'linux', 'cluster hosts are Linux');
assert.equal(process.getuid(), 0, 'run as root, e.g. sudo env "PATH=$PATH" node e2e/cluster/test-cluster-join.mjs');

const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
const id = randomBytes(3).toString('hex');
const work = await mkdtemp(join(tmpdir(), 'cluster-join-'));
const started = Date.now();
const passed = text => console.log(`PASS ${text} (${Math.round((Date.now() - started) / 1000)}s)`);
const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(300)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const run = (...args) => spawnSync('docker', args, { encoding: 'utf8', maxBuffer: 1 << 26 });
const docker = (...args) => {
  const result = run(...args);
  assert.equal(result.status, 0, `docker ${args.join(' ').slice(0, 200)}: ${result.error?.message || result.stderr || result.stdout}`);
  return result.stdout.trim();
};

// Two networks that only meet in the machines that are in both.
const octet = 16 + randomBytes(1)[0] % 200;
const nets = {
  private: { name: `private-${id}`, args: ['--subnet', `10.${octet}.1.0/24`] },
  public: { name: `public-${id}`, args: ['--ipv6', '--subnet', `10.${octet}.2.0/24`, '--subnet', `fd00:${octet}::/64`] },
};
const at = (net, n) => `10.${octet}.${net === 'private' ? 1 : 2}.${n}`;
const six = n => `fd00:${octet}::${n}`;
const registry = `registry-${id}`;
const primaryDatabase = 'ferry-cluster-database';
const replicaName = /^ferry-cluster-replica-([a-f0-9]{32})$/;
const joinTokenFile = '/var/lib/ferry-cluster/join.token';
const replicaNotice = '备用副本目前不能接管数据库';

class Machine {
  constructor(n, networks) {
    Object.assign(this, { n, name: `machine-${n}-${id}`, networks, port: 443 });
  }
  create(env = []) {
    const [first, ...rest] = this.networks;
    const place = net => [...(net === 'public' ? ['--ip6', six(this.n)] : []), '--ip', at(net, this.n)];
    docker('create', '--name', this.name, '--hostname', this.name, '--init', '--privileged', '--volume', '/var/lib/docker', '--network', nets[first].name, ...place(first), ...env.flatMap(pair => ['--env', pair]), `machine-${id}`);
    for (const net of rest) docker('network', 'connect', ...place(net), nets[net].name, this.name);
    docker('start', this.name);
  }
  exec(...args) { return run('exec', this.name, ...args); }
  must(...args) {
    const result = this.exec(...args);
    assert.equal(result.status, 0, `${this.name}: ${args.join(' ').slice(0, 200)}: ${result.stderr || result.stdout}`);
    return result.stdout.trim();
  }
  ferry(...args) { return this.exec('ferry', 'cluster', ...args); }
  writeJoinToken(secret) {
    const result = spawnSync('docker', [
      'exec', '--interactive', this.name, 'sh', '-ec',
      'umask 077; mkdir -p /var/lib/ferry-cluster; cat > "$1"', 'sh', joinTokenFile,
    ], { input: `${secret}\n`, encoding: 'utf8', windowsHide: true });
    assert.equal(result.status, 0, result.stderr);
  }
  /** The loop in the image runs this again and again, as a service would. */
  start(args) {
    const result = spawnSync('docker', ['exec', '--interactive', this.name, 'sh', '-c', 'cat > /args.new && mv /args.new /args'], { input: args.join('\n'), encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
  }
  stop() { this.must('sh', '-c', 'rm -f /args; pkill -x ferry || true; while pgrep -x ferry >/dev/null; do sleep 0.1; done'); }
  status() { return JSON.parse(this.must('ferry', 'cluster', 'status')); }
  serverEnv() {
    return JSON.parse(this.must('docker', 'container', 'inspect', '--format', '{{json .Config.Env}}', 'ferry-cluster-ferry'));
  }
  async ready(seconds = 240) {
    return until(() => {
      const { node, phase } = this.status();
      return phase === 'committed' && [node.database, node.entry, node.channel, node.server, node.membership].every(part => part.state === 'ready') && node.setup_required !== null && node;
    }, `${this.name} is ready`, seconds);
  }
  async working(seconds = 240) {
    return until(async () => {
      const { node, phase, roles } = this.status();
      if (phase !== 'committed' || !roles.some(role => role.name === 'ferry' && role.ready)
          || node.activation.state !== 'ready') return false;
      const instance = this.must('docker', 'exec', 'ferry-cluster-ferry', 'cat', '/data/instance-id');
      const { json } = await this.ok('GET', '/api/status');
      return json.instance_id === instance && instance;
    }, `${this.name} serves its own entry`, seconds);
  }
  /** One request to this machine's own web entry. */
  send(method, path, body, cookies = '', type = 'application/json', headers = {}) {
    const data = body === undefined || Buffer.isBuffer(body) ? body : JSON.stringify(body);
    return new Promise((done, fail) => {
      const request = httpsRequest({
        host: this.webHost || at('public', this.n), port: this.port, ca, method, path, agent: false, timeout: 40000,
        headers: { 'x-ferry-request': '1', cookie: cookies, ...(data ? { 'content-type': type, 'content-length': Buffer.byteLength(data) } : {}), ...headers },
      }, response => {
        const chunks = [];
        response.on('data', part => chunks.push(part)).on('end', () => {
          const bytes = Buffer.concat(chunks);
          const text = bytes.toString('utf8');
          let json;
          try { json = JSON.parse(text); } catch { /* a page */ }
          done({ status: response.statusCode, text, bytes, json, cookies: (response.headers['set-cookie'] || []).map(line => line.split(';')[0]).join('; ') });
        });
      });
      request.on('error', fail).on('timeout', () => request.destroy(new Error('no answer')));
      request.end(data);
    });
  }
  async ok(...args) {
    const answer = await this.send(...args);
    assert(answer.status >= 200 && answer.status < 300, `${this.name} ${args[0]} ${args[1]}: ${answer.status} ${answer.text.slice(0, 300)}`);
    return answer;
  }
  shown(servername) {
    return new Promise((done, fail) => {
      const socket = connect({ host: this.webHost || at('public', this.n), port: this.port, ca, servername }, () => { done(socket.getPeerCertificate().fingerprint256); socket.destroy(); });
      socket.on('error', fail);
    });
  }
}

const build = async (name, files, text, tag) => {
  const directory = join(work, name);
  await mkdir(directory);
  for (const [from, to] of files) await copyFile(from, join(directory, to));
  await writeFile(join(directory, 'start.sh'), START);
  await writeFile(join(directory, 'Dockerfile'), text);
  docker('build', '--quiet', '--tag', tag, directory);
};
const START = `#!/bin/bash
rm -f /var/run/docker.pid /var/run/docker/containerd/*.pid
dind dockerd --insecure-registry registry:5000 >> /var/log/dockerd.log 2>&1 &
while :; do
  if [ -f /args ]; then
    mapfile -t args < /args
    if [ "\${args[0]}" = replace ]; then
      ferry cluster "\${args[@]}" --foreground >> /var/log/ferry.log 2>&1
    else
      ferry cluster start --foreground "\${args[@]}" >> /var/log/ferry.log 2>&1
    fi
  fi
  sleep 0.5
done
`;
const person = { name: 'Admin', email: `admin-${id}@example.com`, password: `pw-${id}-Long` };
const login = async machine => (await machine.ok('POST', '/api/sessions', { email: person.email, password: person.password })).cookies;
const databaseIdentity = (machine, container) =>
  machine.must('docker', 'container', 'inspect', '--format', '{{.Id}} {{.State.StartedAt}}', container);
const readDatabase = (machine, container, sql) =>
  machine.must('docker', 'exec', '--env', 'PGOPTIONS=-c default_transaction_read_only=on', container,
    'psql', '-XAt', '-v', 'ON_ERROR_STOP=1', '-U', 'postgres', '-d', 'ferry', '-c', sql);
const replicaOn = machine => {
  const copies = machine.must('docker', 'ps', '--all', '--format', '{{.Names}}')
    .split('\n').filter(name => replicaName.test(name));
  assert.equal(copies.length, 1, `one replica on ${machine.name}`);
  const [name] = copies;
  const [, copyId] = name.match(replicaName);
  const volumes = JSON.parse(machine.must('docker', 'container', 'inspect', '--format', '{{json .Mounts}}', name));
  assert(volumes.some(volume => volume.Type === 'volume' && volume.Name === name), `replica volume on ${machine.name}`);
  assert.equal(machine.must('docker', 'container', 'inspect', '--format', '{{.HostConfig.NetworkMode}}', name), 'none');
  assert.equal(readDatabase(machine, name, "select pg_is_in_recovery(), current_setting('transaction_read_only')"), 't|on');
  return { name, copyId };
};

const rejectsOrdinarySql = (primary, standby, replica) => {
  const passfile = standby.exec('docker', 'exec', replica.name, 'cat', '/run/ferry-replica.pgpass');
  assert.equal(passfile.status, 0, 'read the active replica passfile');
  const role = `r_${replica.copyId}`;
  const credentials = passfile.stdout.trim().split(':');
  assert(credentials.at(-2) === role && /^[a-f0-9]+$/.test(credentials.at(-1)), 'active replication credentials');
  const result = spawnSync('docker', [
    'exec', '-i', primary.name, 'docker', 'exec', '-i', primaryDatabase, 'sh', '-ec',
    'IFS= read -r PGPASSWORD; export PGPASSWORD; exec psql -Xw -h 127.0.0.1 -U "$1" -d ferry -c "select 1"',
    'sh', role,
  ], { input: `${credentials.at(-1)}\n`, encoding: 'utf8', timeout: 15000, windowsHide: true });
  assert.equal(result.status, 2, 'ordinary SQL using the replication role must fail at connection');
  assert(/no pg_hba\.conf entry|pg_hba\.conf rejects connection/i.test(result.stderr), 'ordinary SQL must be refused by pg_hba.conf');
};
const waitForReplicas = (primary, standbys, seconds) => until(() => {
  const { members, replicas, replica_notice } = primary.status().node;
  assert.equal(replica_notice, replicaNotice);
  assert.equal(replicas.length, standbys.length);
  for (const machine of standbys) {
    const member = members.find(member => member.name === machine.name);
    const copy = replicas.find(replica => replica.member === member?.id);
    assert.equal(copy?.host, machine.name);
    assert.equal(copy.state, 'streaming');
    for (const lag of [copy.lag_bytes, copy.lag_seconds]) {
      assert(lag === null || (Number.isFinite(lag) && lag >= 0), 'replication lag is reported when known');
    }
  }
  return standbys.map(replicaOn);
}, 'both physical replicas report streaming', seconds);

let ca, failed = false, impostor;
const machines = [];
const [one, two, three, other] = [new Machine(11, ['private', 'public']), new Machine(12, ['private', 'public']), new Machine(13, ['public']), new Machine(14, ['public'])];
try {
  for (const net of Object.values(nets)) docker('network', 'create', ...net.args, net.name);
  docker('run', '--detach', '--name', registry, '--network', nets.private.name, '--network-alias', 'registry', '--publish', '127.0.0.1::5000', `${mirror}/registry:2`);
  docker('network', 'connect', '--alias', 'registry', nets.public.name, registry);
  const local = `127.0.0.1:${docker('port', registry, '5000/tcp').split(':').pop()}/server:test`;
  await build('server', [[builtBinary('ferry-server'), 'ferry-server']], `FROM ${mirror}/ubuntu:24.04
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/ferry-server"]
`, local);
  await until(() => run('push', '--quiet', local).status === 0, 'the image is pushed', 60);
  await build('machine', [[builtBinary('ferry-runner'), 'ferry']], `FROM ${mirror}/docker:28-dind AS docker
FROM ${mirror}/ubuntu:24.04
RUN apt-get update -q && apt-get install -yq --no-install-recommends iproute2 iptables ca-certificates procps
COPY --from=docker /usr/local/bin/ /usr/local/bin/
COPY ferry /usr/local/bin/ferry
COPY start.sh /start.sh
RUN chmod +x /start.sh
ENTRYPOINT ["/start.sh"]
`, `machine-${id}`);
  one.create(['FERRY_SERVER_IMAGE=registry:5000/server:test']);
  for (const machine of [two, three, other]) machine.create();
  machines.push(one, two, three, other);
  passed('four empty machines');

  await until(() => one.exec('docker', 'version').status === 0, 'Docker runs in the first', 60);
  one.args = ['--private-ip', at('private', 11), '--public-ip', at('public', 11)];
  one.start(one.args);
  await one.ready(400);
  const state = JSON.parse(one.must('cat', '/var/lib/ferry-cluster/cluster/node.json'));
  ca = state.certificates.ca;
  one.must('test', '!', '-e', '/var/lib/ferry-cluster/recovery.json');
  const passphrase = randomBytes(24).toString('hex');
  const copyFixture = (machine, path, input) => {
    const result = spawnSync('docker', ['exec', '--interactive', machine.name, 'sh', '-c', 'umask 077; cat > "$1"', 'sh', path], { input, encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
  };
  copyFixture(one, '/recovery-passphrase', passphrase);
  one.must('ferry', 'cluster', 'recovery-file', 'export', '--output', '/recovery.ferry', '--passphrase-file', '/recovery-passphrase');
  assert.equal(one.must('stat', '-c', '%a', '/recovery.ferry'), '600');
  const recovery = Buffer.from(one.must('base64', '-w0', '/recovery.ferry'), 'base64');
  assert(!recovery.includes(state.master_key));
  const token = (...args) => {
    const result = one.ferry('token', ...args);
    assert.equal(result.status, 0, result.stderr);
    assert(result.stderr.includes(`${at('private', 11)}:7443`), 'it says where to join');
    return result.stdout.trim();
  };
  passed('the first machine is a cluster of one');

  // ----------------------------------------------------------- joining
  const second = token();
  // By the private address; other ports; IPv6 among its own addresses.
  Object.assign(two, { port: 8443, args: ['--private-ip', at('private', 12), '--public-ip', `${at('public', 12)},${six(12)}`, '--port', '8443', '--cluster-port', '8444'] });
  two.writeJoinToken(second);
  two.start([...two.args, '--join', at('private', 11), '--token', joinTokenFile]);
  await two.ready();
  await waitForReplicas(one, [two], 120);
  const primaryBeforeThird = databaseIdentity(one, primaryDatabase);
  // The first address is dead, the second one IPv6 with a port, and it leads
  // to a member that has no database of its own.
  const third = token();
  three.args = ['--public-ip', at('public', 13)];
  three.writeJoinToken(third);
  three.start([...three.args, '--join', `${at('private', 11)},[${six(12)}]:8444`, '--token', joinTokenFile]);
  const joined = await three.ready();
  assert.equal(joined.members.length, 3);
  for (const machine of [two, three]) {
    assert(machine.serverEnv().includes('FERRY_STANDBY=true'));
    assert.notEqual(machine.exec('docker', 'container', 'inspect', primaryDatabase).status, 0, 'one writable database only');
    assert.equal(machine.exec('sh', '-c', 'grep -r PRIVATE /var/lib/ferry-cluster/cluster/node.json | grep -c ca_key').stdout.trim(), '0', 'the CA key stays where it is');
  }
  passed('a second and a third machine join, by private, public and IPv6 addresses');

  await until(() => {
    const { members } = one.status().node;
    const ways = new Map(members.flatMap(from => from.paths.map(path => [`${from.name.split('-')[1]} ${path.address}`, !path.error])));
    // Every address of every other member, from both sides: 11 has two, 12 three, 13 one.
    return members.every(member => member.online) && ways.size === 3 + 1 + 2 + 1 + 2 + 3
      && ways.get(`11 ${at('private', 12)}:8444`) && ways.get(`12 ${at('public', 13)}:7443`) && ways.get(`13 ${at('public', 11)}:7443`)
      && ways.get(`13 ${at('private', 11)}:7443`) === false;
  }, 'every way is reported, also the dead ones', 60);
  passed('what reaches what is known, way by way');

  // ------------------------------------------------- those who may not
  await until(() => other.exec('docker', 'version').status === 0, 'Docker runs in the fourth', 60);
  const attempt = (secret, ...addresses) => {
    const result = spawnSync('docker', ['exec', '-i', other.name, 'timeout', '60', 'ferry', 'cluster', 'start',
      '--foreground', '--public-ip', at('public', 14), '--join', addresses.join(','), '--token', '-'],
    { input: `${secret}\n`, encoding: 'utf8', windowsHide: true });
    assert(![0, 124].includes(result.status), `it must be refused: ${result.stdout}`);
    assert.notEqual(other.exec('test', '-e', '/var/lib/ferry-cluster/cluster/node.json').status, 0);
    return result.stderr;
  };
  assert.match(attempt(second, at('public', 11)), /另一台主机/);
  const late = token();
  one.must('docker', 'exec', 'ferry-cluster-database', 'psql', '-U', 'postgres', '-d', 'ferry', '-c', 'update cluster_tokens set expires_at = 1 where used_at = 0');
  assert.match(attempt(late, at('public', 11)), /过期/);
  const good = token();
  assert.match(attempt(`${'0'.repeat(64)}.${good.split('.')[1]}`, at('public', 11)), /不是令牌所属的集群/);
  assert.match(attempt(`${good.split('.')[0]}.${'0'.repeat(64)}`, at('public', 11)), /不认识/);
  // Somebody else at the address: hears nothing at all.
  const openssl = spawnSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=impostor', '-addext', 'subjectAltName=DNS:member.ferry.internal', '-keyout', join(work, 'key.pem'), '-out', join(work, 'cert.pem')], { encoding: 'utf8' });
  assert.equal(openssl.status, 0, openssl.stderr);
  let heard = 0, called = 0;
  impostor = createTlsServer({ key: await readFile(join(work, 'key.pem')), cert: await readFile(join(work, 'cert.pem')), ALPNProtocols: ['ferry-enroll'] }, socket => { socket.on('data', data => { heard += data.length; }).on('error', () => {}); });
  impostor.on('connection', () => { called++; }).on('tlsClientError', () => {});
  await new Promise(done => impostor.listen(0, '0.0.0.0', done));
  // Not spawnSync: the impostor lives in this process.
  const fooled = await new Promise(done => {
    const child = spawn('docker', ['exec', '-i', other.name, 'timeout', '60', 'ferry', 'cluster', 'start',
      '--foreground', '--public-ip', at('public', 14), '--join', `${at('public', 1)}:${impostor.address().port}`, '--token', '-'],
    { windowsHide: true });
    let text = '';
    child.stdin.on('error', error => { if (error.code !== 'EPIPE') throw error; });
    child.stdin.end(`${good}\n`);
    child.stderr.on('data', data => { text += data; });
    child.once('close', status => done({ status, text }));
  });
  assert(![0, 124].includes(fooled.status) && called > 0, fooled.text);
  assert.equal(heard, 0, 'the token was not shown to it');
  passed('used, expired and foreign tokens and an impostor are refused');

  // --------------------------------------------- one Ferry behind them
  const link = one.must('cat', '/var/lib/ferry-cluster/setup-link');
  let { cookies } = await two.ok('POST', '/api/setup', { ...person, token: link.split('#setup=')[1] });
  const instances = await Promise.all([one, two, three].map(machine => machine.working()));
  assert.equal(new Set(instances).size, 3);
  const joinAlerts = (await two.ok('GET', '/api/platform/machine-join-alerts', undefined, cookies)).json.items;
  for (const machine of [two, three]) {
    const alert = joinAlerts.find(item => item.name === machine.name);
    assert(alert?.fingerprint, 'the platform inbox has a join alert with the machine fingerprint');
  }
  for (const machine of [one, two, three]) {
    assert.match((await machine.ok('GET', '/')).text, /<!doctype html>/i);
    const env = machine.serverEnv();
    assert(env.includes('FERRY_ARTIFACT_STORE=cluster'));
    assert(env.some(pair => pair.startsWith('FERRY_CLUSTER_LINK=')));
    assert(env.some(pair => pair.startsWith('FERRY_CLUSTER_MEMBER=')));
    assert(!env.some(pair => pair.startsWith('FERRY_STANDBY=')));
    for (const key of ['FERRY_SETUP_TOKEN_FILE=', 'FERRY_HOST_TOKEN_FILE=']) {
      assert.equal(env.some(pair => pair.startsWith(key)), machine === one);
    }
  }
  const administrator = (await two.ok('GET', '/api/me', undefined, cookies)).json.user;
  const userPath = '/api/platform/users/' + administrator.id;
  const { version } = (await two.ok('GET', userPath, undefined, cookies)).json;
  assert.equal((await two.send('DELETE', userPath, undefined, cookies)).status, 405);
  assert.equal((await two.send('PATCH', userPath, {
    version, active: true, is_superadmin: true, new_password: null,
  }, cookies)).status, 422);
  await login(two);
  const [secondReplica, thirdReplica] = await waitForReplicas(one, [two, three], 65);
  const workspace = (await three.ok('POST', '/api/workspaces', { name: 'First', slug: `first-${id}` }, cookies)).json.id;
  const root = `/api/workspaces/${workspace}`;
  assert.deepEqual((await three.ok('GET', `${root}/nodes`, undefined, cookies)).json.items, []);
  const { items: machines } = (await two.ok('GET', '/api/platform/machines', undefined, cookies)).json;
  assert.equal(machines.length, 3);
  for (const machine of machines) {
    assert.equal(machine.share, null);
    assert.equal((await three.send('POST', `${root}/nodes/${machine.id}/commands`,
      { command: 'hostname', timeout_seconds: 10 }, cookies)).status, 404);
    const { proof } = (await two.ok('POST', '/api/platform/reauth', {
      operation: 'share_machine', target_id: machine.id, password: person.password,
    }, cookies)).json;
    await three.ok('POST', `/api/platform/machines/${machine.id}/share`, {
      workspace_id: workspace, confirm_name: machine.name,
    }, cookies, 'application/json', { 'x-ferry-reauth': proof });
  }
  const graph = { engine: 'ferry-graph', schema: 1, nodes: [{ id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1, params: { input_schema: { type: 'object', properties: {} } }, position: [0, 0] }], connections: [] };
  const workflow = (await two.ok('POST', `/api/workspaces/${workspace}/workflows`, { name: 'Shared file', definition: JSON.stringify(graph) }, cookies)).json.id;
  const assets = `/api/workspaces/${workspace}/workflows/${workflow}/assets`;
  const payload = randomBytes(128 * 1024 + 17);
  const boundary = randomBytes(12).toString('hex');
  const upload = Buffer.concat([
    Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="cluster.bin"\r\nContent-Type: application/octet-stream\r\n\r\n`),
    payload,
    Buffer.from(`\r\n--${boundary}--\r\n`),
  ]);
  const asset = (await two.ok('POST', assets, upload, cookies, `multipart/form-data; boundary=${boundary}`)).json.asset;
  const readAsset = async machine => {
    const { bytes } = await machine.ok('GET', `${assets}/${asset.slice(7)}`, undefined, cookies);
    const sha = bytes => createHash('sha256').update(bytes).digest('hex');
    assert.equal(sha(bytes), sha(payload));
  };
  await Promise.all([one, three].map(readAsset));
  const nodes = await until(async () => {
    const { items } = (await one.ok('GET', `/api/workspaces/${workspace}/nodes`, undefined, cookies)).json;
    return items.length === 3 && items.every(node => node.state === 'online') && items;
  }, 'all three explicitly shared machines are online', 90);
  const command = async (via, machine, session) => {
    const node = nodes.find(node => node.name === machine.name);
    const answer = await via.ok('POST', `/api/workspaces/${workspace}/nodes/${node.id}/commands`, { command: 'hostname', timeout_seconds: 20 }, session);
    assert(answer.text.includes(machine.name), answer.text);
  };
  await command(two, three, cookies);
  await command(three, one, cookies);
  await command(one, two, cookies);
  assert.equal((await two.send('POST', '/api/internal/cluster/tokens', { minutes: 5 })).status, 404, 'not for browsers');
  passed('all three servers activate, serve their own entries and share files and commands');

  // --------------------------------------------- physical database copies
  const replicaRows = `select w.slug, w.name, flow.name from workspaces w
    join workflows flow on flow.workspace_id = w.id where w.slug = 'first-${id}' and flow.name = 'Shared file'`;
  const expectedRows = `first-${id}|First|Shared file`;
  assert.equal(readDatabase(one, primaryDatabase, replicaRows), expectedRows);
  await until(() =>
    readDatabase(two, secondReplica.name, replicaRows) === expectedRows
    && readDatabase(three, thirdReplica.name, replicaRows) === expectedRows,
  'both copies replay the workspace and workflow created through Ferry', 15);
  rejectsOrdinarySql(one, two, secondReplica);
  rejectsOrdinarySql(one, three, thirdReplica);

  const votingHosts = [one, two, three];
  const voterIds = votingHosts.map(machine => Number(machine.status().node.id)).sort((a, b) => a - b);
  const shadow = await until(() => {
    const { failover } = one.status().node;
    return failover?.voters.length === 3 && failover.reachable && failover;
  }, 'Raft commits three voters after both copies stream', 8);
  assert.deepEqual(shadow.voters, voterIds);
  assert.equal(shadow.record.primary.member_id, Number(one.status().node.id));
  assert.deepEqual(Object.values(shadow.record.listed), [shadow.record.primary]);
  const stoppedLeader = votingHosts.find(machine => Number(machine.status().node.id) === shadow.leader);
  assert(stoppedLeader, 'leader belongs to the three voters');
  stoppedLeader.stop();
  try {
    await until(() => votingHosts.filter(machine => machine !== stoppedLeader).some(machine => {
      const { failover } = machine.status().node;
      return failover?.reachable && failover.leader !== shadow.leader && failover.term >= shadow.term;
    }), 'the remaining Raft voters elect a leader without the previous leader', 30);
  } finally {
    stoppedLeader.start(stoppedLeader.args);
  }

  // Pause the runner so its reconciler leaves the copy stopped during the next write.
  two.stop();
  two.must('docker', 'stop', '--time', '5', secondReplica.name);
  const secondMember = joined.members.find(member => member.name === two.name).id;
  await until(() => {
    const { replicas } = one.status().node;
    const copy = replicas.find(replica => replica.member === secondMember);
    return copy?.state === 'stopped' && copy.reason;
  }, 'the primary reports that the second copy stopped and gives a reason', 20);
  await three.ok('POST', '/api/workspaces', { name: 'While the copy was stopped', slug: `stopped-${id}` }, cookies);
  two.must('docker', 'start', secondReplica.name);
  two.start(two.args);
  const [restartedReplica] = await waitForReplicas(one, [two, three], 35);
  assert.equal(restartedReplica.name, secondReplica.name, 'restart uses the same replica volume');
  const newRow = `select name from workspaces where slug = 'stopped-${id}'`;
  const expectedNewRow = readDatabase(one, primaryDatabase, newRow);
  assert.equal(expectedNewRow, 'While the copy was stopped');
  await until(() =>
    readDatabase(two, secondReplica.name, newRow) === expectedNewRow
    && readDatabase(three, thirdReplica.name, newRow) === expectedNewRow,
  'the restarted copy and the other copy replay the write made during the stop', 15);
  assert.equal(databaseIdentity(one, primaryDatabase), primaryBeforeThird, 'the original primary was neither recreated nor restarted');
  assert.equal(readDatabase(one, primaryDatabase, 'select pg_is_in_recovery()'), 'f');
  assert.equal(readDatabase(one, primaryDatabase, 'show synchronous_standby_names'), '');
  for (const machine of [two, three]) {
    assert.notEqual(machine.exec('docker', 'container', 'inspect', primaryDatabase).status, 0, 'one writable database only');
  }
  passed('two read-only database copies stream, reject ordinary replication-role SQL and catch up after a stop without restarting the primary');

  three.must('docker', 'stop', 'ferry-cluster-ferry');
  const fallback = (await three.ok('GET', '/api/status')).json.instance_id;
  assert(instances.slice(0, 2).includes(fallback));
  await readAsset(three);
  await command(three, two, cookies);
  three.must('docker', 'start', 'ferry-cluster-ferry');
  assert.equal(await three.working(), instances[2]);
  passed('the entry, files and commands work with a server away');

  // --------------------------------------------------------- certificates
  const before = await three.shown();
  const server = three.must('docker', 'container', 'inspect', '--format', '{{.State.StartedAt}}', 'ferry-cluster-ferry');
  assert.equal(three.ferry('renew-certificates').status, 0);
  assert.notEqual(await three.shown(), before, 'new visitors see the new one');
  await command(two, three, cookies);
  assert.equal(three.must('docker', 'container', 'inspect', '--format', '{{.State.StartedAt}}', 'ferry-cluster-ferry'), server, 'nothing was restarted');
  passed('a certificate is renewed while everything goes on');

  // ------------------------------------------------- restart and loss
  // Restart all three services with their installed configuration.
  two.start(two.args);
  three.start(three.args);
  docker('restart', '--time', '20', one.name, two.name, three.name);
  await Promise.all([one, two, three].map(machine => machine.working()));
  cookies = await until(() => login(three), 'the pages are back', 60);
  await until(() => command(one, three, cookies).then(() => true), 'commands work again', 90);
  passed('all machines restart and find each other');

  docker('stop', '--time', '20', two.name);
  docker('restart', '--time', '20', three.name);
  await three.ready();
  await until(async () => command(three, three, await login(three)).then(() => true), 'it does not need the one it joined through', 90);
  const offlineSession = await login(one);
  await until(async () => {
    const { json } = await one.ok('GET', '/api/platform/machines', undefined, offlineSession);
    const offline = json.items.find(machine => machine.name === two.name);
    return offline?.state === 'offline' && json.replica_placement.assigned.includes(offline.id)
      && !json.removed.some(machine => machine.id === offline.id);
  }, 'an offline machine keeps its database copy assignment', 40);
  passed('the machine that was joined through is gone, and nothing else is');

  docker('start', two.name);
  await two.ready();
  await until(() => login(two), 'the second is back', 60);
  const gone = one.status().node.members.find(member => member.name === two.name).id;
  const replicationSlotCount = "select count(*) from pg_replication_slots where slot_name ~ '^r_[a-f0-9]{32}$'";
  const replicationRoleCount = "select count(*) from pg_roles where rolname ~ '^r_[a-f0-9]{32}$'";
  assert.equal(readDatabase(one, primaryDatabase, replicationSlotCount), '2');
  assert.equal(readDatabase(one, primaryDatabase, replicationRoleCount), '2');
  assert.equal(one.ferry('remove', gone).status, 0);
  await until(() => {
    const { id, failover } = one.status().node;
    return failover?.reachable && failover.voters.length === 1 && failover.voters[0] === Number(id);
  }, 'Raft returns to the database host as its sole voter', 10);
  await until(async () => (await two.send('GET', '/api/ready')).status === 502, 'its way in is closed', 10);
  await until(() => two.status().node.membership.state === 'refused', 'it is told', 60);
  assert.equal(three.status().node.members.length, 2);
  const { json: afterRemoval } = await one.ok('GET', '/api/platform/machines', undefined, offlineSession);
  assert(afterRemoval.removed.some(machine => machine.id === gone && machine.state === 'removed'));
  assert(afterRemoval.replica_placement.assigned.includes(gone));
  await until(() => {
    const noReplica = machine => !machine.must('docker', 'ps', '-a', '--format', '{{.Names}}')
      .split('\n').some(name => replicaName.test(name) || name.startsWith('ferry-cluster-copy-'));
    return noReplica(two)
      && readDatabase(one, primaryDatabase, replicationSlotCount) === '1'
      && readDatabase(one, primaryDatabase, replicationRoleCount) === '1';
  }, 'removal retires only the removed replica and its primary grant', 15);
  assert.equal(replicaOn(three).name, thirdReplica.name);
  await login(three);
  assert.notEqual(one.ferry('remove', one.status().node.id).status, 0, 'not the one with the data');
  passed('a removed member is cut off at once');

  three.stop();
  copyFixture(three, '/recovery.ferry', recovery);
  copyFixture(three, '/recovery-passphrase', passphrase);
  assert.notEqual(three.ferry('renew-certificates').status, 0, 'alone it has no key to sign with');
  const offline = three.ferry('renew-certificates', '--recovery', '/recovery.ferry', '--passphrase-file', '/recovery-passphrase');
  assert.equal(offline.status, 0, offline.stderr);
  three.start(three.args);
  await three.ready();
  assert(offline.stdout.includes(await three.shown()), 'the one that was printed');
  cookies = await login(three);
  await command(one, three, cookies);
  passed('after a long absence the recovery file is enough to resume peer operations');

  two.stop();
  const left = two.ferry('leave');
  assert.equal(left.status, 0, left.stderr);
  // Simulate the original launch configuration, even with its old credential file.
  two.writeJoinToken(second);
  two.start([...two.args, '--join', at('private', 11), '--token', joinTokenFile]);
  docker('restart', '--time', '20', two.name);
  await until(() => two.exec('docker', 'version').status === 0, 'Docker on the departed host is back', 60);
  await until(() => /节点已离开|The node has left/.test(two.must('tail', '-n', '20', '/var/log/ferry.log')),
    'the old token cannot clear the departure', 30);
  for (let i = 0; i < 3; i++) {
    assert.equal(two.status().node, undefined, 'no live worker answers on the departed host');
    assert.equal(one.status().node.members.length, 2);
    await sleep(1000);
  }
  const returning = token();
  two.writeJoinToken(returning);
  two.start([...two.args, '--join', at('private', 11), '--token', joinTokenFile]);
  const rejoined = await two.ready();
  assert.equal(rejoined.members.length, 3);
  assert.notEqual(rejoined.id, gone, 'the fresh token establishes a new member identity');
  const session = await until(() => login(two), 'the rejoined node serves the existing installation', 120);
  const { json } = await two.ok('GET', '/api/me', undefined, session);
  assert(json.workspaces.some(item => item.id === workspace), 'the original workspace is still available');
  passed('leave survives restart, and an explicit join with a new token restores access');

  const survivor = one.status().node.members.find(member => member.name === three.name).id;
  assert.deepEqual(one.status().node.replicas.map(copy => copy.member), [survivor]);
  other.writeJoinToken(token('--replace', gone));
  other.args = ['--public-ip', at('public', 14)];
  other.start(['replace', gone, ...other.args, '--join', at('public', 11), '--token', joinTokenFile]);
  const replacement = await other.ready();
  await waitForReplicas(one, [other, three], 120);
  await until(() => {
    const { failover } = one.status().node;
    return failover?.reachable && failover.voters.length === 3 && failover.voters.includes(Number(replacement.id));
  }, 'Raft includes the caught-up replacement', 60);
  await until(async () => {
    const { json } = await one.ok('GET', '/api/platform/machines', undefined, offlineSession);
    const placement = json.replica_placement;
    return !placement.replacing && placement.assigned.includes(replacement.id)
      && !placement.assigned.includes(gone);
  }, 'the caught-up replacement takes the old placement', 60);
  assert.equal(replicaOn(three).name, thirdReplica.name);
  assert.equal(readDatabase(one, primaryDatabase, replicationSlotCount), '2');
  passed('only an explicit replacement fills a removed machine’s replica slot');

  // --------------------------------------------------- changing advertised addresses
  const nodeFile = '/var/lib/ferry-cluster/cluster/node.json';
  const readNode = machine => JSON.parse(machine.must('cat', nodeFile));
  const hosts = [one, two, three, other];
  const identity = machine => {
    const node = readNode(machine);
    const key = createHash('sha256').update(node.certificates.node_key).digest('hex');
    const authority = createHash('sha256').update(node.certificates.ca).digest('hex');
    return [node.cluster_id, node.id, node.raft_member, key, authority];
  };
  const startedAt = machine => machine.must('docker', 'inspect', '--format', '{{.State.StartedAt}}', 'ferry-cluster-ferry');
  const addAddress = (machine, address) => {
    const current = machine.webHost || at('public', machine.n);
    const iface = machine.must('ip', '-o', '-4', 'addr', 'show', 'to', current).split(/\s+/)[1];
    assert(iface, `locate the interface for ${current}`);
    machine.must('ip', 'addr', 'add', `${address}/24`, 'dev', iface);
  };
  const startArgs = machine => {
    const a = readNode(machine).arguments;
    return [...(a.private_ip.length ? ['--private-ip', a.private_ip.join(',')] : []),
      ...(a.public_ip.length ? ['--public-ip', a.public_ip.join(',')] : []),
      '--port', String(a.port), '--cluster-port', String(a.cluster_port),
      ...(a.domain ? ['--domain', a.domain] : [])];
  };
  const original = identity(three);
  const originalServer = startedAt(three);
  const originalCertificate = await three.shown();
  const previousStart = startArgs(three);
  const newHost = at('public', 113);
  addAddress(three, newHost);
  assert.notEqual(three.ferry('set-address', '--port', '9000', '--cluster-port', '9000').status, 0);
  three.must('ferry', 'cluster', 'set-address', '--public-ip', newHost, '--port', '9443', '--cluster-port', '9444');
  Object.assign(three, { webHost: newHost, port: 9443 });
  const addressCertificate = await three.shown();
  assert.notEqual(addressCertificate, originalCertificate);
  const newDomain = `moved-${id}.test`;
  three.must('ferry', 'cluster', 'set-domain', '--domain', newDomain);
  assert.notEqual(await three.shown(newDomain), addressCertificate);
  assert.deepEqual(identity(three), original);
  assert.equal(startedAt(three), originalServer);
  await until(() => hosts.every(machine => machine.status().node.members.some(member =>
    member.id === original[1] && member.domain === newDomain && member.cluster_port === 9444
    && member.public.includes(newHost))), 'the new address and domain reach every member', 40);
  const staleStart = three.exec('timeout', '15', 'ferry', 'cluster', 'start', '--foreground', ...previousStart);
  assert(![0, 124].includes(staleStart.status), staleStart.stderr);
  assert.match(staleStart.stderr, /cluster set-address.*cluster set-domain/);
  three.stop();
  three.start(startArgs(three));
  await three.ready();
  assert.deepEqual(identity(three), original);
  assert(await three.shown(newDomain));
  passed('one online node changes IP, both ports and domain, confirms with peers, and restarts with its new arguments');

  const votersBefore = [...one.status().node.failover.voters].sort((a, b) => a - b);
  const storedIdentities = hosts.map(identity);
  const map = { cluster_id: storedIdentities[0][0], members: {} };
  const raftHash = machine => machine.must('sh', '-ec',
    'find /var/lib/ferry-cluster/cluster -maxdepth 1 -name "failover.raft*" -exec sha256sum {} + | sort');
  for (const machine of hosts) {
    const node = readNode(machine);
    const { private_ip, public_ip, port, cluster_port, domain } = node.arguments;
    const nextHost = at('public', 200 + machine.n);
    addAddress(machine, nextHost);
    const old = { place: { private: private_ip, public: public_ip, port, cluster_port }, domain };
    const next = { place: { private: [], public: [nextHost], port: 10443, cluster_port: 10444 }, domain };
    map.members[node.id] = { old, new: next };
    Object.assign(machine, { webHost: nextHost, port: next.place.port });
  }
  for (const machine of hosts) machine.stop();
  const raftBefore = hosts.map(raftHash);
  for (const machine of hosts) {
    copyFixture(machine, '/addresses.json', JSON.stringify(map));
    const extra = machine === one ? [] : ['--recovery', '/recovery.ferry', '--passphrase-file', '/recovery-passphrase'];
    if (machine !== one) {
      copyFixture(machine, '/recovery.ferry', recovery);
      copyFixture(machine, '/recovery-passphrase', passphrase);
      const before = readNode(machine).arguments;
      assert.notEqual(machine.ferry('set-address', '--offline', '/addresses.json').status, 0);
      assert.deepEqual(readNode(machine).arguments, before);
    }
    machine.must('ferry', 'cluster', 'set-address', '--offline', '/addresses.json', ...extra);
    assert.equal(readNode(machine).arguments.public_ip[0], machine.webHost);
  }
  assert.deepEqual(hosts.map(raftHash), raftBefore, 'the offline command leaves every Raft store byte unchanged');
  assert.deepEqual(hosts.map(identity), storedIdentities, 'the offline command preserves all identities and private keys');
  for (const machine of hosts) machine.start(startArgs(machine));
  await Promise.all(hosts.map(machine => machine.ready()));
  await until(() => {
    const voters = one.status().node.failover;
    return voters?.reachable
      && JSON.stringify([...voters.voters].sort((a, b) => a - b)) === JSON.stringify(votersBefore)
      && hosts.every(machine => machine.status().node.members.every(member => member.cluster_port === 10444
        && member.public[0] === map.members[member.id].new.place.public[0]));
  }, 'the same voters and all members reconnect using only the new endpoints', 90);
  assert.deepEqual(hosts.map(identity), storedIdentities);
  await command(one, three, await login(three));
  passed('all nodes return from an offline address map without changing identity or resetting Raft');
} catch (error) {
  failed = true;
  for (const machine of machines) {
    for (const file of ['ferry.log', 'dockerd.log']) {
      const { stdout } = machine.exec('tail', '-n', file === 'ferry.log' ? '40' : '8', `/var/log/${file}`);
      console.error(`--- ${machine.name} ${file}\n${stdout}`);
    }
    const { stdout, stderr } = machine.exec('docker', 'logs', '--tail', '30', 'ferry-cluster-ferry');
    console.error(`--- ${machine.name} server\n${stdout}${stderr}`);
  }
  throw error;
} finally {
  impostor?.close();
  if (!failed || !process.env.FERRY_TEST_KEEP) {
    run('rm', '--force', '--volumes', registry, ...[one, two, three, other].map(machine => machine.name));
    for (const net of Object.values(nets)) run('network', 'rm', net.name);
    run('image', 'rm', '--force', `machine-${id}`);
  }
  await rm(work, { recursive: true, force: true });
}
