import { builtBinary } from './env.mjs';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { request as httpsRequest } from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { connect } from 'node:tls';

export const sleep = ms => new Promise(done => setTimeout(done, ms));
export const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(300)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
export const run = (...args) => spawnSync('docker', args, { encoding: 'utf8', maxBuffer: 1 << 26, windowsHide: true });
export const docker = (...args) => {
  const result = run(...args);
  assert.equal(result.status, 0, `docker ${args.join(' ').slice(0, 200)}: ${result.error?.message || result.stderr || result.stdout}`);
  return result.stdout.trim();
};

export const primaryDatabase = 'ferry-cluster-database';
export const replicaName = /^ferry-cluster-replica-([a-f0-9]{32})$/;
export const joinTokenFile = '/var/lib/ferry-cluster/join.token';
const replicaNotice = '备用副本目前不能接管数据库';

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

export const databaseIdentity = (machine, container) =>
  machine.must('docker', 'container', 'inspect', '--format', '{{.Id}} {{.State.StartedAt}}', container);
export const readDatabase = (machine, container, sql) =>
  machine.must('docker', 'exec', '--user', 'postgres', '--env', 'PGOPTIONS=-c default_transaction_read_only=on', container,
    'psql', '-XAt', '-v', 'ON_ERROR_STOP=1', '-U', 'postgres', '-d', 'ferry', '-c', sql);
export const replicaOn = machine => {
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

export const waitForReplicas = (primary, standbys, seconds) => until(() => {
  const { members, replicas, replica_notice } = primary.status().node;
  assert.equal(replica_notice, replicaNotice);
  assert.equal(replicas.length, standbys.length);
  for (const machine of standbys) {
    const member = members.find(member => member.name === machine.name);
    const copy = replicas.find(replica => replica.member === member?.id);
    assert.equal(copy?.host, machine.name);
    assert.equal(copy.state, 'streaming', `${machine.name}: ${copy.state} (${copy.reason ?? 'no reason reported'})`);
    for (const lag of [copy.lag_bytes, copy.lag_seconds]) {
      assert(lag === null || (Number.isFinite(lag) && lag >= 0), 'replication lag is reported when known');
    }
  }
  return standbys.map(replicaOn);
}, 'all expected replicas report streaming', seconds);

export async function machineLab(label) {
  assert.equal(process.platform, 'linux', 'cluster hosts are Linux');
  assert.equal(process.getuid(), 0, 'run the test with sudo env "PATH=$PATH"');
  const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
  const id = randomBytes(3).toString('hex');
  const work = await mkdtemp(join(tmpdir(), `${label}-`));
  const started = Date.now();
  const passed = text => console.log(`PASS ${text} (${Math.round((Date.now() - started) / 1000)}s)`);

  // Two networks that only meet in the machines that are in both.
  const octet = 16 + randomBytes(1)[0] % 200;
  const nets = {
    private: { name: `private-${id}`, args: ['--subnet', `10.${octet}.1.0/24`] },
    public: { name: `public-${id}`, args: ['--ipv6', '--subnet', `10.${octet}.2.0/24`, '--subnet', `fd00:${octet}::/64`] },
  };
  const at = (net, n) => `10.${octet}.${net === 'private' ? 1 : 2}.${n}`;
  const six = n => `fd00:${octet}::${n}`;
  const registry = `registry-${id}`;

  let ca;
  const machines = [];
  const setCa = value => { ca = value; };
  class Machine {
    constructor(n, networks) {
      Object.assign(this, { n, name: `machine-${n}-${id}`, networks, port: 443 });
    }
    create(env = []) {
      machines.push(this);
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
    async cluster(args, input = '') {
      return new Promise((resolve, reject) => {
        const child = spawn('docker', ['exec', '-i', this.name, 'timeout', '180', 'ferry', 'cluster', ...args], { windowsHide: true });
        let stdout = '', stderr = '';
        child.stdout.setEncoding('utf8').on('data', data => { stdout += data; });
        child.stderr.setEncoding('utf8').on('data', data => { stderr += data; });
        child.stdin.on('error', error => { if (error.code !== 'EPIPE') reject(error); });
        child.on('error', reject).on('close', status => resolve({ status, stdout, stderr }));
        child.stdin.end(input);
      });
    }
    state() {
      return JSON.parse(this.must('cat', '/var/lib/ferry-cluster/cluster/node.json'));
    }
    writeJoinToken(secret) {
      const result = spawnSync('docker', [
        'exec', '--interactive', this.name, 'sh', '-ec',
        'umask 077; mkdir -p /var/lib/ferry-cluster; cat > "$1"', 'sh', joinTokenFile,
      ], { input: `${secret}\n`, encoding: 'utf8', windowsHide: true });
      assert.equal(result.status, 0, result.stderr);
    }
    /** The loop in the image runs this again and again, as a service would. */
    start(args) {
      const result = spawnSync('docker', ['exec', '--interactive', this.name, 'sh', '-c', 'cat > /args.new && mv /args.new /args'], { input: args.join('\n'), encoding: 'utf8', windowsHide: true });
      assert.equal(result.status, 0, result.stderr);
    }
    stop() { this.must('sh', '-c', 'rm -f /args; pkill -x ferry || true; while pgrep -x ferry >/dev/null; do sleep 0.1; done'); }
    status() { return JSON.parse(this.must('ferry', 'cluster', 'status', '--json')); }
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
  const person = { name: 'Admin', email: `admin-${id}@example.com`, password: `pw-${id}-Long` };
  const login = async machine => (await machine.ok('POST', '/api/sessions', { email: person.email, password: person.password })).cookies;

  async function prepare() {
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
  }

  function logs() {
    for (const machine of machines) {
      for (const file of ['ferry.log', 'dockerd.log']) {
        const { stdout } = machine.exec('tail', '-n', file === 'ferry.log' ? '40' : '8', `/var/log/${file}`);
        console.error(`--- ${machine.name} ${file}\n${stdout}`);
      }
      const { stdout, stderr } = machine.exec('docker', 'logs', '--tail', '30', 'ferry-cluster-ferry');
      console.error(`--- ${machine.name} server\n${stdout}${stderr}`);
    }
  }

  async function close(failed) {
    if (!failed || !process.env.FERRY_TEST_KEEP) {
      run('rm', '--force', '--volumes', registry, ...machines.map(machine => machine.name));
      for (const net of Object.values(nets)) run('network', 'rm', net.name);
      run('image', 'rm', '--force', `machine-${id}`);
    }
    await rm(work, { recursive: true, force: true });
  }

  return { Machine, at, six, work, id, person, login, passed, setCa, prepare, logs, close };
}
