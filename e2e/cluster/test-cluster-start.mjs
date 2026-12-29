/**
 * One command makes an empty machine a Ferry of its own: as a system service
 * and as a container, the printed setup link creates the administrator, the
 * machine appears as a host that runs commands, everything returns after
 * Docker and the service restart, and a database volume that has gone is
 * reported instead of being replaced. The container launcher keeps its pinned
 * worker across image changes, rejects a failed activation while PostgreSQL is
 * stopped, and retains paused and left states across Docker and Compose.
 * The web entry redirects HTTP, keeps its certificate through a failed upload,
 * and obtains a new one over HTTP-01 from a local ACME fixture.
 *
 * Needs Linux with systemd, Docker, openssl and root, and the built ferry-server and
 * ferry-runner. It restarts the Docker service, so run it on a machine for
 * tests. The images are built around these programs and served locally.
 */
import { builtBinary, freePort, launchBrowser } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, createHmac, randomBytes, X509Certificate } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createServer as createHttpsServer, request as httpsRequest } from 'node:https';
import { createServer as createHttpServer, request as httpRequest } from 'node:http';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { connect } from 'node:tls';
import { fileURLToPath } from 'node:url';

assert.equal(process.platform, 'linux', 'cluster hosts are Linux');
assert.equal(process.getuid(), 0, 'run as root, e.g. sudo env "PATH=$PATH" node e2e/cluster/test-cluster-start.mjs');

const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
const suffix = randomBytes(4).toString('hex');
const service = `ferry-cluster-test-${suffix}`;
const work = await mkdtemp(join(tmpdir(), 'cluster-start-'));
const serviceOverride = `/run/systemd/system/${service}.service.d`;
const sleep = ms => new Promise(done => setTimeout(done, ms));
const until = async (check, label, seconds) => {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(500)) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
  }
  throw new Error(`Timeout: ${label}; ${last?.message || ''}`);
};
const run = (command, args, options = {}) => spawnSync(command, args, {
  encoding: 'utf8', maxBuffer: 1 << 26, windowsHide: true, ...options,
});
const checked = (command, args, options) => {
  const result = run(command, args, options);
  assert.equal(result.status, 0, `${command} ${args.join(' ')}: ${result.error?.message || result.stderr || result.stdout}`);
  return result.stdout.trim();
};
const must = (command, ...args) => checked(command, args);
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
const domainName = 'cluster.example';
const issuedDomain = 'issued.example';
const domainApi = '/api/platform/domain-certificate';

const plainHttp = (path, host) => new Promise((done, fail) => {
  const request = httpRequest({host: address, port: 80, path, headers: {host}, agent: false, timeout: 5000}, response => {
    let body = '';
    response.setEncoding('utf8');
    response.on('data', part => { body += part; });
    response.on('end', () => done({status: response.statusCode, location: response.headers.location, body}));
  });
  request.on('error', fail);
  request.on('timeout', () => request.destroy(new Error('HTTP entry did not answer')));
  request.end();
});

const tlsLeaf = (port, servername, ca) => new Promise((done, fail) => {
  const socket = connect({host: address, port, servername, ca}, () => {
    done(socket.getPeerCertificate().fingerprint256);
    socket.destroy();
  });
  socket.on('error', fail);
  socket.setTimeout(5000, () => socket.destroy(new Error('HTTPS entry did not answer')));
});

/** One browser: cookies, the cluster's own CA and the header every page sends. */
class Browser {
  constructor(port, ca) { Object.assign(this, { port, ca, cookies: new Map() }); }
  async send(method, path, body, headers = {}) {
    const data = body === undefined ? undefined : JSON.stringify(body);
    return new Promise((done, fail) => {
      const request = httpsRequest({
        host: address, port: this.port, ca: this.ca, method, path, agent: false, timeout: 60000,
        headers: { 'x-ferry-request': '1', 'accept-language': 'en-US', ...(data ? { 'content-type': 'application/json', 'content-length': Buffer.byteLength(data) } : {}), cookie: [...this.cookies].map(pair => pair.join('=')).join('; '), ...headers },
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
      request.on('upgrade', (response, socket) => {
        socket.destroy();
        done({ status: response.statusCode, text: '' });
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
const waitForDirectPlan = (port, ca) => until(async () => {
  const current = container('ferry');
  if (!current.Config.Env.includes('FERRY_CLUSTER_LINK=/run/ferry-database')) return false;
  const response = await new Browser(port, ca).send('GET', '/api/ready');
  return response.status === 200;
}, 'registered member deploys the Direct plan', 180);

const person = { name: 'Admin', email: `admin-${suffix}@example.com`, password: `pw-${suffix}-Long` };
const login = async (port, ca, password = person.password) => {
  const browser = new Browser(port, ca);
  await browser.ok('POST', '/api/sessions', { email: person.email, password });
  assert.equal((await browser.ok('GET', '/api/me')).user.email, person.email);
  return browser;
};
const otp = secret => {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  const bits = [...secret].map(char => alphabet.indexOf(char).toString(2).padStart(5, '0')).join('');
  const key = Buffer.from(bits.match(/.{8}/g).map(byte => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000)));
  const hash = createHmac('sha1', key).update(counter).digest();
  return String((hash.readUInt32BE(hash.at(-1) & 15) & 0x7fffffff) % 1000000).padStart(6, '0');
};
const keyMount = (env, path) => {
  const { Config, Mounts } = container('ferry');
  assert(Config.Env.includes(`${env}_FILE=${path}`));
  assert(!Config.Env.some(value => value.startsWith(`${env}=`)), `${env} is not passed in Config.Env`);
  assert.equal(Mounts.find(mount => mount.Destination === path)?.RW, false, `${path} is mounted read-only`);
  assert.equal(docker('exec', 'ferry-cluster-ferry', 'stat', '-c', '%a %u:%g', path), '600 10001:10001');
  docker('exec', 'ferry-cluster-ferry', 'test', '-r', path);
};
const command = async (browser, workspace, node, hostname = must('hostname')) => {
  const result = await browser.ok('POST', `/api/workspaces/${workspace}/nodes/${node}/commands`, { command: 'echo "ran on $(hostname)"', timeout_seconds: 30 });
  assert(JSON.stringify(result).includes(`ran on ${hostname}`));
};
const pipelineProbe = (name, target, command, targetKind = 'host') => ({
  name, definition_format: 'github-actions',
  definition: JSON.stringify({ on: { workflow_dispatch: {} }, jobs: { probe: {
    'runs-on': 'self-hosted', steps: [{ run: command, shell: 'bash' }],
  } } }),
  executor_bindings: [{ job_id: 'probe', target_kind: targetKind, target_ref: target, image: 'host' }],
});
const machineAction = async (browser, machine, action, operation, body) => {
  const { proof } = await browser.ok('POST', '/api/platform/reauth', {
    operation, target_id: machine.id, password: person.password,
  });
  return browser.ok('POST', `/api/platform/machines/${machine.id}/${action}`, body, { 'x-ferry-reauth': proof });
};

/** From the printed link to a first command on this machine. */
const setUp = async (port, ca, link, hostname = must('hostname')) => {
  assert(link.startsWith(`https://${address}:${port}/#setup=`), link);
  const browser = new Browser(port, ca);
  assert.match(await browser.ok('GET', '/'), /<div id="root">/);
  const setup = await browser.ok('GET', '/api/setup');
  assert.equal(setup.required, true);
  assert.equal(setup.cluster_setup, true);
  assert.equal((await browser.send('POST', '/api/setup', { ...person, token: 'f'.repeat(64) })).status, 403);
  await browser.ok('POST', '/api/setup', { ...person, token: link.split('#setup=')[1] }, { 'x-forwarded-for': '198.51.100.7' });
  assert.equal(browser.secure, true, 'the session cookie is only sent over HTTPS');
  assert.equal((await browser.send('POST', '/api/setup', { ...person, token: link.split('#setup=')[1] })).status, 409);
  const logins = JSON.stringify(await browser.ok('GET', '/api/profile/logins'));
  assert(logins.includes(address) && !logins.includes('198.51.100.7'), `the client's own address is recorded: ${logins}`);
  const workspace = (await browser.ok('POST', '/api/workspaces', { name: 'First', slug: `first-${suffix}` })).id;
  const root = `/api/workspaces/${workspace}`;
  const { items: [machine] } = await browser.ok('GET', '/api/platform/machines');
  assert.equal(machine.share, null);
  assert.deepEqual((await browser.ok('GET', `${root}/nodes`)).items, []);
  assert.equal((await browser.send('GET', `${root}/nodes/${machine.id}/terminal-sessions`, undefined, {
    connection: 'Upgrade', upgrade: 'websocket',
    'sec-websocket-version': '13', 'sec-websocket-key': 'dGhlIHNhbXBsZSBub25jZQ==',
  })).status, 404);
  assert.equal((await browser.send('POST', `${root}/nodes/${machine.id}/commands`,
    { command: 'hostname', timeout_seconds: 10 })).status, 404);
  const { token } = await browser.ok('POST', '/api/profile/tokens', { name: 'Ownership check', workspace_id: workspace });
  const apiToken = { cookie: '', authorization: `Bearer ${token}` };
  assert.equal((await browser.send('POST', `${root}/nodes/${machine.id}/commands`,
    { command: 'hostname', timeout_seconds: 10 }, apiToken)).status, 404);
  const pipelineBody = host => pipelineProbe('Ownership probe', host, 'hostname');
  const pipeline = await browser.send('POST', `${root}/pipelines`, pipelineBody(machine.id));
  assert(pipeline.status >= 400, 'an unshared machine cannot be a pipeline target');
  const shared = await machineAction(browser, machine, 'share', 'share_machine', {
    workspace_id: workspace, confirm_name: machine.name,
  });
  const node = await until(async () => {
    const { items } = await browser.ok('GET', `/api/workspaces/${workspace}/nodes`);
    assert.equal(items.length, 1);
    return items[0].state === 'online' && items[0];
  }, 'this machine appears as a host', 90);
  assert.equal(node.name, hostname);
  assert.equal(node.id, shared.host_id);
  assert.equal((await browser.send('POST', `${root}/nodes/${node.id}/commands`,
    { command: 'hostname', timeout_seconds: 10 }, apiToken)).status, 403);
  const sharedPipeline = await browser.ok('POST', `${root}/pipelines`, pipelineBody(node.id));
  assert.equal((await browser.send('POST', `${root}/pipelines/${sharedPipeline.id}/runs`, {}, apiToken)).status, 403);
  await command(browser, workspace, node.id, hostname);
  return { browser, workspace, node: node.id, machine };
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

let registryPort, installed = false, contained = false, compose, acmeServer, gitServer, failed = false;
try {
  for (const name of ['ferry', 'database']) assert.notEqual(run('docker', ['container', 'inspect', `ferry-cluster-${name}`]).status, 0, 'this computer already is a cluster host');
  for (const name of [DATABASE, DATA]) assert(!volumeExists(name), `volume ${name} exists`);
  registryPort = await freePort('0.0.0.0');
  docker('run', '--detach', '--restart', 'always', '--name', registry, '--publish', `127.0.0.1:${registryPort}:5000`, `${mirror}/registry:2`);
  const openssl = (...args) => checked('openssl', args, {cwd: work});
  openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=E2E Test Authority',
    '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign',
    '-keyout', 'web-ca.key', '-out', 'web-ca.pem');
  const testRoot = [join(work, 'web-ca.pem'), 'web-ca.pem'];
  openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes', '-subj', `/CN=${domainName}`, '-keyout', 'web.key', '-out', 'web.csr');
  await writeFile(join(work, 'web.ext'), `subjectAltName=DNS:${domainName},IP:${address}\nextendedKeyUsage=serverAuth\n`);
  openssl('x509', '-req', '-in', 'web.csr', '-CA', 'web-ca.pem', '-CAkey', 'web-ca.key', '-CAcreateserial',
    '-days', '1', '-extfile', 'web.ext', '-out', 'web.pem');
  const webRoot = await readFile(testRoot[0], 'utf8');
  const webLeaf = await readFile(join(work, 'web.pem'), 'utf8');
  const webFingerprint = new X509Certificate(webLeaf).fingerprint256;
  const acmeToken = randomBytes(24).toString('base64url');
  let acmeBase, thumbprint, challengeVerified, issuedPem, acmeFailure;
  const nonces = new Set();
  const acmeReply = async (request, response) => {
    const path = request.url;
    const endpoint = route => acmeBase + route;
    const json = (body, status = 200, location) => {
      if (location) response.setHeader('location', endpoint(location));
      response.writeHead(status, {'content-type': 'application/json'});
      response.end(JSON.stringify(body));
    };
    if (request.method === 'GET' && path === '/directory') {
      return json({newNonce: endpoint('/nonce'), newAccount: endpoint('/account'), newOrder: endpoint('/order')});
    }
    if (request.method === 'HEAD' && path === '/nonce') {
      const nonce = randomBytes(24).toString('base64url');
      nonces.add(nonce);
      response.writeHead(204, {'replay-nonce': nonce});
      return response.end();
    }
    assert.equal(request.method, 'POST');
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const {protected: encoded, payload} = JSON.parse(Buffer.concat(chunks));
    const header = JSON.parse(Buffer.from(encoded, 'base64url'));
    const input = payload ? JSON.parse(Buffer.from(payload, 'base64url')) : null;
    assert.equal(header.url, endpoint(path));
    assert(nonces.delete(header.nonce), 'each request uses a fresh nonce');
    if (path === '/account') {
      assert.equal(input.termsOfServiceAgreed, true);
      const {crv, kty, x, y} = header.jwk;
      thumbprint = createHash('sha256').update(JSON.stringify({crv, kty, x, y})).digest('base64url');
      return json({}, 201, '/account/1');
    }
    assert.equal(header.kid, endpoint('/account/1'));
    switch (path) {
      case '/order':
        assert.deepEqual(input.identifiers, [{type: 'dns', value: issuedDomain}]);
        return json({status: 'pending', authorizations: [endpoint('/authorization')]}, 201, '/order/1');
      case '/authorization':
        return json({status: 'pending', identifier: {type: 'dns', value: issuedDomain},
          challenges: [{type: 'http-01', url: endpoint('/challenge'), token: acmeToken}]});
      case '/challenge': {
        const proof = await plainHttp(`/.well-known/acme-challenge/${acmeToken}`, issuedDomain);
        assert.equal(proof.status, 200);
        assert.equal(proof.body, `${acmeToken}.${thumbprint}`);
        challengeVerified = true;
        return json({status: 'valid'});
      }
      case '/order/1':
        assert(challengeVerified);
        return json({status: 'ready', finalize: endpoint('/finalize')});
      case '/finalize':
        await writeFile(join(work, 'issued.csr'), Buffer.from(input.csr, 'base64url'));
        await writeFile(join(work, 'issued.ext'), `subjectAltName=DNS:${issuedDomain}\nextendedKeyUsage=serverAuth\n`);
        openssl('x509', '-req', '-inform', 'DER', '-in', 'issued.csr', '-CA', 'web-ca.pem', '-CAkey', 'web-ca.key',
          '-CAserial', 'web-ca.srl', '-days', '1', '-extfile', 'issued.ext', '-out', 'issued.pem');
        issuedPem = await readFile(join(work, 'issued.pem'), 'utf8');
        return json({status: 'valid', certificate: endpoint('/certificate')});
      case '/certificate':
        assert(issuedPem);
        response.writeHead(200, {'content-type': 'application/pem-certificate-chain'});
        return response.end(issuedPem);
      default:
        return json({type: 'urn:ietf:params:acme:error:malformed'}, 404);
    }
  };
  acmeServer = createHttpsServer({key: await readFile(join(work, 'web.key')), cert: webLeaf}, (request, response) => {
    acmeReply(request, response).catch(error => {
      acmeFailure = error;
      response.writeHead(500);
      response.end();
    });
  });
  await new Promise((done, fail) => acmeServer.once('error', fail).listen(0, address, done));
  acmeBase = `https://${address}:${acmeServer.address().port}`;
  const acmeDirectory = `${acmeBase}/directory`;
  // The published images' contracts, around the programs just built here.
  const serverBinary = builtBinary('ferry-server');
  const worker = `actions-worker-linux-${process.arch === 'arm64' ? 'arm64' : 'amd64'}`;
  const workerDirectory = process.env.ACTIONS_WORKER_DIR || join(dirname(serverBinary), 'actions-workers');
  const server = await build('server', [
    [serverBinary, 'ferry-server'],
    [join(workerDirectory, worker), worker],
    testRoot,
  ], `FROM ${mirror}/ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
COPY --chmod=0755 ${worker} /usr/local/bin/actions-workers/${worker}
COPY web-ca.pem /usr/local/share/web-ca.pem
ENV SSL_CERT_FILE=/usr/local/share/web-ca.pem
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/ferry-server"]
`);
  await until(() => run('docker', ['push', '--quiet', server]).status === 0, 'the image is pushed', 60);
  const nodeFiles = [[builtBinary('ferry-runner'), 'ferry'], [must('sh', '-c', 'command -v docker'), 'docker'], testRoot];
  const nodeDockerfile = `FROM ${mirror}/ubuntu:24.04
COPY ferry docker /usr/local/bin/
COPY web-ca.pem /usr/local/share/web-ca.pem
ENV SSL_CERT_FILE=/usr/local/share/web-ca.pem
ENV FERRY_SERVER_IMAGE=${server}
ENTRYPOINT ["/usr/local/bin/ferry", "node-container"]
`;
  const node = await build('node', nodeFiles, nodeDockerfile);
  const dockerShim = join(work, 'docker-shim');
  await writeFile(dockerShim, `#!/bin/sh
if [ "$1" = start ] && [ "$2" = ferry-cluster-database ] && [ -f "$FERRY_TEST_HOLD_DATABASE" ]; then
  echo 'PostgreSQL is held stopped for the launcher rollback test' >&2
  exit 1
fi
exec /usr/local/bin/docker-real "$@"
`);
  const alternateNode = await build('node-alternate', [...nodeFiles, [dockerShim, 'docker-shim']], `${nodeDockerfile}
RUN mv /usr/local/bin/docker /usr/local/bin/docker-real && printf 'alternate node image' >> /usr/local/bin/ferry
COPY --chmod=0755 docker-shim /usr/local/bin/docker
`);

  // ------------------------------------------------------- as a service
  const state = join('/var/lib', service);
  const fixtureBin = join(work, 'bin');
  await mkdir(fixtureBin);
  await writeFile(join(fixtureBin, 'codex'), `#!/bin/sh
case "$1" in
  --version) echo 'codex-cli 0.0.0-revocation-probe';;
  login) echo 'Logged in using a stand-in';;
  --help) exit 0;;
  app-server) exec sh '${work}/agent-probe';;
  *) exit 2;;
esac
`, { mode: 0o755 });
  await writeFile(join(fixtureBin, 'docker'), `#!/bin/sh
if [ -f '${work}/deployment-project' ]; then
  read -r project < '${work}/deployment-project'
  case " $* " in
    *" --project-name $project "*' up -d '*) exec sh '${work}/deployment-probe';;
  esac
fi
exec '${must('sh', '-c', 'command -v docker')}' "$@"
`, { mode: 0o755 });
  await mkdir(serviceOverride, { recursive: true });
  await writeFile(join(serviceOverride, 'probe.conf'),
    `[Service]\nEnvironment="PATH=${fixtureBin}:${process.env.PATH}"\n`);
  const [port, clusterPort] = [await freePort('0.0.0.0'), await freePort('0.0.0.0')];
  const given = ['--private-ip', address, '--public-ip', NAT, '--port', port, '--cluster-port', clusterPort].map(String);
  const start = (args = given) => run(builtBinary('ferry-runner'), ['cluster', 'start', '--name', service, ...args], { env: { ...process.env, FERRY_SERVER_IMAGE: server } });
  installed = true;
  let result = start();
  assert.equal(result.status, 0, result.stdout + result.stderr);
  console.log(result.stdout.replace(/setup=\w+/, 'setup=…'));
  assert(result.stdout.includes(`https://${NAT}:${port}`), 'every address is shown');
  const link = result.stdout.match(/https:\S+#setup=\w{64}/)[0];
  assert(result.stdout.includes('ferry cluster recovery-file export'));
  assert(!existsSync(join(state, 'recovery.json')), 'installation does not write a recovery file');
  const enrollment = JSON.parse(await readFile(join(state, 'cluster/node.json'), 'utf8'));
  const caCertificate = enrollment.certificates.ca;
  assert.match(enrollment.master_key, /^[0-9a-f]{64}$/);
  assert.equal((await stat(join(state, 'cluster/node.json'))).mode & 0o777, 0o600);
  const shown = await new Promise((done, fail) => {
    const socket = connect({ host: address, port, ca: caCertificate }, () => { done(socket.getPeerCertificate()); socket.destroy(); });
    socket.on('error', fail);
  });
  assert(result.stdout.includes(shown.fingerprint256), 'the fingerprint is that of the certificate');
  assert(shown.subjectaltname.includes(NAT) && shown.subjectaltname.includes(address));
  const journal = must('journalctl', '--unit', service, '--no-pager');
  for (const secret of [link.split('#setup=')[1], enrollment.master_key, enrollment.database_password]) assert(!journal.includes(secret), 'no secret in the log');
  console.log('PASS one command starts Ferry and says how to reach it');

  await waitForDirectPlan(port, caCertificate);
  keyMount('FERRY_MASTER_KEY', '/etc/ferry/master.key');
  console.log('PASS the server reads a private mounted Vault key without a key environment variable');
  const { browser: signedIn, workspace, node: own, machine } = await setUp(port, caCertificate, link);
  let replacementHost = own;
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
      window.terminalClosed=false;
      const socket=new WebSocket(path);
      socket.onclose=()=>{window.terminalClosed=true;};
      socket.binaryType='arraybuffer';
      socket.onopen=()=>socket.send(new TextEncoder().encode('printf "SINGLE_%s\\n" $((2+3))\r'));
      socket.onmessage=event=>{
        const part=typeof event.data==='string'?event.data:new TextDecoder().decode(event.data);
        window.terminalOutput+=part;
        if(part.includes('\x1b[6n'))socket.send(new TextEncoder().encode('\x1b[1;1R'));
      };
    },`wss://${address}:${port}/api/workspaces/${workspace}/nodes/${own}/terminal-sessions`);
    await page.waitForFunction(()=>window.terminalOutput.includes('SINGLE_5'),{},{timeout:30000});
    await machineAction(signedIn, machine, 'unshare', 'unshare_machine', { confirm: true });
    await page.waitForFunction(()=>window.terminalClosed,{},{timeout:5000});
    const share = await machineAction(signedIn, machine, 'share', 'share_machine', {
      workspace_id: workspace, confirm_name: machine.name,
    });
    await until(async () => (await signedIn.ok('GET', `/api/workspaces/${workspace}/nodes`)).items
      .some(node => node.id === share.host_id && node.state === 'online'), 'the explicitly reshared host is online', 90);
    replacementHost = share.host_id;
  }finally{await chromium.close();}
  console.log('PASS single-member Direct monitor and interactive terminal over HTTPS');
  console.log('PASS the setup link creates the administrator, and this machine runs a command');

  const root = `/api/workspaces/${workspace}`;
  const group = await signedIn.ok('POST', `${root}/node-groups`, { name: 'Machine revocation probes' });
  const revokeRunning = async (kind, start, finalState, reason, containerProbe) => {
    const host = await signedIn.ok('GET', `${root}/nodes/${replacementHost}`);
    await signedIn.ok('PATCH', `${root}/nodes/${host.id}`, {
      name: host.name, version: host.version, connection: 'runner', group_id: group.id,
    });
    const pidFile = join(work, `${kind}-pid`);
    const script = `echo $$ > '${pidFile}'; exec sleep 90`;
    const path = await start(script);
    const stillRunning = containerProbe ? await containerProbe(path) : await until(async () => {
      const pid = Number(await readFile(pidFile, 'utf8'));
      return Number.isSafeInteger(pid) && pid > 1 && (() => existsSync(`/proc/${pid}`));
    }, `${kind} started a real Runner process`, 60);
    const deadline = Date.now() + 5000;
    await machineAction(signedIn, machine, 'unshare', 'unshare_machine', { confirm: true });
    let ended = false;
    while (Date.now() < deadline) {
      const row = await signedIn.ok('GET', path);
      ended = (!finalState || row.state === finalState) && !stillRunning() && await reason(path, row);
      if (ended) break;
      await sleep(75);
    }
    assert(ended && Date.now() <= deadline, `${kind} stopped and settled with a reason within five seconds`);
    const share = await machineAction(signedIn, machine, 'share', 'share_machine', {
      workspace_id: workspace, confirm_name: machine.name,
    });
    await until(async () => (await signedIn.ok('GET', `${root}/nodes`)).items
      .some(host => host.id === share.host_id && host.state === 'online'), 'reshared machine reconnects', 90);
    replacementHost = share.host_id;
  };
  const revokedText = 'Permission to use the machine was revoked.';
  const revokedPipeline = async path => {
    const { items } = await signedIn.ok('GET', `${path}/logs`);
    return items.some(log => log.chunk.includes(revokedText));
  };
  await revokeRunning('pipeline', async script => {
    const pipeline = await signedIn.ok('POST', `${root}/pipelines`,
      pipelineProbe('Running ownership probe', group.id, script, 'host-group'));
    const run = await signedIn.ok('POST', `${root}/pipelines/${pipeline.id}/runs`, {});
    return `${root}/pipeline-runs/${run.id}`;
  }, 'cancelled', revokedPipeline);
  await revokeRunning('container pipeline', async () => {
    const spec = pipelineProbe('Container ownership probe', group.id, 'echo runner-container-active; exec sleep 90', 'host-group');
    spec.executor_bindings[0].image = container('database').Config.Image;
    const pipeline = await signedIn.ok('POST', `${root}/pipelines`, spec);
    const run = await signedIn.ok('POST', `${root}/pipelines/${pipeline.id}/runs`, {});
    return `${root}/pipeline-runs/${run.id}`;
  }, 'cancelled', revokedPipeline, path => until(async () => {
    const { items } = await signedIn.ok('GET', `${path}/logs`);
    if (!items.some(log => log.chunk.includes('runner-container-active'))) return false;
    const id = docker('ps', '-q', '--filter', 'label=io.ferry.runner-execution');
    assert.match(id, /^[0-9a-f]+$/);
    return () => run('docker', ['container', 'inspect', id]).status === 0;
  }, 'the Actions container is running', 60));
  await revokeRunning('workflow', async script => {
    const definition = {
      engine: 'ferry-graph', schema: 1, settings: { timezone: 'UTC' },
      nodes: [
        { id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1,
          params: { input_schema: { type: 'object' } }, position: [0, 0] },
        { id: 'command', name: 'Command', type: 'host.command', type_version: 1,
          settings: { runtime: 'host', target_kind: 'host_group', target_ref: group.id },
          params: { shell: 'sh', command: script, input_env: {}, input_assets: {} }, position: [300, 0] },
      ],
      connections: [{ from: { node: 'start', port: 'main', index: 0 }, to: { node: 'command', port: 'main', index: 0 } }],
    };
    const created = await signedIn.ok('POST', `${root}/workflows`, {
      name: 'Running ownership probe', definition: JSON.stringify(definition),
    });
    const run = await signedIn.ok('POST', `${root}/workflows/${created.id}/executions`, {
      mode: 'manual', revision: 'draft', version: created.version, entry_node_id: 'start', inputs: {},
    });
    return `${root}/workflow-executions/${run.id}`;
  }, 'failed', async (_, row) => row.end_reason === 'permission_revoked');
  await revokeRunning('cron', async script => {
    const job = await signedIn.ok('POST', `${root}/cron-jobs`, {
      name: 'Running ownership probe', scope: 'host', schedule: '0 0 1 1 *',
      timezone: 'UTC', enabled: false, action: 'command', target_kind: 'host-group',
      target_ref: group.id, command: script, max_retries: 0,
    });
    const run = await signedIn.ok('POST', `${root}/cron-jobs/${job.id}/runs`, {});
    return `${root}/cron-runs/${run.id}`;
  }, 'needs-review', async (_, row) => row.output.includes(revokedText));
  await revokeRunning('deployment', async script => {
    const deployment = await signedIn.ok('POST', `${root}/deployments`, {
      name: 'Running ownership probe', mode: 'compose', target_kind: 'host-group',
      target_ref: group.id, workdir: join(work, 'deployment'),
      manifest: JSON.stringify({ apiVersion: 'ferry/v1', kind: 'Application',
        metadata: { name: 'probe' }, services: [{ name: 'probe', image: container('database').Config.Image }] }),
    });
    await writeFile(join(work, 'deployment-probe'), script);
    await writeFile(join(work, 'deployment-project'), `deployment-${workspace}-${deployment.id}\n`);
    const path = `${root}/deployments/${deployment.id}`;
    const { version, expected_hash, preview_token, target_hashes } = await signedIn.ok('POST', `${path}/previews`, {});
    const revision = await signedIn.ok('POST', `${path}/executions`, {
      version, expected_hash, preview_token, target_hashes,
    });
    return `${root}/deployment-revisions/${revision.id}`;
  }, 'needs-review', async (_, row) => row.output.includes('Execution permission was revoked'));

  // Use an explicit user turn for the revocation probe.
  const conversationSettings = await signedIn.ok('GET', '/api/platform/settings/1');
  await signedIn.ok('PATCH', '/api/platform/settings/1', {
    version: conversationSettings.version,
    registration_enabled: conversationSettings.registration_enabled,
    conversation_introduction_enabled: false,
  });
  const { user } = await signedIn.ok('GET', '/api/me');
  const agentProbe = async script => {
    await writeFile(join(work, 'agent-probe'), script);
    const profile = await signedIn.ok('POST', `${root}/ai-models`, {
      name: `Stand-in CLI ${replacementHost}`, kind: 'cli', runtime: 'codex', models: ['stand-in'],
      default_model: 'stand-in', hosts: [replacementHost], state: 'enabled',
    });
    const agent = await signedIn.ok('POST', `${root}/ai-agents`, {
      name: `Stand-in ${replacementHost}`, model_profile_id: profile.id, runtime: 'codex', model: '',
      host_id: replacementHost, owner_id: user.id, cwd: work, permission: 'on_request',
      visibility: 'workspace', state: 'enabled',
    });
    const { status } = await signedIn.ok('POST', `${root}/ai-agents/${agent.id}/probes`, {});
    assert.equal(status.version, 'codex-cli 0.0.0-revocation-probe');
    return agent.id;
  };
  const cancelledTurn = room => room.turns.some(turn => turn.state === 'cancelled' && turn.error?.includes(revokedText));
  await revokeRunning('conversation', async script => {
    const room = await signedIn.ok('POST', `${root}/conversations`, {
      agent_id: await agentProbe(script), title: 'Running ownership probe',
    });
    const path = `${root}/conversations/${room.id}`;
    await signedIn.ok('POST', `${path}/turns`, { prompt: 'Wait for share revocation.', client_id: 'revocation-probe' });
    return path;
  }, undefined, async (_, row) => cancelledTurn(row));
  await revokeRunning('work-item', async script => {
    const item = await signedIn.ok('POST', `${root}/work-items`, {
      kind: 'task', title: 'Running ownership probe', assignee_kind: 'agent', assignee_id: await agentProbe(script),
    });
    const path = `${root}/work-items/${item.id}`;
    await signedIn.ok('POST', `${path}/execute`, {});
    return path;
  }, undefined, async (_, row) => row.blocked?.kind === 'stopped' &&
    cancelledTurn(await signedIn.ok('GET', `${root}/conversations/${row.conversation_id}`)));
  const gitRepository = join(work, 'revocation-probe.git');
  const gitWorktree = join(work, 'revocation-source');
  must('git', 'init', '--initial-branch=main', gitWorktree);
  must('git', '-C', gitWorktree, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
    'commit', '--allow-empty', '-m', 'Seed revocation probe');
  must('git', 'clone', '--bare', gitWorktree, gitRepository);
  must('git', '--git-dir', gitRepository, 'update-server-info');
  const repositoryPath = '/revocation-probe.git/';
  gitServer = createHttpServer(async (request, response) => {
    const pathname = new URL(request.url, 'http://localhost').pathname;
    const file = pathname.slice(repositoryPath.length);
    if (request.method !== 'GET' || !pathname.startsWith(repositoryPath) ||
        !file.split('/').every(part => /^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$/.test(part))) {
      response.writeHead(404).end();
      return;
    }
    try {
      response.end(await readFile(join(gitRepository, file)));
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((done, fail) => gitServer.once('error', fail).listen(0, address, done));
  const repository = `http://${address}:${gitServer.address().port}${repositoryPath.slice(0, -1)}`;
  const { id: connection } = await signedIn.ok('POST', `${root}/code-connections`, { name: 'Code Insights probe', provider: 'git' });
  const analysis = `${root}/code-connections/${connection}/analysis`;
  await signedIn.ok('PATCH', analysis, { version: 0, config: {
    enabled: true, all_repositories: false, repositories: [repository], full_history: true,
  } });
  const commit = must('git', '-C', gitWorktree, 'rev-parse', 'HEAD').trim();
  await until(async () => {
    const row = await signedIn.ok('GET', analysis);
    const job = row.sources[0]?.job;
    assert(job?.state !== 'failed', `native Code Insights job failed: ${job?.last_error}`);
    return job?.state === 'complete';
  }, 'native Code Insights collects the fixture repository', 60);
  const commits = await signedIn.ok('GET', `${root}/code-contributions/commits?connection_id=${connection}&isMerge=0,1`);
  assert(commits.items.some(item => item.commitHash === commit), 'Code Insights did not report the fixture commit');
  console.log('PASS native Code Insights imports and reports the Git fixture without a Runner pipeline');
  console.log('PASS unsharing stops pipeline, workflow, cron, deployment, conversation and work-item execution within five seconds');

  const database = container('database');
  assert.equal(database.HostConfig.RestartPolicy.Name, 'no');
  const ask = query => docker('exec', 'ferry-cluster-database', 'psql', '-U', 'postgres', '-d', 'ferry', '-Atc', query);
  const role = await signedIn.ok('POST', `${root}/roles`, { name: 'Command operator', permissions: ['hosts.terminal'] });
  const operatorEmail = `operator-${suffix}@example.com`;
  const administrator = (await signedIn.ok('GET', '/api/me')).user.id;
  assert([workspace, role.id, administrator].every(id => /^\d+$/.test(id)));
  ask(`INSERT INTO users (id, email, name, password_hash, is_superadmin, active, version, created_at, updated_at)
    SELECT 17, '${operatorEmail}', 'Command operator', password_hash, 0, 1, 1, 0, 0 FROM users WHERE id = ${administrator};
    INSERT INTO workspace_members (id, workspace_id, user_id, role_id, state, created_at, updated_at, version)
    VALUES (17, ${workspace}, 17, ${role.id}, 'active', 0, 0, 1)`);
  const operator = new Browser(port, caCertificate);
  await operator.ok('POST', '/api/sessions', { email: operatorEmail, password: person.password });
  const commandPath = `${root}/nodes/${replacementHost}/commands`;
  const operatorPid = join(work, 'operator-pid');
  const pendingCommand = operator.send('POST', commandPath, {
    command: `echo $$ > '${operatorPid}'; exec sleep 90`, timeout_seconds: 90,
  });
  const pid = await until(async () => Number(await readFile(operatorPid, 'utf8')) > 1 && Number(await readFile(operatorPid, 'utf8')),
    'the operator command is running', 30);
  const permissionDeadline = Date.now() + 5000;
  await signedIn.ok('PATCH', `${root}/roles/${role.id}`, { name: 'Command operator', permissions: [], version: role.version });
  const refused = await Promise.race([pendingCommand, sleep(Math.max(0, permissionDeadline - Date.now())).then(() => null)]);
  assert.equal(refused?.status, 403, 'permission loss closes the running command within five seconds');
  while (Date.now() < permissionDeadline && existsSync(`/proc/${pid}`)) await sleep(75);
  assert(!existsSync(`/proc/${pid}`), 'the unprivileged command is gone');
  assert.equal((await operator.send('POST', commandPath, { command: 'exit 0', timeout_seconds: 5 })).status, 403);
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
  await until(() => login(port, caCertificate), 'Ferry works again', 120);
  must('systemctl', 'restart', 'docker');
  must('systemctl', 'restart', service);
  const browser = await until(() => login(port, caCertificate), 'everything returns', 240);
  assert.equal((await browser.ok('GET', '/api/me')).workspaces[0].id, workspace);
  await until(async () => {
    const { items } = await browser.ok('GET', `/api/workspaces/${workspace}/nodes`);
    if (!items.some(host => host.id === replacementHost && host.state === 'online')) return false;
    await command(browser, workspace, replacementHost);
    return true;
  }, 'the Runner accepts commands again after Docker and the service restart', 90);
  assert.deepEqual(['ferry', 'database'].map(name => container(name).Id), before, 'the same containers with the same data');
  console.log('PASS Docker and the service restart, and everything returns');

  const settings = await browser.ok('GET', '/api/platform/settings/1');
  await browser.ok('PATCH', '/api/platform/settings/1', {
    version: settings.version,
    registration_enabled: settings.registration_enabled,
    otp_enabled: true,
  });
  const { secret: otpSecret } = await browser.ok('POST', '/api/profile/otp/enrollment', { current_password: person.password });
  await browser.ok('POST', '/api/profile/otp/enrollment/confirm', { code: otp(otpSecret) });
  assert.equal((await browser.ok('GET', '/api/profile/otp')).enabled, true);
  const oldSession = new Browser(port, caCertificate);
  oldSession.cookies = new Map(browser.cookies);
  const recoveredPassword = `new-${suffix}-Password`;
  const passwordFile = join(work, 'recovery-password');
  await writeFile(passwordFile, `${recoveredPassword}\n`, { mode: 0o600 });
  must('systemctl', 'stop', service);
  if (container('ferry').State.Running) docker('stop', 'ferry-cluster-ferry');
  if (!container('database').State.Running) docker('start', 'ferry-cluster-database');
  await until(() => run('docker', ['exec', 'ferry-cluster-database', 'pg_isready', '-U', 'postgres', '-d', 'ferry']).status === 0,
    'PostgreSQL is available for offline recovery', 60);
  must(builtBinary('ferry-runner'), 'cluster', '--name', service, 'recover-admin', person.email, '--password-file', passwordFile);
  assert.equal(container('ferry').State.Running, false, 'administrator recovery runs with the server stopped');
  must('systemctl', 'start', service);
  const recovered = await until(() => login(port, caCertificate, recoveredPassword), 'the recovered administrator signs in', 180);
  assert.equal((await recovered.ok('GET', '/api/profile/otp')).enabled, false);
  assert.equal((await oldSession.send('GET', '/api/me')).status, 401);
  assert.equal((await new Browser(port, caCertificate).send('POST', '/api/sessions', { email: person.email, password: person.password })).status, 401);
  console.log('PASS root recovers the administrator offline, replacing the password and removing the second factor and old sessions');

  const local = async () => JSON.parse(await readFile(join(state, 'cluster/node.json'), 'utf8'));
  const previous = await local();
  const runner = async () => JSON.parse(await readFile(join(state, 'runner.json'), 'utf8'));
  const oldRunner = await runner();
  const storedValues = await Promise.all(['plain', 'secret'].map(async kind => {
    const value = `rotation-${kind}-${suffix}`;
    const { id } = await recovered.ok('POST', `${root}/variables`, { name: `rotation_${kind}`, kind, value });
    assert.match(id, /^\d+$/);
    const ciphertext = () => ask(`SELECT value FROM variables WHERE id = ${id}`);
    return { id, value, ciphertext, before: ciphertext() };
  }));
  const rotate = () => run(builtBinary('ferry-runner'), [
    'cluster', '--name', service, 'rotate-secrets', '--confirm-name', machine.name,
  ]);
  ask(`CREATE FUNCTION refuse_rotation_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN RAISE EXCEPTION 'rotation interruption fixture'; END; $$;
    CREATE TRIGGER refuse_rotation_fixture BEFORE UPDATE OF ca_certificate ON cluster_info
      FOR EACH ROW EXECUTE FUNCTION refuse_rotation_fixture()`);
  try {
    assert.notEqual(rotate().status, 0, 'the server cannot commit the identity step');
  } finally {
    ask('DROP TRIGGER refuse_rotation_fixture ON cluster_info; DROP FUNCTION refuse_rotation_fixture()');
  }
  const rotationJournal = join(state, 'cluster/rotation.json');
  const intent = JSON.parse(await readFile(rotationJournal, 'utf8'));
  assert.equal(intent.step, 'prepared');
  assert.equal(container('ferry').State.Running, false);
  must('systemctl', 'restart', service);
  await until(() => {
    const status = run(builtBinary('ferry-runner'), ['cluster', 'status', '--json', '--name', service]);
    return status.status === 0 && JSON.parse(status.stdout).node;
  }, 'the restarted Runner answers on its local control socket', 60);
  const resumed = rotate();
  assert.equal(resumed.status, 0, resumed.stdout + resumed.stderr);
  const changed = await local();
  assert.equal(changed.master_key, intent.master, 'the interrupted rotation uses the persisted credentials');
  assert.equal(existsSync(rotationJournal), false);
  assert.notEqual(changed.certificates.ca, previous.certificates.ca);
  assert.notEqual(changed.certificates.node, previous.certificates.node);
  assert.notEqual(changed.master_key, previous.master_key);
  assert.notEqual(changed.database_password, previous.database_password);
  assert.notEqual(changed.superuser_password, previous.superuser_password);
  assert.equal(changed.previous_master_keys[0], previous.master_key);
  assert.notEqual((await runner()).key, oldRunner.key);
  await assert.rejects(new Browser(port, caCertificate).send('GET', '/api/ready'));
  keyMount('FERRY_MASTER_KEY', '/etc/ferry/master.key');
  keyMount('FERRY_MASTER_KEY_PREVIOUS', '/etc/ferry/master.previous');
  const rotated = await until(() => login(port, changed.certificates.ca, recoveredPassword),
    'the administrator signs in after rotation', 90);
  for (const { id, value, ciphertext, before } of storedValues) {
    assert.notEqual(ciphertext(), before, 'rotation re-seals the stored variable');
    assert.equal((await rotated.ok('POST', `${root}/variables/${id}/disclosures`)).value, value);
  }
  await until(async () => {
    const { items } = await rotated.ok('GET', `${root}/nodes`);
    if (!items.some(host => host.id === replacementHost && host.state === 'online')) return false;
    await command(rotated, workspace, replacementHost);
    return true;
  }, 'the Runner accepts commands with the rotated key', 90);
  const verificationBrowser = await launchBrowser();
  try {
    const context = await verificationBrowser.newContext({ ignoreHTTPSErrors: true });
    const page = await context.newPage();
    await page.goto(`https://${address}:${port}/api/status`);
    const refusal = await page.evaluate(({ url, runner }) => new Promise((resolve, reject) => {
      const socket = new WebSocket(url);
      const timer = setTimeout(() => { socket.close(); reject(new Error('Runner authentication timed out')); }, 5000);
      socket.onopen = () => socket.send(JSON.stringify({
        version: 1, auth: { type: 'key', host_id: runner.host_id, key: runner.key },
        hostname: 'rotation-probe', os: 'linux', arch: 'x86_64', agent_version: 'fixture',
      }));
      socket.onmessage = event => {
        clearTimeout(timer);
        socket.close();
        resolve(JSON.parse(event.data).type);
      };
      socket.onerror = () => { clearTimeout(timer); reject(new Error('Runner connection failed')); };
    }), { url: `wss://${address}:${port}/api/runners/connect`, runner: oldRunner });
    assert.equal(refusal, 'rejected');
  } finally {
    await verificationBrowser.close();
  }
  console.log('PASS rotation replaces the cluster credentials and retains the current workspace');

  must('systemctl', 'stop', service);
  docker('rm', '--force', 'ferry-cluster-database');
  docker('volume', 'rm', DATABASE);
  must('systemctl', 'start', service);
  await until(() => {
    const { status, stdout, stderr } = run(builtBinary('ferry-runner'), ['cluster', 'status', '--json', '--name', service]);
    assert(stdout.trim(), `status exited ${status}: ${stderr.trim()}`);
    const snapshot = JSON.parse(stdout);
    assert(snapshot.node, `status exited ${status} without live node details: ${stderr.trim() || snapshot.error || snapshot.phase}`);
    assert.equal(snapshot.node.database.state, 'refused', JSON.stringify(snapshot.node.database));
    return snapshot.node.database.reason.includes(DATABASE);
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
  const mount = ['--volume', '/var/run/docker.sock:/var/run/docker.sock', '--volume', `${state}:${state}`];
  const nodeCommand = ['cluster', 'start', '--state-dir', state, '--private-ip', address,
    '--port', String(port), '--cluster-port', String(clusterPort)];
  const holdDatabase = join(state, 'hold-database');
  const runNode = image => docker('run', '--detach', '--name', program, '--network', 'host', '--restart',
    'unless-stopped', '--stop-timeout', '120', ...mount, '--env', `FERRY_TEST_HOLD_DATABASE=${holdDatabase}`,
    '--env', `FERRY_ACME_DIRECTORY=${acmeDirectory}`,
    image, ...nodeCommand);
  const control = (...args) => docker('exec', program, 'ferry', 'cluster', '--state-dir', state, ...args);
  contained = program;
  runNode(node);
  const secret = await until(async () => existsSync(join(state, 'setup-link')) && (await readFile(join(state, 'setup-link'), 'utf8')).trim(), 'the container is ready', 600);
  assert(!run('docker', ['logs', program]).stdout.includes('#setup='), 'the link is not in the container log');
  assert(!existsSync(join(state, 'recovery.json')));
  const ca = JSON.parse(await readFile(join(state, 'cluster/node.json'), 'utf8')).certificates.ca;
  await waitForDirectPlan(port, ca);
  const second = await setUp(port, ca, secret, docker('exec', program, 'hostname'));
  assert(container('ferry').Config.Env.includes(`FERRY_ACME_DIRECTORY=${acmeDirectory}`));
  await until(async () => {
    const reply = await plainHttp('/api/status?probe=1', address);
    assert.equal(reply.status, 308);
    assert.equal(reply.location, `https://${address}:${port}/api/status?probe=1`);
    return true;
  }, 'the HTTP entry redirects to HTTPS', 30);
  assert.equal((await plainHttp('/.well-known/acme-challenge/unknown', domainName)).status, 404);
  await writeFile(join(state, 'web.pem'), webLeaf);
  await copyFile(join(work, 'web.key'), join(state, 'web.key'));
  control('set-certificate', '--domain', domainName, '--certificate', join(state, 'web.pem'), '--private-key', join(state, 'web.key'));
  const certStatus = await until(async () => {
    const status = await second.browser.ok('GET', domainApi);
    return status.phase === 'ready' && status;
  }, 'the entry installs the uploaded certificate', 45);
  assert.equal(certStatus.active_domain, domainName);
  assert.equal(certStatus.entries, 1);
  assert.equal(certStatus.confirmed, 1);
  assert(certStatus.valid_until > Date.now());
  assert.equal(await tlsLeaf(port, domainName, webRoot), webFingerprint);
  assert.equal((await plainHttp('/api/status', 'untrusted.example')).location, `https://${domainName}:${port}/api/status`);

  const upload = {mode: 'upload', domain: 'wrong.example', certificate: webLeaf,
    private_key: await readFile(join(state, 'web.key'), 'utf8')};
  assert.equal((await second.browser.send('PUT', domainApi, upload)).status, 403);
  const {proof} = await second.browser.ok('POST', '/api/platform/reauth', {
    operation: 'change_domain_certificate', password: person.password,
  });
  assert.equal((await second.browser.send('PUT', domainApi, upload, {'x-ferry-reauth': proof})).status, 400);
  const rejected = await second.browser.ok('GET', domainApi);
  assert.equal(rejected.error, 'issued_certificate_invalid');
  assert.equal(rejected.active_domain, domainName);
  assert.equal(rejected.valid_until, certStatus.valid_until);
  assert.equal(await tlsLeaf(port, domainName, webRoot), webFingerprint);
  assert.equal((await second.browser.send('GET', '/api/ready')).status, 200);
  await rm(join(state, 'web.pem'));
  await rm(join(state, 'web.key'));
  console.log('PASS HTTP redirect, certificate upload, authenticated rotation rejection and fallback TLS');

  await second.browser.ok('PUT', domainApi, {mode: 'acme', domain: issuedDomain}, {'x-ferry-reauth': proof});
  const issued = await until(async () => {
    if (acmeFailure) throw acmeFailure;
    const status = await second.browser.ok('GET', domainApi);
    assert.equal(status.error, null);
    return status.phase === 'ready' && status.active_domain === issuedDomain && status;
  }, 'the local ACME issuer validates HTTP-01 and its certificate is activated', 60);
  assert(challengeVerified);
  assert.equal(issued.confirmed, 1);
  const issuedFingerprint = new X509Certificate(issuedPem).fingerprint256;
  assert.equal(await tlsLeaf(port, issuedDomain, webRoot), issuedFingerprint);
  assert.equal((await plainHttp(`/.well-known/acme-challenge/${acmeToken}`, issuedDomain)).status, 404);
  console.log('PASS local ACME checks a real HTTP-01 response and the node serves the issued certificate');
  for (const role of ['ferry', 'database']) {
    const logging = container(role).HostConfig.LogConfig;
    assert.equal(logging.Type, 'json-file');
    assert.deepEqual(logging.Config, { 'max-size': '10m', 'max-file': '3' });
  }
  const returning = async (hostname = docker('exec', program, 'hostname')) => {
    const browser = await login(port, ca);
    assert.equal((await browser.ok('GET', '/api/me')).workspaces[0].id, second.workspace);
    await command(browser, second.workspace, second.node, hostname);
    return true;
  };
  const initial = join(state, 'cluster-initial');

  const hash = async path => createHash('sha256').update(await readFile(path)).digest('hex');
  const pinnedWorkerIsRunning = () => docker('exec', program, 'sh', '-c',
    'for file in /proc/[0-9]*/exe; do readlink "$file" || :; done')
    .split('\n').includes(initial);
  const pinned = await hash(initial);
  const version = control('version');
  assert.match(version, /^\d+\.\d+\.\d+/);
  docker('restart', program);
  await until(returning, 'the container returns', 180);
  assert.equal(await tlsLeaf(port, issuedDomain, webRoot), issuedFingerprint);
  assert.equal(control('version'), version);
  assert.equal(await hash(initial), pinned);
  console.log('PASS the container restarts with the same version and workspace');

  docker('stop', program);
  docker('rm', program);
  runNode(alternateNode);
  await until(returning, 'the original worker starts from an alternate image', 180);
  assert.notEqual(docker('exec', program, 'sha256sum', '/usr/local/bin/ferry').split(' ')[0], pinned);
  assert.equal(await hash(initial), pinned);
  assert.equal(control('version'), version);
  assert(pinnedWorkerIsRunning(), 'the alternate image runs the saved program');
  console.log('PASS an alternate image tag and different embedded binary preserve the installed version');

  docker('stop', program);
  docker('stop', 'ferry-cluster-database');
  await writeFile(holdDatabase, '');
  const versions = join(state, 'cluster-versions.json');
  const readVersions = async () => JSON.parse(await readFile(versions, 'utf8'));
  const badVersion = '999.0.0';
  await writeFile(versions, JSON.stringify({
    ...await readVersions(), pending: { version: badVersion, digest: 'a'.repeat(64) },
  }));
  docker('start', program);
  await until(async () => {
    const active = await readVersions();
    return active.failed_version === badVersion && !active.pending && !active.attempting;
  }, 'the launcher rejected the unavailable staged artifact', 60);
  assert.equal(control('version'), version);
  assert.equal(await hash(initial), pinned);
  await until(pinnedWorkerIsRunning, 'the pinned worker runs before PostgreSQL returns', 60);
  assert.equal(container('database').State.Running, false);
  await rm(holdDatabase);
  await until(returning, 'the same workspace returns once the database can start', 180);
  console.log('PASS a failed staged activation returns to the pinned worker while PostgreSQL is stopped');

  control('pause');
  await until(() => !pinnedWorkerIsRunning(), 'the paused worker stops', 60);
  must('systemctl', 'restart', 'docker');
  await until(() => JSON.parse(docker('inspect', program))[0].State.Running, 'the launcher returns', 60);
  for (let i = 0; i < 3; i++) {
    assert(!pinnedWorkerIsRunning(), 'Docker restart does not clear the pause');
    await sleep(1000);
  }
  control('continue');
  await until(returning, 'the worker returns after continue', 180);
  console.log('PASS pause survives Docker restart and continue restores service');

  // Compose uses the same container owner and the same bind-mounted state.
  docker('stop', program);
  docker('rm', program);
  contained = false;
  const composeFile = fileURLToPath(new URL('../../deploy/compose.node.yaml', import.meta.url));
  const composeArgs = ['compose', '--project-name', service, '-f', composeFile];
  const composeEnv = { ...process.env, FERRY_NODE_IMAGE: alternateNode,
    FERRY_NODE_STATE_DIR: state, FERRY_NODE_PORT: String(port),
    FERRY_NODE_CLUSTER_PORT: String(clusterPort), FERRY_ACME_DIRECTORY: acmeDirectory };
  compose = { args: composeArgs, env: composeEnv };
  const composeNode = (...args) => checked('docker', [...composeArgs, ...args], { env: composeEnv });
  const composeReturning = () => returning(composeNode('exec', '-T', 'node', 'hostname'));
  assert.deepEqual(composeNode('config', '--services').split('\n'), ['node']);
  composeNode('up', '-d');
  await until(composeReturning, 'Compose serves the original installation', 180);
  assert.equal(composeNode('exec', '-T', 'node', 'ferry', 'cluster', '--state-dir', state, 'version'), version);
  composeNode('down');
  assert(volumeExists(DATABASE) && volumeExists(DATA), 'Compose down preserves both managed volumes');
  composeNode('up', '-d');
  await until(composeReturning, 'the old Compose file reuses the same installation', 180);
  composeNode('down');
  docker('run', '--rm', '--network', 'host', ...mount, alternateNode, 'cluster', 'leave', '--state-dir', state);
  composeNode('up', '-d');
  await until(() => /节点已离开|The node has left/.test(composeNode('logs', '--no-color', 'node')),
    'the stale Compose command reports the departure', 30);
  for (let i = 0; i < 3; i++) {
    for (const role of ['ferry', 'database']) {
      assert.notEqual(run('docker', ['container', 'inspect', `ferry-cluster-${role}`]).status, 0,
        `Compose did not recreate ${role} after leave`);
    }
    await sleep(1000);
  }
  assert(volumeExists(DATABASE) && volumeExists(DATA), 'leave retains both managed volumes');
  console.log('PASS Compose manages only the launcher and a stale Compose file cannot start a departed node');
} catch (error) {
  failed = true;
  if (compose) {
    const { stdout, stderr } = run('docker', [...compose.args, 'logs', '--no-color', '--tail', '60'], { env: compose.env });
    console.error(`--- compose\n${(stdout + stderr).replace(/setup=\w+/g, 'setup=…')}`);
  }
  for (const [title, command, ...args] of [['service', 'journalctl', '--unit', service, '--no-pager', '--lines', '80'], ['server', 'docker', 'logs', '--tail', '60', 'ferry-cluster-ferry'], ['database', 'docker', 'logs', '--tail', '40', 'ferry-cluster-database'], ...(contained ? [['container', 'docker', 'logs', '--tail', '60', contained]] : [])]) {
    const { stdout, stderr } = run(command, args);
    console.error(`--- ${title}\n${(stdout + stderr).replace(/setup=\w+/g, 'setup=…')}`);
  }
  throw error;
} finally {
  acmeServer?.close();
  gitServer?.close();
  if (compose) run('docker', [...compose.args, 'down'], { env: compose.env });
  if (installed) run(builtBinary('ferry-runner'), ['service', 'uninstall', '--name', service]);
  await rm(serviceOverride, { recursive: true, force: true });
  run('systemctl', ['daemon-reload']);
  if (contained) run('docker', ['rm', '--force', contained]);
  clean();
  run('docker', ['rm', '--force', '--volumes', registry]);
  if (failed) console.error('Node state kept in', join('/var/lib', service));
  else await rm(join('/var/lib', service), { recursive: true, force: true });
  await rm(work, { recursive: true, force: true });
}
