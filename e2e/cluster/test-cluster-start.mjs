/**
 * One command makes an empty machine a Ferry of its own: as a system service
 * and as a container, the printed setup link creates the administrator, the
 * machine appears as a host that runs commands, everything returns after
 * Docker and the service restart, and a database volume that has gone is
 * reported instead of being replaced.
 *
 * Needs Linux with systemd, Docker and root, and the built ferry-server and
 * ferry-runner. It restarts the Docker service, so run it on a machine for
 * tests. The images are built around these programs and served locally.
 */
import { builtBinary, freePort, launchBrowser } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { request as httpsRequest } from 'node:https';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { connect } from 'node:tls';

assert.equal(process.platform, 'linux', 'cluster hosts are Linux');
assert.equal(process.getuid(), 0, 'run as root, e.g. sudo env "PATH=$PATH" node e2e/cluster/test-cluster-start.mjs');

const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
const suffix = randomBytes(4).toString('hex');
const service = `ferry-cluster-test-${suffix}`;
const work = await mkdtemp(join(tmpdir(), 'cluster-start-'));
const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(500)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const run = (command, args, options = {}) => spawnSync(command, args, { encoding: 'utf8', maxBuffer: 1 << 26, ...options });
const must = (command, ...args) => {
  const result = run(command, args);
  assert.equal(result.status, 0, `${command} ${args.join(' ')}: ${result.error?.message || result.stderr || result.stdout}`);
  return result.stdout.trim();
};
const docker = (...args) => must('docker', ...args);
const container = name => JSON.parse(docker('container', 'inspect', `ferry-cluster-${name}`))[0];
const DATABASE = 'ferry-cluster-database-1', DATA = 'ferry-cluster-data-1';
const volumeExists = name => run('docker', ['volume', 'inspect', name]).status === 0;
const clean = () => {
  for (const name of ['ferry-cluster-ferry', 'ferry-cluster-ferry.previous', 'ferry-cluster-database']) run('docker', ['rm', '--force', name]);
  for (const name of [DATABASE, DATA]) run('docker', ['volume', 'rm', name]);
  for (const name of ['ferry-cluster', 'ferry-cluster-database']) run('docker', ['network', 'rm', name]);
};

const address = Object.values(networkInterfaces()).flat().find(found => found.family === 'IPv4' && !found.internal).address;
const NAT = '203.0.113.9'; // on no interface here
const registry = `registry-${suffix}`;

/** One browser: cookies, the cluster's own CA and the header every page sends. */
class Browser {
  constructor(port, ca) { Object.assign(this, { port, ca, cookies: new Map() }); }
  async send(method, path, body, headers = {}) {
    const data = body === undefined ? undefined : JSON.stringify(body);
    return new Promise((done, fail) => {
      const request = httpsRequest({
        host: address, port: this.port, ca: this.ca, method, path, agent: false, timeout: 60000,
        headers: { 'x-ferry-request': '1', ...(data ? { 'content-type': 'application/json', 'content-length': Buffer.byteLength(data) } : {}), cookie: [...this.cookies].map(pair => pair.join('=')).join('; '), ...headers },
      }, response => {
        let text = '';
        response.setEncoding('utf8');
        response.on('data', part => { text += part; });
        response.on('end', () => {
          for (const cookie of response.headers['set-cookie'] || []) {
            const [pair] = cookie.split(';'), at = pair.indexOf('=');
            this.cookies.set(pair.slice(0, at), pair.slice(at + 1));
            this.secure = /;\s*secure/i.test(cookie);
          }
          let json;
          try { json = JSON.parse(text); } catch { /* a page */ }
          done({ status: response.statusCode, text, json });
        });
      });
      request.on('error', fail);
      request.on('timeout', () => request.destroy(new Error('no answer')));
      request.end(data);
    });
  }
  async ok(method, path, body, headers) {
    const answer = await this.send(method, path, body, headers);
    assert(answer.status >= 200 && answer.status < 300, `${method} ${path}: ${answer.status} ${answer.text.slice(0, 500)}`);
    return answer.json ?? answer.text;
  }
}
const person = { name: 'Admin', email: `admin-${suffix}@example.com`, password: `pw-${suffix}-Long` };
const login = async (port, ca) => {
  const browser = new Browser(port, ca);
  await browser.ok('POST', '/api/sessions', { email: person.email, password: person.password });
  assert.equal((await browser.ok('GET', '/api/me')).user.email, person.email);
  return browser;
};
const command = async (browser, workspace, node) => {
  const result = await browser.ok('POST', `/api/workspaces/${workspace}/nodes/${node}/commands`, { command: 'echo "ran on $(hostname)"', timeout_seconds: 30 });
  assert.match(JSON.stringify(result), new RegExp(`ran on ${must('hostname')}`));
};

/** From the printed link to a first command on this machine. */
const setUp = async (port, ca, link) => {
  assert(link.startsWith(`https://${address}:${port}/#setup=`), link);
  const browser = new Browser(port, ca);
  assert.match(await browser.ok('GET', '/'), /<div id="root">/);
  assert.equal((await browser.ok('GET', '/api/setup')).required, true);
  assert.equal((await browser.send('POST', '/api/setup', { ...person, token: 'f'.repeat(64) })).status, 403);
  await browser.ok('POST', '/api/setup', { ...person, token: link.split('#setup=')[1] }, { 'x-forwarded-for': '198.51.100.7' });
  assert.equal(browser.secure, true, 'the session cookie is only sent over HTTPS');
  assert.equal((await browser.send('POST', '/api/setup', { ...person, token: link.split('#setup=')[1] })).status, 409);
  const logins = JSON.stringify(await browser.ok('GET', '/api/profile/logins'));
  assert(logins.includes(address) && !logins.includes('198.51.100.7'), `the client's own address is recorded: ${logins}`);
  const workspace = (await browser.ok('POST', '/api/workspaces', { name: 'First', slug: `first-${suffix}` })).id;
  const node = await until(async () => {
    const { items } = await browser.ok('GET', `/api/workspaces/${workspace}/nodes`);
    assert.equal(items.length, 1);
    return items[0].state === 'online' && items[0];
  }, 'this machine appears as a host', 90);
  assert.equal(node.name, must('hostname'));
  await command(browser, workspace, node.id);
  return { browser, workspace, node: node.id };
};
const build = async (name, files, text) => {
  const directory = join(work, name);
  await mkdir(directory);
  for (const [from, to] of files) await copyFile(from, join(directory, to));
  await writeFile(join(directory, 'Dockerfile'), text);
  const tag = `127.0.0.1:${registryPort}/${name}:test`;
  docker('build', '--quiet', '--tag', tag, directory);
  return tag;
};

let registryPort, installed = false, contained = false, failed = false;
try {
  for (const name of ['ferry', 'database']) assert.notEqual(run('docker', ['container', 'inspect', `ferry-cluster-${name}`]).status, 0, 'this computer already is a cluster host');
  for (const name of [DATABASE, DATA]) assert(!volumeExists(name), `volume ${name} exists`);
  registryPort = await freePort('0.0.0.0');
  docker('run', '--detach', '--restart', 'always', '--name', registry, '--publish', `127.0.0.1:${registryPort}:5000`, `${mirror}/registry:2`);
  // The published images' contracts, around the programs just built here.
  const server = await build('server', [[builtBinary('ferry-server'), 'ferry-server']], `FROM ${mirror}/ubuntu:24.04
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/ferry-server"]
`);
  await until(() => run('docker', ['push', '--quiet', server]).status === 0, 'the image is pushed', 60);
  const node = await build('node', [[builtBinary('ferry-runner'), 'ferry'], [must('sh', '-c', 'command -v docker'), 'docker']], `FROM ${mirror}/ubuntu:24.04
COPY ferry docker /usr/local/bin/
ENV FERRY_CLUSTER_FOREGROUND=true
ENTRYPOINT ["/usr/local/bin/ferry"]
`);

  // ------------------------------------------------------- as a service
  const state = join('/var/lib', service);
  const [port, clusterPort] = [await freePort('0.0.0.0'), await freePort('0.0.0.0')];
  const given = ['--private-ip', address, '--public-ip', NAT, '--port', port, '--cluster-port', clusterPort].map(String);
  const start = (args = given) => run(builtBinary('ferry-runner'), ['cluster', 'start', '--name', service, ...args], { env: { ...process.env, FERRY_SERVER_IMAGE: server } });
  installed = true;
  let result = start();
  assert.equal(result.status, 0, result.stdout + result.stderr);
  console.log(result.stdout.replace(/setup=\w+/, 'setup=…'));
  assert(result.stdout.includes(`https://${NAT}:${port}`), 'every address is shown');
  const link = result.stdout.match(/https:\S+#setup=\w{64}/)[0];
  const recovery = JSON.parse(await readFile(join(state, 'recovery.json'), 'utf8'));
  assert.match(recovery.master_key, /^[0-9a-f]{64}$/);
  for (const file of ['recovery.json', 'cluster/node.json']) assert.equal((await stat(join(state, file))).mode & 0o777, 0o600, file);
  const shown = await new Promise((done, fail) => {
    const socket = connect({ host: address, port, ca: recovery.ca_certificate }, () => { done(socket.getPeerCertificate()); socket.destroy(); });
    socket.on('error', fail);
  });
  assert(result.stdout.includes(shown.fingerprint256), 'the fingerprint is that of the certificate');
  assert(shown.subjectaltname.includes(NAT) && shown.subjectaltname.includes(address));
  const journal = must('journalctl', '--unit', service, '--no-pager');
  for (const secret of [link.split('#setup=')[1], recovery.master_key, JSON.parse(await readFile(join(state, 'cluster/node.json'), 'utf8')).database_password]) assert(!journal.includes(secret), 'no secret in the log');
  console.log('PASS one command starts Ferry and says how to reach it');

  await until(async()=>{
    const current=container('ferry');
    if(!current.Config.Env.includes('FERRY_CLUSTER_LINK=/run/ferry-database'))return false;
    const response=await new Browser(port,recovery.ca_certificate).send('GET','/api/ready');
    return response.status===200;
  },'registered member deploys the Direct plan',180);
  const { browser: signedIn, workspace, node: own } = await setUp(port, recovery.ca_certificate, link);
  const monitor=await signedIn.ok('GET','/api/platform/monitor/nats');
  assert.equal(monitor.transport,'direct');
  assert.deepEqual(monitor.peers,{});
  const socketMount=container('ferry').Mounts.find(mount=>mount.Destination==='/run/ferry-database');
  assert.equal(socketMount?.RW,false);
  docker('exec','ferry-cluster-ferry','test','-S','/run/ferry-database/link.sock');
  docker('exec','ferry-cluster-ferry','test','-S','/run/ferry-database/peers.sock');
  const chromium=await launchBrowser();
  try{
    const url=`https://${address}:${port}`;
    const context=await chromium.newContext({ignoreHTTPSErrors:true});
    await context.addCookies([...signedIn.cookies].map(([name,value])=>({name,value,url,secure:true})));
    const page=await context.newPage();
    await page.goto(url+'/api/status');
    await page.evaluate(path=>{
      window.terminalOutput='';
      const socket=new WebSocket(path);
      socket.binaryType='arraybuffer';
      socket.onopen=()=>socket.send(new TextEncoder().encode('printf "SINGLE_%s\\n" $((2+3))\r'));
      socket.onmessage=event=>{
        const part=typeof event.data==='string'?event.data:new TextDecoder().decode(event.data);
        window.terminalOutput+=part;
        if(part.includes('\x1b[6n'))socket.send(new TextEncoder().encode('\x1b[1;1R'));
      };
    },`wss://${address}:${port}/api/workspaces/${workspace}/nodes/${own}/terminal-sessions`);
    await page.waitForFunction(()=>window.terminalOutput.includes('SINGLE_5'),{},{timeout:30000});
  }finally{await chromium.close();}
  console.log('PASS single-member Direct monitor and interactive terminal over HTTPS');
  console.log('PASS the setup link creates the administrator, and this machine runs a command');

  const database = container('database');
  assert.equal(database.HostConfig.RestartPolicy.Name, 'no');
  const ask = query => docker('exec', 'ferry-cluster-database', 'psql', '-U', 'postgres', '-d', 'ferry', '-Atc', query);
  assert.deepEqual(['data_checksums', 'wal_level', 'restart_after_crash'].map(name => ask(`show ${name}`)), ['on', 'replica', 'off']);
  assert(Number(ask('show max_wal_senders')) >= 3 && Number(ask('show max_replication_slots')) >= 3);
  assert.equal(ask("select rolsuper from pg_roles where rolname = 'ferry'"), 'f');
  const [ip] = Object.values(database.NetworkSettings.Networks).map(network => network.IPAddress);
  assert.notEqual(run('docker', ['exec', 'ferry-cluster-ferry', 'timeout', '5', 'bash', '-c', `</dev/tcp/${ip}/5432`]).status, 0, 'the server has no other way to the database');
  assert.deepEqual([database, container('ferry')].map(found => Object.keys(found.NetworkSettings.Ports || {}).filter(name => found.NetworkSettings.Ports[name])), [[], []], 'no port is published');
  console.log('PASS the database is ready for replicas and only reachable through the proxy');

  const before = ['ferry', 'database'].map(name => container(name).Id);
  result = start();
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert(!result.stdout.includes('#setup='), 'nothing left to set up');
  result = start([...given, '--domain', 'ops.example.com']);
  assert.notEqual(result.status, 0);
  assert.deepEqual(['ferry', 'database'].map(name => container(name).Id), before);
  console.log('PASS the same command again changes nothing, another one is refused');

  docker('kill', 'ferry-cluster-database');
  await until(() => container('database').State.Running, 'the database is started again', 60);
  await until(() => login(port, recovery.ca_certificate), 'Ferry works again', 120);
  must('systemctl', 'restart', 'docker');
  must('systemctl', 'restart', service);
  const browser = await until(() => login(port, recovery.ca_certificate), 'everything returns', 240);
  assert.equal((await browser.ok('GET', '/api/me')).workspaces[0].id, workspace);
  await until(async () => (await browser.ok('GET', `/api/workspaces/${workspace}/nodes`)).items[0].state === 'online', 'the host is back', 90);
  await command(browser, workspace, own);
  assert.deepEqual(['ferry', 'database'].map(name => container(name).Id), before, 'the same containers with the same data');
  console.log('PASS Docker and the service restart, and everything returns');

  must('systemctl', 'stop', service);
  docker('rm', '--force', 'ferry-cluster-database');
  docker('volume', 'rm', DATABASE);
  must('systemctl', 'start', service);
  await until(() => {
    const { stdout } = run(builtBinary('ferry-runner'), ['cluster', 'status', '--name', service]);
    const { node } = JSON.parse(stdout);
    return node.database.state === 'refused' && node.database.reason.includes(DATABASE);
  }, 'the missing volume is reported', 60);
  result = start();
  assert.notEqual(result.status, 0);
  assert((result.stdout + result.stderr).includes(DATABASE));
  assert(!volumeExists(DATABASE), 'no empty volume takes its place');
  console.log('PASS a lost database volume is reported and not replaced');

  must(builtBinary('ferry-runner'), 'service', 'uninstall', '--name', service);
  installed = false;
  await rm(state, { recursive: true, force: true });
  result = start();
  assert.notEqual(result.status, 0, 'data of a cluster nobody here knows');
  assert((result.stdout + result.stderr).includes(DATA) || (result.stdout + result.stderr).includes('ferry-cluster-ferry'));
  console.log('PASS leftovers of another cluster are refused');
  clean();
  await rm(state, { recursive: true, force: true });

  // ----------------------------------------------------- as a container
  const program = `ferry-node-${suffix}`;
  contained = program;
  docker('run', '--detach', '--name', program, '--network', 'host', '--restart', 'unless-stopped',
    '--volume', '/var/run/docker.sock:/var/run/docker.sock', '--volume', `${state}:${state}`, '--env', `FERRY_SERVER_IMAGE=${server}`,
    node, 'cluster', 'start', '--name', service, ...given);
  const secret = await until(async () => existsSync(join(state, 'setup-link')) && (await readFile(join(state, 'setup-link'), 'utf8')).trim(), 'the container is ready', 600);
  assert(!run('docker', ['logs', program]).stdout.includes('#setup='), 'the link is not in the container log');
  const ca = JSON.parse(await readFile(join(state, 'recovery.json'), 'utf8')).ca_certificate;
  const second = await setUp(port, ca, secret);
  docker('restart', program);
  await until(async () => command(await login(port, ca), second.workspace, second.node).then(() => true), 'the container returns', 180);
  console.log('PASS the same program works as a container');
} catch (error) {
  failed = true;
  for (const [title, command, ...args] of [['service', 'journalctl', '--unit', service, '--no-pager', '--lines', '80'], ['server', 'docker', 'logs', '--tail', '60', 'ferry-cluster-ferry'], ['database', 'docker', 'logs', '--tail', '40', 'ferry-cluster-database'], ...(contained ? [['container', 'docker', 'logs', '--tail', '60', contained]] : [])]) {
    const { stdout, stderr } = run(command, args);
    console.error(`--- ${title}\n${(stdout + stderr).replace(/setup=\w+/g, 'setup=…')}`);
  }
  throw error;
} finally {
  if (installed) run(builtBinary('ferry-runner'), ['service', 'uninstall', '--name', service]);
  if (contained) run('docker', ['rm', '--force', contained]);
  clean();
  run('docker', ['rm', '--force', '--volumes', registry]);
  if (failed) console.error('Node state kept in', join('/var/lib', service));
  else await rm(join('/var/lib', service), { recursive: true, force: true });
  await rm(work, { recursive: true, force: true });
}
