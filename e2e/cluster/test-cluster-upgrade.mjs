/**
 * Linux/root/Docker acceptance of a signed two-version maintenance upgrade,
 * interrupted schema and container changes, and backup rollback after a protected switch.
 * Needs the debug binaries, web assets, Rust toolchain and an empty cluster host.
 */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { existsSync } from 'node:fs';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { request } from 'node:https';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { builtBinary, freePort, repo } from '../lib/env.mjs';
import { joinTokenFile, machineLab, primaryDatabase, readDatabase, replicaName, waitForReplicas } from '../lib/machines.mjs';
import { verifySignature } from '../../.github/scripts/runner-manifest.mjs';
import deploymentEn from '../../crates/server/src/i18n/deployment-en-US.json' with { type: 'json' };
import deploymentZh from '../../crates/server/src/i18n/deployment-zh-CN.json' with { type: 'json' };

assert.equal(process.platform, 'linux');
assert.equal(process.getuid(), 0);
const architecture = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
assert(architecture, 'an amd64 or arm64 Linux host is required');
const target = `${architecture}-unknown-linux-gnu`;
const realDocker = spawnSync('sh', ['-c', 'command -v docker'], { encoding: 'utf8' }).stdout.trim();
const run = (command, args, options = {}) => spawnSync(command, args, {
  encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, timeout: 240_000, ...options,
});
function must(command, args, options) {
  const result = run(command, args, options);
  assert.equal(result.status, 0, `${command} ${args[0]}: ${result.error || result.stderr || result.stdout}`);
  return result.stdout?.trim();
}
const docker = (...args) => must(realDocker, args);
const oldRunner = builtBinary('ferry-runner');
const oldServer = builtBinary('ferry-server');
const versionOf = binary => must(binary, ['--version']).split(/\s+/).at(-1);
const oldVersion = versionOf(oldRunner);
assert.equal(versionOf(oldServer), oldVersion);
const [major, minor, patch] = oldVersion.split('-')[0].split('.').map(Number);
const version = `${major}.${minor}.${patch + 1}`;
const schema = 'upgrade_fixture_v1';
const suffix = randomBytes(4).toString('hex');
const work = await mkdtemp(join(tmpdir(), 'ferry-upgrade-'));
const address = Object.values(networkInterfaces()).flat().find(item => item.family === 'IPv4' && !item.internal).address;
const registry = `ferry-upgrade-registry-${suffix}`;
const launcher = `ferry-upgrade-node-${suffix}`;
const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
const server = 'ferry-cluster-ferry', database = 'ferry-cluster-database';
const migrator = 'ferry-cluster-schema';
const baseVolumes = ['ferry-cluster-database-1', 'ferry-cluster-data-1'];
const inspect = name => JSON.parse(docker('container', 'inspect', name))[0];
const databaseVolume = () => inspect(database).Mounts.find(mount => mount.Destination === '/var/lib/postgresql/data').Name;
const sql = statement => docker('exec', database, 'psql', '-U', 'postgres', '-d', 'ferry', '-v', 'ON_ERROR_STOP=1', '-Atc', statement);
const applied = () => sql(`SELECT count(*) FROM seaql_migrations WHERE version = '${schema}'`);

async function until(check, description, seconds = 180) {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(250)) {
    try { const found = await check(); if (found) return found; } catch (error) { last = error; }
  }
  throw new Error(description, { cause: last });
}

async function buildTarget() {
  const source = join(work, 'source');
  for (const path of [
    'Cargo.toml', 'Cargo.lock', 'crates', 'dist', 'desktop/tauri.conf.json', 'src/shared',
    'scripts/runner-install.sh', 'scripts/runner-install.ps1', 'scripts/postgres-init.sh',
    'sandbox-seccomp.json', 'marketplace/index.json', 'examples/workflow-extensions/public-repository.json',
  ]) {
    await mkdir(dirname(join(source, path)), { recursive: true });
    await cp(join(repo, path), join(source, path), { recursive: true });
  }
  const change = async (path, pattern, replacement) => {
    const file = join(source, path), text = await readFile(file, 'utf8');
    assert.match(text, pattern, path);
    await writeFile(file, text.replace(pattern, replacement));
  };
  await change('Cargo.toml', /^version = "[^"]+"$/m, `version = "${version}"`);
  await change('crates/server/src/schema.rs', /^const OLDEST_COMPATIBLE: &str = "[^"]+";$/m,
    `const OLDEST_COMPATIBLE: &str = "${version}";`);
  await change('crates/server/src/schema.rs', /^const REVIEWED_MIGRATION: &str = "[^"]+";$/m,
    `const REVIEWED_MIGRATION: &str = "${schema}";`);
  await change('crates/server/src/migration.rs',
    /(impl MigratorTrait for Migrator \{\s+fn migrations\(\)[^\n]*\n\s*vec!\[[\s\S]*?)(\n        \]\n    \}\n\})/,
    '$1\n            Box::new(upgrade_fixture::Migration),$2');
  await change('crates/server/src/migration.rs', /\bmod cluster_files;/, '$&\nmod upgrade_fixture;');
  await writeFile(join(source, 'crates/server/src/migration/upgrade_fixture.rs'), `use super::*;
pub struct Migration;
impl MigrationName for Migration {
    fn name(&self) -> &str { "${schema}" }
}
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(
            "DO $$ BEGIN IF current_setting('synchronous_commit') <> 'on' THEN RAISE EXCEPTION 'migration requires synchronous commit'; END IF; END $$"
        ).await?;
        manager.get_connection().execute_unprepared("CREATE TABLE upgrade_fixture (id BIGINT PRIMARY KEY)").await?;
        Ok(())
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared("DROP TABLE upgrade_fixture").await?;
        Ok(())
    }
}
`);
  const output = join(work, 'target');
  must('cargo', ['build', '--offline', '--target-dir', output, '-p', 'ferry-server', '-p', 'ferry-runner'], {
    cwd: source,
    env: { ...process.env, CARGO_PROFILE_DEV_DEBUG: '0' },
    stdio: 'inherit',
    timeout: 1_800_000,
  });
  const next = name => join(output, 'debug', name);
  assert.equal(versionOf(next('ferry-server')), version);
  assert.equal(versionOf(next('ferry-runner')), version);
  return next;
}

const serverBuild = `FROM ${mirror}/ubuntu:24.04
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/ferry-server"]
`;
const nodeBuild = `FROM ${mirror}/ubuntu:24.04
COPY ferry /usr/local/bin/ferry
COPY docker-real /usr/local/bin/docker-real
COPY docker /usr/local/bin/docker
ENTRYPOINT ["/usr/local/bin/ferry", "node-container"]
`;

// Stop after Docker accepted the command. Holding the reply makes the durable
// intent the only result visible to the controller when it receives SIGKILL.
const faultDriver = `#!/bin/sh
set -eu
real="$FERRY_UPGRADE_TEST_DOCKER"
arm="$FERRY_UPGRADE_TEST_ARM"
if [ "$1" = start ] &&
   [ "$2" = "$("$real" inspect --format '{{.Id}}' ${migrator} 2>/dev/null)" ]; then
    echo "$2" >> "$arm.migrations"
fi
if [ -f "$arm" ]; then
    action=$(cat "$arm")
    if [ "$action" = migrate ] && [ "$1" = start ] &&
       [ "$2" = "$("$real" inspect --format '{{.Id}}' ${migrator} 2>/dev/null)" ]; then
        "$real" "$@"
        [ "$("$real" wait "$2")" = 0 ]
        echo migrate > "$arm.reached"
        while [ "$(cat "$arm" 2>/dev/null || true)" = "$action" ]; do sleep 0.1; done
        exit 0
    fi
    if [ "$action" = replace ] && [ "$1" = create ] && [ "$2" = --name ] && [ "$3" = ${server} ]; then
        "$real" "$@"
        echo replace > "$arm.reached"
        while [ "$(cat "$arm" 2>/dev/null || true)" = "$action" ]; do sleep 0.1; done
        exit 0
    fi
fi
exec "$real" "$@"
`;

async function buildImage(registryPort, name, recipe, files) {
  const context = join(work, name);
  await mkdir(context);
  for (const [file, input] of Object.entries(files)) {
    if (file === 'docker' || file === 'unready') await writeFile(join(context, file), input, { mode: 0o755 });
    else await cp(input, join(context, file));
  }
  await writeFile(join(context, 'Dockerfile'), recipe);
  const tag = `127.0.0.1:${registryPort}/${name}:test`;
  docker('build', '--quiet', '--tag', tag, context);
  await until(() => run(realDocker, ['push', tag]).status === 0, `publish ${name}`);
  const channel = JSON.parse(docker('image', 'inspect', tag))[0].RepoDigests.find(ref => ref.startsWith(tag.slice(0, -5) + '@'));
  assert(channel, `manifest digest for ${tag}`);
  return channel;
}

const { privateKey, publicKey } = generateKeyPairSync('ed25519');
const keyId = randomBytes(8);
const b64 = value => Buffer.from(value).toString('base64');
const key = Buffer.concat([Buffer.from('Ed'), keyId, publicKey.export({ type: 'spki', format: 'der' }).subarray(-32)]);
const testPublicKey = b64(`untrusted comment: Ferry upgrade fixture\n${b64(key)}\n`);

async function bundle(name, runner, serverImage, nodeImage) {
  const dir = join(work, name);
  await mkdir(dir);
  const binary = join(dir, 'ferry-runner');
  await cp(runner, binary);
  const artifact = await readFile(binary);
  const protocol = Number((await readFile(join(repo, 'crates/protocol/src/lib.rs'), 'utf8'))
    .match(/pub const VERSION: u32 = (\d+);/)[1]);
  const catalog = Buffer.from(JSON.stringify({
    schema: 1, protocol, version,
    targets: { [target]: {
      url: 'https://example.invalid/ferry-runner',
      size: artifact.length,
      sha256: createHash('sha256').update(artifact).digest('hex'),
    } },
    cluster: {
      server_image: serverImage, node_image: nodeImage, schema_format: schema,
      state_format: 1, oldest_compatible_version: version,
    },
  }));
  const signature = sign(null, createHash('blake2b512').update(catalog).digest(), privateKey);
  const trusted = 'Ferry upgrade fixture';
  const signatureFile = b64([
    'untrusted comment: local test key',
    b64(Buffer.concat([Buffer.from('ED'), keyId, signature])),
    'trusted comment: ' + trusted,
    b64(sign(null, Buffer.concat([signature, Buffer.from(trusted)]), privateKey)),
    '',
  ].join('\n'));
  verifySignature(catalog, signatureFile, testPublicKey);
  await writeFile(join(dir, 'cluster-update.json'), catalog);
  await writeFile(join(dir, 'cluster-update.json.sig'), signatureFile);
  return dir;
}

class Session {
  cookies = new Map();
  constructor(port, ca, host = address) { Object.assign(this, { port, ca, host }); }
  send(method, path, body, type = 'application/json') {
    const data = body === undefined ? undefined : Buffer.isBuffer(body) ? body : Buffer.from(JSON.stringify(body));
    return new Promise((resolve, reject) => {
      const req = request({
        host: this.host, port: this.port, ca: this.ca, method, path, agent: false, timeout: 7000,
        headers: {
          'x-ferry-request': '1', 'accept-language': 'en-US',
          cookie: [...this.cookies].map(pair => pair.join('=')).join('; '),
          ...(data && { 'content-type': type, 'content-length': data.length }),
        },
      }, res => {
        const chunks = [];
        res.on('data', chunk => chunks.push(chunk));
        res.on('error', reject);
        res.on('end', () => {
          for (const line of res.headers['set-cookie'] || []) {
            const pair = line.split(';')[0], equals = pair.indexOf('=');
            this.cookies.set(pair.slice(0, equals), pair.slice(equals + 1));
          }
          const bytes = Buffer.concat(chunks);
          let json;
          if (res.headers['content-type']?.includes('application/json')) {
            try { json = JSON.parse(bytes); } catch (error) { reject(error); return; }
          }
          resolve({ status: res.statusCode, json, bytes });
        });
      });
      req.on('error', reject);
      req.on('timeout', () => req.destroy(new Error('entry did not answer')));
      req.end(data);
    });
  }
  async ok(method, path, body, type) {
    const reply = await this.send(method, path, body, type);
    assert(reply.status >= 200 && reply.status < 300, `${method} ${path}: ${reply.status} ${reply.bytes}`);
    return reply.json ?? reply.bytes;
  }
}

function drive(env, args) {
  return launch(oldRunner, args, env);
}

function launch(command, args, env = process.env) {
  const child = spawn(command, args, { env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let output = '';
  let spawnError;
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding('utf8').on('data', data => { output += data; });
  const done = new Promise(resolve => {
    child.on('error', error => {
      spawnError = String(error);
      resolve({ output: spawnError });
    });
    child.on('close', (code, signal) => resolve({ code, signal, output }));
  });
  const diagnostics = () => ({ code: child.exitCode, signal: child.signalCode, spawnError, output: output.slice(-4000) });
  return { child, done, diagnostics };
}

function reportUpgradeFailure(host, state, operation) {
  const status = run(realDocker, ['exec', host, 'ferry', 'cluster', '--state-dir', state, 'status', '--json']);
  let journal;
  try { journal = JSON.parse(status.stdout).upgrade; }
  catch (error) { journal = { error: error.message }; }
  const logs = run(realDocker, ['exec', host, 'docker', 'logs', '--tail', '60', migrator]);
  const details = { cli: operation.diagnostics(), journal, statusError: status.stderr,
    migrator: logs.stdout + logs.stderr };
  console.error(`Upgrade evidence for ${host}: ${JSON.stringify(details).replace(/setup=\w+/g, 'setup=[redacted]')}`);
}

const clusterContainers = [
  server, `${server}.previous`, database, migrator, 'ferry-cluster-backup-admin',
  'ferry-cluster-backup-dump', 'ferry-cluster-restore-postgres', 'ferry-cluster-drill-postgres',
];
async function scenario({ label, oldNode, oldImage, targetImage, offline, interrupted = false, rollback = false }) {
  const state = join(work, label.replaceAll(' ', '-'));
  const arm = join(state, 'fault');
  await mkdir(state, { mode: 0o700 });
  const [port, clusterPort] = [await freePort('0.0.0.0'), await freePort('0.0.0.0')];
  const nodeFile = join(state, 'cluster', 'node.json');
  const keyEnv = { FERRY_CLUSTER_UPDATE_PUBLIC_KEY: testPublicKey, FERRY_UPGRADE_TEST_ARM: arm };
  const env = {
    ...process.env, ...keyEnv,
    PATH: `${join(work, 'bin')}:${process.env.PATH}`, FERRY_UPGRADE_TEST_DOCKER: realDocker,
  };
  const cli = (...args) => ['cluster', '--state-dir', state, ...args];
  const command = (...args) => must(oldRunner, cli(...args), { env });
  const status = () => JSON.parse(command('status', '--json')).upgrade;
  const start = () => drive(env, cli('upgrade', version, '--offline', offline, '--confirm-local-backup'));
  const resume = () => drive(env, cli('upgrade', '--continue'));
  const node = async () => JSON.parse(await readFile(nodeFile, 'utf8'));
  let processUnderTest;
  try {
    docker('run', '--detach', '--name', launcher, '--network', 'host', '--restart', 'unless-stopped',
      '--mount', 'type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock', '--mount', `type=bind,src=${state},dst=${state}`,
      '--mount', `type=bind,src=${offline},dst=${offline},readonly`,
      ...Object.entries({ ...keyEnv, FERRY_SERVER_IMAGE: oldImage, FERRY_UPGRADE_TEST_DOCKER: '/usr/local/bin/docker-real' })
        .flatMap(([name, value]) => ['--env', `${name}=${value}`]),
      oldNode, ...cli('start', '--private-ip', address, '--port', String(port), '--cluster-port', String(clusterPort)));
    const setup = await until(() => readFile(join(state, 'setup-link'), 'utf8'), 'setup link', 600);
    const before = await node();
    const browser = new Session(port, before.certificates.ca);
    const email = 'upgrade@example.test', password = 'Upgrade-test-password';
    await until(async () => {
      const reply = await browser.send('GET', '/api/ready');
      return reply.status === 200 && reply.json?.ready === true && reply.json.cluster_id === before.cluster_id;
    }, 'the registered Server is ready through the public entry', 45);
    await browser.ok('POST', '/api/setup', { name: 'Upgrade administrator', email, password, token: setup.match(/#setup=(\w{64})/)[1] });
    const workspace = (await browser.ok('POST', '/api/workspaces', { name: 'Keep this workspace', slug: 'keep-upgrade' })).id;
    const root = `/api/workspaces/${workspace}`;
    const graph = { engine: 'ferry-graph', schema: 1, nodes: [{
      id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1,
      params: { input_schema: { type: 'object', properties: {} } }, position: [0, 0],
    }], connections: [] };
    const workflow = (await browser.ok('POST', root + '/workflows', { name: 'Keep this file', definition: JSON.stringify(graph) })).id;
    const assets = `${root}/workflows/${workflow}/assets`;
    const payload = randomBytes(1024), boundary = randomBytes(12).toString('hex');
    const upload = Buffer.concat([
      Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="upgrade.bin"\r\nContent-Type: application/octet-stream\r\n\r\n`),
      payload, Buffer.from(`\r\n--${boundary}--\r\n`),
    ]);
    const { asset } = await browser.ok('POST', assets, upload, `multipart/form-data; boundary=${boundary}`);
    const dataPath = `${assets}/${asset.slice(7)}`;
    const pgBefore = inspect(database);
    const volumeBefore = databaseVolume();
    const filesBefore = inspect(server).Mounts.find(mount => mount.Destination === '/data').Name;
    const initialImage = inspect(server).Image;
    assert.equal(command('version'), oldVersion);
    assert.equal(applied(), '0');
    if (interrupted) await writeFile(arm, 'migrate');
    processUnderTest = start();
    if (interrupted) {
      await until(() => readFile(arm + '.reached', 'utf8'), 'migration committed while its Docker response was held');
      assert.equal(status().intent, 'migrate');
      assert.equal(applied(), '1');
      assert.equal((await browser.send('POST', '/api/workspaces', { name: 'Must stay fenced', slug: 'fenced' })).status, 503);
      assert(processUnderTest.child.kill('SIGKILL'));
      assert.equal((await processUnderTest.done).signal, 'SIGKILL');
      await rm(arm);
      await rm(arm + '.reached');
      await writeFile(arm, 'replace');
      processUnderTest = resume();
      await until(() => readFile(arm + '.reached', 'utf8'), 'new server created while its Docker response was held');
      assert(typeof status().intent?.start === 'string');
      const created = inspect(server);
      assert.notEqual(created.Image, initialImage);
      assert.equal(created.State.Status, 'created');
      assert(processUnderTest.child.kill('SIGKILL'));
      assert.equal((await processUnderTest.done).signal, 'SIGKILL');
      docker('restart', '--time', '1', launcher);
      await rm(arm);
      processUnderTest = resume();
      await until(() => status()?.outcome === 'continued', 'continue after Docker replacement', 360);
      assert.equal(inspect(server).Id, created.Id, 'continue reuses the observed container');
    }
    const outcome = rollback ? 'back' : 'continued';
    await until(() => status()?.outcome === outcome, `operation ends ${outcome}`, 480);
    const result = await Promise.race([
      processUnderTest.done,
      sleep(30_000, null, { ref: false }).then(() => { throw new Error('upgrade CLI did not exit'); }),
    ]);
    if (!rollback) assert.equal(result.code, 0, result.output);
    const signedImage = JSON.parse(docker('image', 'inspect', targetImage))[0].Id;
    assert.equal((await readFile(arm + '.migrations', 'utf8')).trim().split(/\n/).length, 1, 'only one migration run');
    assert.equal((await node()).cluster_id, before.cluster_id);
    assert.equal(inspect(server).Image, rollback ? initialImage : signedImage);
    assert.equal(command('version'), rollback ? oldVersion : version);
    assert.equal(inspect(database).Image, pgBefore.Image, 'upgrade leaves the PostgreSQL image unchanged');
    if (rollback) {
      assert.notEqual(databaseVolume(), volumeBefore, 'restored database uses a fresh volume');
      assert.notEqual(inspect(server).Mounts.find(mount => mount.Destination === '/data').Name, filesBefore);
      docker('volume', 'inspect', volumeBefore, filesBefore);
      assert.equal(applied(), '0', 'the old binary sees the pre-upgrade migration history');
    } else {
      assert.equal(inspect(database).Id, pgBefore.Id);
      assert.equal(applied(), '1');
    }
    await until(async () => {
      const session = new Session(port, (await node()).certificates.ca);
      await session.ok('POST', '/api/sessions', { email, password });
      const me = await session.ok('GET', '/api/me');
      assert(me.workspaces.some(item => item.id === workspace));
      assert.deepEqual(await session.ok('GET', dataPath), payload);
      await session.ok('POST', '/api/workspaces', { name: 'Writes reopened', slug: 'after-upgrade' });
      return true;
    }, 'read the original data and accept a new write through the public entry');
    console.log(`PASS ${label}`);
  } catch (error) {
    let journal;
    try { journal = status() ?? null; }
    catch (statusError) { journal = { error: statusError.message }; }
    console.error(`Upgrade evidence for ${label}: ${JSON.stringify({
      cli: processUnderTest?.diagnostics() ?? null, journal,
    }).replace(/setup=\w+/g, 'setup=[redacted]')}`);
    const diagnostics = [launcher, server, database, migrator].map(name => {
      const logs = run(realDocker, ['logs', '--tail', '60', name]);
      return (logs.stdout ?? '') + (logs.stderr ?? '');
    });
    console.error(diagnostics.join('\n').replace(/setup=\w+/g, 'setup=…'));
    throw error;
  } finally {
    processUnderTest?.child.kill('SIGKILL');
    await rm(arm, { force: true });
    run(realDocker, ['rm', '-f', launcher]);
    for (const name of clusterContainers) run(realDocker, ['rm', '-f', name]);
    const ids = new Set(baseVolumes);
    if (existsSync(nodeFile)) {
      const cluster = (await node()).cluster_id;
      for (const id of docker('volume', 'ls', '--quiet', '--filter', `label=ferry.cluster_id=${cluster}`).split(/\s+/)) {
        if (id) ids.add(id);
      }
    }
    for (const id of ids) run(realDocker, ['volume', 'rm', id]);
  }
}

async function mixedRaft(registryPort, next, oldImage, targetImage, targetNode) {
  const network = 'ferry-upgrade-' + suffix;
  const inner = image => image.replace(/^127\.0\.0\.1:\d+\//, 'registry:5000/');
  const offline = await bundle('signed-three-hosts', next, inner(targetImage), inner(targetNode));
  const offlineOnHost = '/var/lib/ferry-upgrade-offline';
  const recipe = [
    'FROM ' + mirror + '/docker:28-dind AS docker',
    'FROM ' + mirror + '/ubuntu:24.04',
    'RUN apt-get update -q && apt-get install -yq --no-install-recommends iptables ca-certificates procps',
    'COPY --from=docker /usr/local/bin/ /usr/local/bin/',
    'COPY ferry /usr/local/bin/ferry',
    'COPY docker /usr/local/sbin/docker',
    'ENV FERRY_UPGRADE_TEST_DOCKER=/usr/local/bin/docker',
    'ENTRYPOINT ["/usr/local/bin/dind", "/usr/local/bin/dockerd", "--insecure-registry", "registry:5000"]',
  ].join('\n');
  const machineImage = await buildImage(registryPort, 'raft-host', recipe, { ferry: oldRunner, docker: faultDriver });
  const machines = [];
  try {
    docker('network', 'create', network);
    docker('network', 'connect', '--alias', 'registry', network, registry);
    for (let index = 0; index < 3; index++) {
      const name = network + '-' + index, state = join(work, name), arm = join(state, 'fault');
      await mkdir(state, { mode: 0o700 });
      const args = ['cluster', '--state-dir', state];
      const call = (...words) => docker('exec', name, ...words);
      const ferry = (...words) => call('ferry', ...args, ...words);
      const start = (...words) => launch(realDocker, ['exec', name, 'ferry', ...args, ...words]);
      const status = () => JSON.parse(ferry('status', '--json'));
      docker('run', '--detach', '--name', name, '--hostname', name, '--init', '--privileged',
        '--network', network, '--volume', '/var/lib/docker',
        '--mount', 'type=bind,src=' + state + ',dst=' + state,
        '--env', 'FERRY_CLUSTER_UPDATE_PUBLIC_KEY=' + testPublicKey,
        '--env', 'FERRY_UPGRADE_TEST_ARM=' + arm,
        '--env', 'FERRY_SERVER_IMAGE=' + inner(oldImage), machineImage);
      const ip = inspect(name).NetworkSettings.Networks[network].IPAddress;
      machines.push({ name, state, arm, ip, call, must: call, ferry, start, status });
      await until(() => call('docker', 'version'), name + ' Docker', 90);
      const joinArgs = [];
      if (index) {
        const file = '/run/ferry-upgrade-join.token';
        const { name: firstName, state: firstState } = machines[0];
        const token = await until(() => {
          const result = run(realDocker, ['exec', firstName, 'ferry', 'cluster', '--state-dir', firstState, 'token']);
          // The first Server can restart after registration. A refused connection never reached the endpoint.
          if (result.status !== 0 && result.stderr?.includes('Connection refused (os error 111)')) return undefined;
          return result;
        }, 'initial member can issue a join token', 45);
        assert.equal(token.status, 0, String(token.error || token.stderr));
        must(realDocker, ['exec', '-i', name, 'sh', '-ec', 'umask 077; cat > "$1"; test -s "$1"', 'sh', file],
          { input: token.stdout.trim() + '\n' });
        joinArgs.push('--join', machines[0].ip, '--token', file);
      }
      const boot = start('start', '--foreground', '--private-ip', ip, ...joinArgs);
      let observed;
      try {
        await until(() => {
          const { code, signal, spawnError } = boot.diagnostics();
          if (code !== null || signal !== null || spawnError) return true;
          observed = status();
          return observed.phase === 'committed' && observed.node?.membership?.state === 'ready';
        }, name + ' registered', 400);
        assert.equal(observed?.phase, 'committed', name + ' exited before committing installation');
        assert.equal(observed.node?.membership?.state, 'ready', name + ' exited before registration');
      } catch (error) {
        const details = {
          launcher: boot.diagnostics(),
          phase: observed?.phase,
          membership: observed?.node?.membership,
          database: observed?.node?.database,
          channel: observed?.node?.channel,
          activation: observed?.node?.activation,
        };
        console.error(`Join evidence for ${name}: ${JSON.stringify(details).replace(/setup=\w+/g, 'setup=[redacted]')}`);
        throw error;
      }
    }
    const [primary, ...followers] = machines;
    const raft = () => primary.status().node.failover;
    const readState = (host, ...parts) => host.call('cat', join(host.state, ...parts));
    const node = JSON.parse(readState(primary, 'cluster', 'node.json'));
    const token = await until(() => readState(primary, 'setup-link').match(/#setup=(\w{64})/)?.[1],
      'the three-host cluster writes the setup link', 60);
    const session = new Session(443, node.certificates.ca, primary.ip);
    await until(async () => {
      const reply = await session.send('GET', '/api/ready');
      return reply.status === 200 && reply.json?.ready === true && reply.json.cluster_id === node.cluster_id;
    }, 'the three-host cluster serves the setup form', 45);
    await session.ok('POST', '/api/setup', {
      name: 'Upgrade administrator', email: 'raft-upgrade@example.test',
      password: 'Upgrade-test-password', token,
    });
    for (const host of machines) {
      await until(() => host.status().node?.activation?.state === 'ready', host.name + ' serves Ferry', 180);
      for (const image of [targetImage, targetNode]) host.call('docker', 'pull', inner(image));
      docker('cp', offline, `${host.name}:${offlineOnHost}`);
      host.call('sh', '-ec', 'for f in cluster-update.json cluster-update.json.sig ferry-runner; do test -s "$1/$f"; done',
        'sh', offlineOnHost);
    }
    // The offline disk check runs the PostgreSQL image with --pull never on every host.
    await waitForReplicas(primary, followers, 180);
    const original = await until(() => {
      const status = raft();
      return status?.reachable && status.voters.length === 3 && status;
    }, 'original three-voter Raft group', 180);
    const progress = () => JSON.parse(readState(primary, 'cluster', 'upgrade.json')).progress;
    primary.call('sh', '-ec', 'printf migrate > "$1"', 'sh', primary.arm);
    const upgrade = primary.start('upgrade', version, '--offline', offlineOnHost, '--confirm-local-backup');
    try {
      const reached = await until(() => {
        const { code, signal, spawnError } = upgrade.diagnostics();
        if (code !== null || signal !== null || spawnError) return 'exited';
        return primary.call('cat', primary.arm + '.reached') === 'migrate';
      }, 'three-host migration committed', 300);
      assert.equal(reached, true, 'upgrade exited before holding the migration response');
    } catch (error) {
      reportUpgradeFailure(primary.name, primary.state, upgrade);
      throw error;
    }
    const interrupted = progress().step;
    for (const host of followers) docker('pause', host.name);
    await until(() => !raft().reachable, 'Raft loses the majority', 25);
    primary.call('rm', primary.arm);
    assert.notEqual((await upgrade.done).code, 0, 'upgrade stops without the majority');
    const stopped = progress();
    assert(stopped.step <= interrupted + 1 && !stopped.writes_allowed);
    assert.deepEqual(raft().voters, original.voters);
    for (const host of followers) docker('unpause', host.name);
    await until(() => raft().reachable, 'original Raft majority returns');
    const resumed = primary.start('upgrade', '--continue');
    const versions = () => machines.map(host => {
      const journal = JSON.parse(readState(host, 'cluster-versions.json'));
      return journal.current?.version ?? journal.initial;
    });
    let mixed;
    try {
      await until(() => {
        const observed = versions();
        const [databaseVersion, ...others] = observed;
        const status = raft();
        mixed = { versions: observed, reachable: status?.reachable, voterCount: status?.voters?.length };
        return databaseVersion === oldVersion && others.includes(version) && status?.reachable;
      }, 'Raft serves a majority with both node versions', 360);
    } catch (error) {
      console.error(`Mixed-version Raft evidence: ${JSON.stringify({ expected: { oldVersion, version }, observed: mixed })}`);
      reportUpgradeFailure(primary.name, primary.state, resumed);
      throw error;
    }
    const result = await resumed.done;
    assert.equal(result.code, 0, result.output);
    assert.deepEqual(versions(), [version, version, version]);
    assert.deepEqual(raft().voters, original.voters);
    assert.deepEqual(raft().record.primary, original.record.primary);
    assert.equal(progress().outcome, 'continued');
    console.log('PASS three hosts stop on majority loss and continue through mixed node versions');
  } finally {
    for (const host of machines) {
      run(realDocker, ['unpause', host.name]);
      run(realDocker, ['rm', '-f', '-v', host.name]);
    }
    run(realDocker, ['network', 'disconnect', network, registry]);
    run(realDocker, ['network', 'rm', network]);
  }
}

async function enableProtection(first, standbys) {
  const firstId = first.status().node.id;
  const standbyIds = standbys.map(machine => machine.status().node.id);
  const initial = await until(() => {
    const status = first.status().node.failover;
    return status?.reachable && status.voters.length === 3 && status.record?.primary &&
      status.record.listed[firstId]?.replica_id === status.record.primary.replica_id && status;
  }, 'three voters on the original primary before enabling protection');
  const { epoch, primary } = initial.record;
  const clusterId = first.state().cluster_id;
  const unprotectedBaseline = () => {
    const current = first.status().node.failover;
    const node = first.state();
    return node.cluster_id === clusterId && node.protection_intent === false && current?.reachable &&
      current.record?.phase === 'active' && current.record.epoch === epoch &&
      !current.record.protected && !current.record.maintenance &&
      current.record.primary?.replica_id === primary.replica_id &&
      current.record.listed[firstId]?.replica_id === primary.replica_id &&
      current.voters.length === initial.voters.length &&
      current.voters.every((voter, index) => voter === initial.voters[index]);
  };
  const eligibilityErrors = [deploymentEn, deploymentZh]
    .map(messages => `Error: ${messages['deployment.runner.protectNeedsThree']}`);

  for (let retry = 0; ; retry++) {
    const replicas = await waitForReplicas(first, standbys, 180);
    const standbyLogins = replicas.map(({ copyId }) => `r_${copyId}`);
    await until(() => {
      const { grants } = first.state().replicas;
      for (const [index, id] of standbyIds.entries()) {
        const grant = grants[id];
        assert(grant?.id === replicas[index].copyId && grant.ready && !grant.retiring,
          `${standbys[index].name} has a ready grant for its streaming copy`);
      }
      const caughtUp = readDatabase(first, primaryDatabase, `
        select application_name from pg_stat_replication
        cross join (select pg_current_wal_flush_lsn() as primary_lsn) primary_position
        where state = 'streaming' and flush_lsn >= primary_lsn and replay_lsn >= primary_lsn
      `).split('\n');
      assert.deepEqual(caughtUp.sort(), [...standbyLogins].sort());
      return true;
    }, 'both standby voters have ready grants and flush and replay the primary WAL', 90);
    assert(unprotectedBaseline(), 'the original unprotected primary still owns the three-voter cluster');
    const result = await first.cluster(['protect']);
    if (result.status === 0) return initial.voters;
    const error = `${first.name} protect: ${result.stderr}\n${result.stdout}`;
    assert(retry < 3 && result.status === 1 && eligibilityErrors.includes(result.stderr.split(/\r?\n/, 1)[0]) &&
      unprotectedBaseline(), error);
    console.warn(`${first.name}: protect reported unavailable voters or standbys before recording intent, retrying (${retry + 1}/3)`);
    await sleep(500);
  }
}

async function protectedUpgrade(next, targetImage, unreadyImage, targetNode) {
  const lab = await machineLab('protected-upgrade');
  const { Machine, at, id, person, setCa } = lab;
  const machines = [11, 12, 13].map(n => new Machine(n, ['private', 'public']));
  const [first, primary, third] = machines;
  const state = '/var/lib/ferry-cluster';
  const continueBundle = '/var/lib/ferry-protected-continue';
  const restoreBundle = '/var/lib/ferry-protected-restore';
  const verifyBundle = (machine, path) => machine.must('sh', '-ec',
    'for f in cluster-update.json cluster-update.json.sig ferry-runner; do test -s "$1/$f"; done',
    'sh', path);
  const cluster = async (machine, ...args) => {
    const result = await machine.cluster(args);
    assert.equal(result.status, 0, `${machine.name} ${args.join(' ')}: ${result.stderr}\n${result.stdout}`);
    return result.stdout.trim();
  };
  const memberId = machine => machine.status().node.id;
  const record = () => first.status().node.failover?.record;
  const protectedRecord = (machine, after = 0) => until(() => {
    const current = record();
    return current?.protected && current.phase === 'active' && current.epoch > after &&
      current.listed[memberId(machine)]?.replica_id === current.primary.replica_id &&
      Object.keys(current.listed).length === 3 && current;
  }, `${machine.name} is primary with three protected copies`, 300);
  const primaryContainer = () => {
    const names = primary.must('docker', 'ps', '--format', '{{.Names}}').split('\n');
    return names.find(name => (name === primaryDatabase || replicaName.test(name)) &&
      readDatabase(primary, name, 'select pg_is_in_recovery()') === 'f');
  };
  const mountedVolume = name => primary.must('docker', 'container', 'inspect', '--format',
    '{{range .Mounts}}{{if eq .Destination "/var/lib/postgresql/data"}}{{.Name}}{{end}}{{end}}', name);
  const migration = `select count(*) from seaql_migrations where version = '${schema}'`;
  const upgrade = (machine, offline) => launch(realDocker, ['exec', machine.name,
    'ferry', 'cluster', 'upgrade', version, '--offline', offline, '--confirm-local-backup']);
  const outcome = () => primary.status().upgrade?.outcome;
  let operation;
  let failed = false;
  try {
    await lab.prepare();
    const port = docker('port', `registry-${id}`, '5000/tcp').split(':').at(-1);
    async function publish(image) {
      const name = image.split('/').at(-1).split('@')[0];
      const repository = `127.0.0.1:${port}/${name}`;
      const tag = `${repository}:test`;
      docker('tag', image, tag);
      await until(() => run(realDocker, ['push', tag]).status === 0, `publish ${name} to the machine lab`);
      const digest = JSON.parse(docker('image', 'inspect', tag))[0].RepoDigests
        .find(ref => ref.startsWith(`${repository}@`));
      assert(digest, `${name} has a registry digest`);
      return digest.replace(repository, `registry:5000/${name}`);
    }
    const goodImage = await publish(targetImage);
    const badImage = await publish(unreadyImage);
    const nodeImage = await publish(targetNode);
    const good = await bundle('protected-continue', next, goodImage, nodeImage);
    const bad = await bundle('protected-restore', next, badImage, nodeImage);
    for (const machine of machines) {
      machine.create([`FERRY_CLUSTER_UPDATE_PUBLIC_KEY=${testPublicKey}`,
        ...(machine === first ? ['FERRY_SERVER_IMAGE=registry:5000/server:test'] : [])]);
      await until(() => machine.exec('docker', 'version').status === 0, `Docker runs on ${machine.name}`, 90);
      const args = ['--private-ip', at('private', machine.n), '--public-ip', at('public', machine.n)];
      if (machine === first) {
        machine.start(args);
        await machine.ready(400);
        const { certificates, cluster_id: clusterId } = machine.state();
        setCa(certificates.ca);
        const token = await until(() => machine.must('cat', `${state}/setup-link`).match(/#setup=(\w{64})/)?.[1],
          `${machine.name} writes the setup link`, 60);
        // The local journal can report ready before the HTTPS entry restores its upstream.
        await until(async () => {
          const reply = await machine.send('GET', '/api/ready');
          return reply.status === 200 && reply.json?.ready === true && reply.json.cluster_id === clusterId;
        }, `${machine.name} serves the intended cluster through its HTTPS entry`, 45);
        await machine.ok('POST', '/api/setup', { ...person, token });
      } else {
        machine.writeJoinToken(await cluster(first, 'token'));
        machine.start([...args, '--join', at('public', first.n), '--token', joinTokenFile]);
        await machine.ready(400);
        machine.start(args);
      }
      for (const image of [goodImage, badImage, nodeImage]) machine.must('docker', 'pull', image);
      for (const [source, into] of [[good, continueBundle], [bad, restoreBundle]]) {
        docker('cp', source, `${machine.name}:${into}`);
        verifyBundle(machine, into);
      }
    }
    await Promise.all(machines.map(machine => machine.working()));
    const voters = await enableProtection(first, [primary, third]);
    const beforeSwitch = await protectedRecord(first);
    await cluster(third, 'failover', String(memberId(primary)));
    const before = await protectedRecord(primary, beforeSwitch.epoch);
    const slug = `before-fence-${id}`;
    const beforeCookies = await until(() => lab.login(third), 'login through the switched primary');
    await third.ok('POST', '/api/workspaces', { name: slug, slug }, beforeCookies);
    await primary.working();
    const fileVolumeMarker = primary.must('docker', 'exec', server, 'sh', '-ec', `
      cd /data
      for path in cluster-files/legacy-import-v1 assets artifacts value-files; do
        if [ -e "$path" ] || [ -L "$path" ]; then
          echo "Unexpected legacy storage entry: $path" >&2
          exit 1
        fi
      done
      cat cluster-files/volume
    `);
    const [fileCluster, fileMember, fileVolume, ...extra] = fileVolumeMarker.split('/');
    assert.equal(fileCluster, primary.state().cluster_id, 'the promoted file volume belongs to this cluster');
    assert.equal(fileMember, String(memberId(primary)), 'the promoted file volume belongs to this member');
    assert.match(fileVolume, /^[a-f0-9]{32}$/, 'the promoted file volume has an identity');
    assert.deepEqual(extra, [], 'the promoted file volume marker has exactly three components');
    primary.must('docker', 'exec', server, 'mkdir', '/data/assets');
    try {
      const blocked = await primary.cluster(['backup']);
      assert(blocked.status > 0 && blocked.status !== 124, 'a legacy directory requires a completed import');
      assert.match(blocked.stderr, /legacy storage entry \/data\/assets requires a completed import/);
    } finally {
      primary.must('docker', 'exec', server, 'rmdir', '/data/assets');
    }
    const originalVolume = mountedVolume(primaryContainer());
    assert(originalVolume, 'the switched primary uses an identifiable volume');

    verifyBundle(first, restoreBundle);
    verifyBundle(primary, restoreBundle);
    const wrongHost = await first.cluster(['upgrade', version, '--offline', restoreBundle, '--confirm-local-backup']);
    assert(wrongHost.status > 0 && wrongHost.status !== 124, 'the original database host cannot drive the upgrade');
    operation = upgrade(primary, restoreBundle);
    const migrated = await until(() => {
      const { code, signal, spawnError } = operation.diagnostics();
      if (code !== null || signal !== null || spawnError) return 'exited';
      const name = primaryContainer();
      if (!name || readDatabase(primary, name, migration) !== '1') return false;
      assert.equal(readDatabase(primary, name, 'show synchronous_commit'), 'on');
      assert.match(readDatabase(primary, name, 'show synchronous_standby_names'), /^ANY 1\s*\(/i);
      return true;
    }, 'the admin migration runs with synchronous protection');
    assert.equal(migrated, true, 'upgrade exited before observing the protected migration');
    assert.equal((await third.send('POST', '/api/workspaces', { name: 'Fenced', slug: `fenced-${id}` }, beforeCookies)).status, 503);
    const blockedSwitch = await third.cluster(['failover', String(memberId(first))]);
    assert(blockedSwitch.status > 0 && blockedSwitch.status !== 124,
      'manual switch is refused while maintenance owns the fence');
    for (const args of [['backup'], ['pause'], ['remove', memberId(third)]]) {
      const blocked = await primary.cluster(args.map(String));
      assert(blocked.status > 0 && blocked.status !== 124, `${args[0]} is refused during maintenance`);
    }
    assert.equal(record().epoch, before.epoch);
    await until(() => outcome() === 'back', 'the unhealthy target rolls back by restoring its backup', 540);
    await operation.done;
    const restored = await protectedRecord(primary, before.epoch);
    assert.notEqual(mountedVolume(primaryContainer()), originalVolume, 'the restore mounts a fresh database volume');
    assert.equal(readDatabase(primary, primaryContainer(), migration), '0');
    const oldCopies = new Set(Object.values(before.listed).map(copy => copy.replica_id));
    for (const copy of Object.values(restored.listed)) assert(!oldCopies.has(copy.replica_id), 'every restored-history copy has a fresh identity');
    for (const machine of machines) {
      const copy = restored.listed[memberId(machine)];
      const name = machine === primary ? primaryContainer() : `ferry-cluster-replica-${copy.replica_id}`;
      assert.equal(readDatabase(machine, name, `select slug from workspaces where slug = '${slug}'`), slug);
    }

    verifyBundle(primary, continueBundle);
    operation = upgrade(primary, continueBundle);
    await until(() => outcome() === 'continued', 'the healthy target completes the protected upgrade', 540);
    const result = await operation.done;
    assert.equal(result.code, 0, result.output);
    assert.deepEqual(first.status().node.failover.voters, voters);
    assert.equal((await protectedRecord(primary)).epoch, restored.epoch);
    assert.equal(readDatabase(primary, primaryContainer(), migration), '1');
    for (const machine of machines) assert.equal(await cluster(machine, 'version'), version);
    const cookies = await until(() => lab.login(first), 'login after the protected upgrade');
    await first.ok('POST', '/api/workspaces', { name: 'Writes reopened', slug: `after-upgrade-${id}` }, cookies);
    lab.passed('a switched primary restores and upgrades with three protected machines');
  } catch (error) {
    failed = true;
    if (operation) reportUpgradeFailure(primary.name, state, operation);
    lab.logs();
    throw error;
  } finally {
    operation?.child.kill('SIGKILL');
    await lab.close(failed);
  }
}

try {
  for (const name of clusterContainers) assert.notEqual(run(realDocker, ['container', 'inspect', name]).status, 0, name);
  for (const name of baseVolumes) assert.notEqual(run(realDocker, ['volume', 'inspect', name]).status, 0, name);
  const next = await buildTarget();
  const registryPort = await freePort('0.0.0.0');
  docker('run', '--detach', '--name', registry, '--publish', `127.0.0.1:${registryPort}:5000`, `${mirror}/registry:2`);
  const bin = join(work, 'bin');
  await mkdir(bin);
  await writeFile(join(bin, 'docker'), faultDriver, { mode: 0o755 });
  const nodeFiles = binary => ({ ferry: binary, 'docker-real': realDocker, docker: faultDriver });
  const oldNode = await buildImage(registryPort, 'old-node', nodeBuild, nodeFiles(oldRunner));
  const newNode = await buildImage(registryPort, 'new-node', nodeBuild, nodeFiles(next('ferry-runner')));
  const oldImage = await buildImage(registryPort, 'old-server', serverBuild, { 'ferry-server': oldServer });
  const newImage = await buildImage(registryPort, 'new-server', serverBuild, { 'ferry-server': next('ferry-server') });
  const unreadyImage = await buildImage(registryPort, 'unready-server', serverBuild + `
COPY unready /usr/local/bin/unready
ENTRYPOINT ["/usr/local/bin/unready"]
`, {
    'ferry-server': next('ferry-server'),
    unready: '#!/bin/sh\ncase "$1" in admin|--version) exec /usr/local/bin/ferry-server "$@";; *) exec sleep 1800;; esac\n',
  });
  const good = await bundle('signed', next('ferry-runner'), newImage, newNode);
  const bad = await bundle('signed-unready', next('ferry-runner'), unreadyImage, newNode);
  await scenario({ label: 'signed upgrade', oldNode, oldImage, targetImage: newImage, offline: good });
  await scenario({ label: 'interrupted upgrade', oldNode, oldImage, targetImage: newImage, offline: good, interrupted: true });
  await scenario({ label: 'unready server rolls back', oldNode, oldImage, targetImage: unreadyImage, offline: bad, rollback: true });
  await mixedRaft(registryPort, next('ferry-runner'), oldImage, newImage, newNode);
  await protectedUpgrade(next('ferry-runner'), newImage, unreadyImage, newNode);
} finally {
  run(realDocker, ['rm', '-f', '--volumes', registry]);
  await rm(work, { recursive: true, force: true });
}
