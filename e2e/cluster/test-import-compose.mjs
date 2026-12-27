/**
 * Import the production quickstart deployment using its existing HTTP URL.
 * Linux, root, systemd and Docker required. Run only on an isolated test host.
 * Set FERRY_COMPOSE_IMPORT_IMAGE to a locally built Dockerfile runtime image.
 */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { request as httpsRequest } from 'node:https';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { builtBinary, freePort, repo } from '../lib/env.mjs';

assert.equal(process.platform, 'linux');
assert.equal(process.getuid(), 0, 'run on an isolated Linux test host as root');
const builtImage = process.env.FERRY_COMPOSE_IMPORT_IMAGE;
assert(builtImage, 'set FERRY_COMPOSE_IMPORT_IMAGE to a locally built runtime image');
const runnerBinary = builtBinary('ferry-runner');
const address = Object.values(networkInterfaces()).flat()
  .find(entry => entry.family === 'IPv4' && !entry.internal)?.address;
assert(address, 'a non-loopback IPv4 address is required');
const port = await freePort('0.0.0.0');
const httpsPort = await freePort('0.0.0.0');
const clusterPort = await freePort('0.0.0.0');
const origin = `http://127.0.0.1:${port}`;
const nonce = randomBytes(8).toString('hex');
const registry = `ferry-import-registry-${nonce}`;
const registryPort = await freePort('127.0.0.1');
const image = `127.0.0.1:${registryPort}/ferry:compose-import`;
let service = `ferry-compose-import-test-${nonce}`;
const env = { ...process.env, LANG: 'en_US.UTF-8', LC_ALL: 'en_US.UTF-8' };

function run(command, args, options = {}) {
  return spawnSync(command, args, {
    env, encoding: 'utf8', windowsHide: true, timeout: 600_000, maxBuffer: 8 << 20,
    ...options,
  });
}

function must(command, args, options) {
  const result = run(command, args, options);
  assert.equal(result.status, 0, `${command} ${args[0]}: ${result.error || result.stderr || result.stdout}`);
  return result.stdout.trim();
}

const clusterContainers = ['ferry-cluster-ferry', 'ferry-cluster-ferry.previous', 'ferry-cluster-database'];
const clusterVolumes = ['ferry-cluster-database-1', 'ferry-cluster-data-1'];
const clusterNetworks = ['ferry-cluster', 'ferry-cluster-database'];
must('docker', ['version']);
must('docker', ['image', 'inspect', builtImage]);
assert.equal(must('docker', ['ps', '-aq', '--filter', 'label=com.docker.compose.project=ferry']), '');
assert.equal(must('docker', ['volume', 'ls', '-q', '--filter', 'label=com.docker.compose.project=ferry']), '');
for (const [kind, names] of [['container', clusterContainers], ['volume', clusterVolumes], ['network', clusterNetworks]]) {
  for (const name of names) {
    assert.notEqual(run('docker', [kind, 'inspect', name]).status, 0, `existing ${kind}: ${name}`);
  }
}

const work = await mkdtemp(join(tmpdir(), 'ferry-compose-import-'));
const source = join(work, 'source');
let state = join(work, 'cluster');
const environment = join(source, '.env.production');
const composeArgs = [
  'compose', '--env-file', '.env.production', '-f', 'compose.production.yaml',
  '-f', 'compose.postgres.yaml', '-f', 'compose.storage.yaml',
];
const compose = (...args) => must('docker', [...composeArgs, ...args], { cwd: source });
const cluster = (...args) => ['cluster', '--name', service, '--state-dir', state, ...args];
const importArgs = () => cluster(
  'start', '--from-compose', source, '--yes', '--image', image, '--private-ip', address,
  '--port', String(httpsPort), '--cluster-port', String(clusterPort),
);
const person = {
  email: `compose-import-${nonce}@example.invalid`, name: 'Compose import owner', password: `Test-fixture-${nonce}`,
};
const providerKey = `test-key-${nonce}`;
let observedAuthorization;
const provider = createServer((request, response) => {
  if (request.url !== '/v1/models') {
    response.writeHead(404).end();
    return;
  }
  observedAuthorization = request.headers.authorization;
  response.writeHead(200, { 'content-type': 'application/json' });
  response.end(JSON.stringify({ data: [{ id: 'import-test-model' }] }));
});

async function until(check, description, seconds = 120) {
  const deadline = Date.now() + seconds * 1000;
  let lastError;
  while (Date.now() < deadline) {
    try {
      const result = await check();
      if (result) return result;
    } catch (error) {
      lastError = error;
    }
    await sleep(500);
  }
  throw new Error(description, { cause: lastError });
}

class Session {
  cookies = new Map();

  async call(method, path, body, headers = {}) {
    const isJson = body !== undefined && !Buffer.isBuffer(body);
    const response = await fetch(origin + path, {
      method, redirect: 'manual', signal: AbortSignal.timeout(30_000),
      headers: {
        'x-ferry-request': '1', 'accept-language': 'en-US',
        cookie: [...this.cookies].map(([name, value]) => `${name}=${value}`).join('; '),
        ...(isJson && { 'content-type': 'application/json' }),
        ...headers,
      },
      body: isJson ? JSON.stringify(body) : body,
    });
    if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${(await response.text()).slice(0, 300)}`);
    for (const value of response.headers.getSetCookie()) {
      const cookie = value.split(';')[0];
      const at = cookie.indexOf('=');
      this.cookies.set(cookie.slice(0, at), cookie.slice(at + 1));
    }
    if (response.headers.get('content-type')?.includes('application/json')) return response.json();
    return Buffer.from(await response.arrayBuffer());
  }
}

const quickstart = (...args) => must('sh', [
  join(repo, 'scripts', 'quickstart.sh'), '--dir', source, ...args,
]);
const ready = () => until(async () => {
  await new Session().call('GET', '/api/ready');
  return true;
}, 'the original HTTP address becomes ready');

async function verifyTls() {
  const node = JSON.parse(await readFile(join(state, 'cluster', 'node.json'), 'utf8'));
  await new Promise((resolve, reject) => {
    const req = httpsRequest({
      host: address, port: httpsPort, ca: node.certificates.ca, path: '/api/ready',
      agent: false, timeout: 10_000,
    }, response => {
      response.resume();
      response.on('end', () => {
        if (response.statusCode === 200) resolve();
        else reject(new Error(`cluster HTTPS readiness returned ${response.statusCode}`));
      });
    });
    req.on('error', reject);
    req.on('timeout', () => req.destroy(new Error('cluster HTTPS did not respond')));
    req.end();
  });
}

async function brokenDumpEnvironment() {
  const bin = join(work, 'broken-dump-bin');
  const marker = join(work, 'dump-corrupted');
  await mkdir(bin);
  const shim = [
    '#!/bin/bash',
    'args=("$@")',
    'if [[ "$1" == run ]]; then',
    '  for i in "${!args[@]}"; do',
    '    if [[ "${args[i]}" == *pg_dump* && "${args[i]}" == */control/database.dump* ]]; then',
    '      "$IMPORT_TEST_DOCKER" "$@" || exit $?',
    '      args[i]="echo broken import dump > /control/database.dump"',
    '      "$IMPORT_TEST_DOCKER" "${args[@]}" || exit $?',
    '      : > "$IMPORT_TEST_CORRUPTED"',
    '      exit 0',
    '    fi',
    '  done',
    'fi',
    'exec "$IMPORT_TEST_DOCKER" "$@"',
  ].join('\n');
  await writeFile(join(bin, 'docker'), shim + '\n', { mode: 0o700 });
  return {
    marker,
    environment: {
      ...env, PATH: `${bin}:${env.PATH}`, IMPORT_TEST_DOCKER: must('sh', ['-c', 'command -v docker']),
      IMPORT_TEST_CORRUPTED: marker,
    },
  };
}

let runner;
let runnerClosed;
let runnerError;
try {
  must('docker', ['run', '-d', '--name', registry, '-p', `127.0.0.1:${registryPort}:5000`,
    'mirror.gcr.io/library/registry:2']);
  await until(async () => (await fetch(`http://127.0.0.1:${registryPort}/v2/`)).ok, 'local image registry');
  must('docker', ['tag', builtImage, image]);
  must('docker', ['push', image]);
  await mkdir(join(source, 'scripts'), { recursive: true });
  for (const file of [
    'compose.production.yaml', 'compose.postgres.yaml', 'compose.mysql.yaml',
    'sandbox-seccomp.json', 'sandbox-seccomp.LICENSE', 'scripts/postgres-init.sh',
  ]) {
    await copyFile(join(repo, file), join(source, file));
  }
  quickstart('--init-only', '--version', 'v0.0.0-compose-import-ci', '--without-redis',
    '--bind', '127.0.0.1', '--port', String(port));
  const generatedEnv = await readFile(environment, 'utf8');
  await writeFile(environment, generatedEnv.replace(/^FERRY_IMAGE=.*$/m, () => `FERRY_IMAGE=${image}`));
  quickstart();
  const originalEnv = await readFile(environment, 'utf8');
  await ready();
  const browser = new Session();
  const token = compose('exec', '-T', 'ferry', 'cat', '/data/setup-token');
  const user = await browser.call('POST', '/api/setup', { ...person, token });
  assert.equal(user.email, person.email);
  const workspace = await browser.call('POST', '/api/workspaces', { name: 'Compose import', slug: 'compose-import' });
  const root = `/api/workspaces/${workspace.id}`;

  await new Promise((resolve, reject) => provider.once('error', reject).listen(0, address, resolve));
  const model = await browser.call('POST', root + '/ai-models', {
    name: 'Import test model', kind: 'api', models: ['import-test-model'],
    default_model: 'import-test-model', state: 'enabled',
    connection: {
      name: 'Import provider', protocol: 'openai', api_key: providerKey,
      base_url: `http://${address}:${provider.address().port}/v1`,
    },
  });
  const credential = (await browser.call('GET', root + '/credentials?scope=ai')).items[0];
  assert(credential.id, 'creating the provider stored an encrypted credential');
  const graph = {
    engine: 'ferry-graph', schema: 1, connections: [],
    nodes: [{
      id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1, position: [0, 0],
      params: { input_schema: { type: 'object', properties: {} } },
    }],
  };
  const file = randomBytes(128 * 1024 + 17);
  const boundary = randomBytes(16).toString('hex');
  const upload = Buffer.concat([
    Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="import.bin"\r\nContent-Type: application/octet-stream\r\n\r\n`),
    file, Buffer.from(`\r\n--${boundary}--\r\n`),
  ]);
  const workflow = await browser.call('POST', root + '/workflows', {
    name: 'Imported asset', definition: JSON.stringify(graph),
  });
  const assets = `${root}/workflows/${workflow.id}/assets`;
  const { asset } = await browser.call('POST', assets, upload, { 'content-type': `multipart/form-data; boundary=${boundary}` });
  assert.match(asset, /^sha256:[a-f0-9]{64}$/);
  const host = await browser.call('POST', root + '/nodes', { name: 'Runner before import', connection: 'runner' });
  const enrollment = await browser.call('POST', root + '/runner-tokens', { host_id: host.id });
  runner = spawn(runnerBinary, ['--server', origin, '--token', enrollment.token, '--state-dir', join(work, 'runner')], {
    env, windowsHide: true, stdio: 'ignore',
  });
  runner.on('error', error => { runnerError = error; });
  runnerClosed = new Promise(resolve => runner.once('close', resolve));
  const hostPath = `${root}/nodes/${host.id}`;

  async function verify(label) {
    if (label !== 'imported') {
      const who = (await browser.call('GET', '/api/me')).user;
      assert.equal(who.id, user.id, `${label}: existing browser session`);
    }
    const signedIn = new Session();
    await signedIn.call('POST', '/api/sessions', { email: person.email, password: person.password });
    assert.equal((await signedIn.call('GET', '/api/me')).user.id, user.id, `${label}: original password`);
    assert.equal((await signedIn.call('GET', '/api/setup')).required, false);
    assert.equal((await signedIn.call('GET', '/api/platform/workspaces/' + workspace.id)).slug, workspace.slug);
    assert.equal((await signedIn.call('GET', `${root}/credentials/${credential.id}`)).id, credential.id);
    observedAuthorization = undefined;
    await signedIn.call('POST', root + '/ai-models/model-discoveries', { provider_id: model.provider_id });
    assert.equal(observedAuthorization, `Bearer ${providerKey}`, `${label}: stored credential decrypts`);
    const downloaded = await signedIn.call('GET', `${assets}/${asset.slice(7)}`);
    assert(downloaded.equals(file), `${label}: exact asset bytes`);
    await until(async () => {
      if (runnerError) throw runnerError;
      assert.equal(runner.exitCode, null, 'the same enrolled Runner remains alive');
      assert.equal(runner.signalCode, null, 'the same enrolled Runner remains alive');
      if ((await signedIn.call('GET', hostPath)).state !== 'online') return false;
      const output = await signedIn.call('POST', hostPath + '/commands', {
        command: `printf '%s' '${label}-${nonce}'`, timeout_seconds: 10,
      });
      assert(JSON.stringify(output).includes(`${label}-${nonce}`), 'the existing host executed the command');
      return true;
    }, `${label}: Runner reconnects without new enrollment`);
  }

  await verify('source');
  const oldServer = compose('ps', '-q', 'ferry');
  must(runnerBinary, importArgs());
  await ready();
  await until(async () => { await verifyTls(); return true; }, 'the independent cluster HTTPS listener becomes ready');
  assert.equal(compose('ps', '--status', 'running', '-q', 'ferry'), '', 'the old Compose server is stopped');
  assert.equal(must('docker', ['inspect', '-f', '{{.HostConfig.RestartPolicy.Name}}', oldServer]), 'no');
  assert((await readFile(environment, 'utf8')) === originalEnv, 'import retained the original Compose settings');
  await verify('imported');
  console.log('PASS imported cluster serves the original HTTP URL, login, credential, file and enrolled Runner');

  must(runnerBinary, cluster('uninstall', '--delete-data'));
  compose('start', 'nats', 'ferry');
  await ready();
  state = join(work, 'broken-cluster');
  service += '-broken';
  const broken = await brokenDumpEnvironment();
  const failed = run(runnerBinary, importArgs(), { env: broken.environment });
  assert.ifError(failed.error);
  assert(existsSync(broken.marker), `the production dump was never replaced: ${failed.stderr || failed.stdout}`);
  assert.notEqual(failed.status, 0);
  assert.match(failed.stdout + failed.stderr, /Compose import: database transfer failed/i);
  await ready();
  assert(compose('ps', '--status', 'running', '-q', 'ferry'), 'the original Compose service was restored');
  assert((await readFile(environment, 'utf8')) === originalEnv, 'rollback retained the original Compose settings');
  await verify('rollback');
  console.log('PASS broken dump restores the original Compose service, data and enrolled Runner');

} catch (error) {
  console.error(run('journalctl', ['-u', service, '-n', '80', '--no-pager']).stdout);
  throw error;
} finally {
  if (runner) {
    runner.kill();
    await runnerClosed;
  }
  if (provider.listening) {
    await new Promise(resolve => provider.close(resolve));
  }
  run(runnerBinary, cluster('uninstall', '--delete-data'));
  run('systemctl', ['stop', service]);
  if (existsSync(environment)) run('docker', [...composeArgs, 'down', '--remove-orphans'], { cwd: source });
  for (const name of clusterContainers) run('docker', ['rm', '-f', name]);
  for (const name of clusterVolumes) run('docker', ['volume', 'rm', name]);
  for (const name of clusterNetworks) run('docker', ['network', 'rm', name]);
  run('docker', ['rm', '-f', registry]);
  run('docker', ['image', 'rm', image]);
  await rm(work, { recursive: true, force: true });
}
