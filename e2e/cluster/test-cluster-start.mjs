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
import { createHash, randomBytes, X509Certificate } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createServer as createHttpsServer, request as httpsRequest } from 'node:https';
import { request as httpRequest } from 'node:http';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { connect } from 'node:tls';
import { fileURLToPath } from 'node:url';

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
const person = { name: 'Admin', email: `admin-${suffix}@example.com`, password: `pw-${suffix}-Long` };
const login = async (port, ca) => {
  const browser = new Browser(port, ca);
  await browser.ok('POST', '/api/sessions', { email: person.email, password: person.password });
  assert.equal((await browser.ok('GET', '/api/me')).user.email, person.email);
  return browser;
};
const command = async (browser, workspace, node, hostname = must('hostname')) => {
  const result = await browser.ok('POST', `/api/workspaces/${workspace}/nodes/${node}/commands`, { command: 'echo "ran on $(hostname)"', timeout_seconds: 30 });
  assert(JSON.stringify(result).includes(`ran on ${hostname}`));
};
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
  const pipelineBody = host => ({
    name: 'Ownership probe', definition_format: 'github-actions',
    definition: JSON.stringify({ on: { workflow_dispatch: {} }, jobs: { probe: {
      'runs-on': 'self-hosted', steps: [{ run: 'hostname', shell: 'bash' }],
    } } }),
    executor_bindings: [{ job_id: 'probe', target_kind: 'host', target_ref: host, image: 'host' }],
  });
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

let registryPort, installed = false, contained = false, compose, acmeServer, failed = false;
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
  const server = await build('server', [[builtBinary('ferry-server'), 'ferry-server'], testRoot], `FROM ${mirror}/ubuntu:24.04
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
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

  await until(async()=>{
    const current=container('ferry');
    if(!current.Config.Env.includes('FERRY_CLUSTER_LINK=/run/ferry-database'))return false;
    const response=await new Browser(port,caCertificate).send('GET','/api/ready');
    return response.status===200;
  },'registered member deploys the Direct plan',180);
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
  await until(() => login(port, caCertificate), 'Ferry works again', 120);
  must('systemctl', 'restart', 'docker');
  must('systemctl', 'restart', service);
  const browser = await until(() => login(port, caCertificate), 'everything returns', 240);
  assert.equal((await browser.ok('GET', '/api/me')).workspaces[0].id, workspace);
  await until(async () => (await browser.ok('GET', `/api/workspaces/${workspace}/nodes`)).items[0].state === 'online', 'the host is back', 90);
  await command(browser, workspace, replacementHost);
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
  if (compose) run('docker', [...compose.args, 'down'], { env: compose.env });
  if (installed) run(builtBinary('ferry-runner'), ['service', 'uninstall', '--name', service]);
  if (contained) run('docker', ['rm', '--force', contained]);
  clean();
  run('docker', ['rm', '--force', '--volumes', registry]);
  if (failed) console.error('Node state kept in', join('/var/lib', service));
  else await rm(join('/var/lib', service), { recursive: true, force: true });
  await rm(work, { recursive: true, force: true });
}
