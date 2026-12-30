/** Linux, root, Docker, systemd, and the built Ferry binaries. Run on an empty host. */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { cp, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { request } from 'node:https';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { builtBinary, freePort } from '../lib/env.mjs';

assert.equal(process.platform, 'linux');
assert.equal(process.getuid(), 0);
const suffix = randomBytes(4).toString('hex');
const service = `ferry-backup-test-${suffix}`;
const state = join('/var/lib', service);
const work = await mkdtemp(join(tmpdir(), 'ferry-backup-'));
const address = Object.values(networkInterfaces()).flat().find(item => item.family === 'IPv4' && !item.internal).address;
const port = await freePort('0.0.0.0');
const clusterPort = await freePort('0.0.0.0');
const registryPort = await freePort('0.0.0.0');
const registry = `registry-${suffix}`;
const mirror = process.env.FERRY_TEST_REGISTRY || 'mirror.gcr.io/library';
const image = `127.0.0.1:${registryPort}/ferry:backup-test`;
const executable = builtBinary('ferry-runner');
const env = { ...process.env, FERRY_SERVER_IMAGE: image, LC_ALL: 'C' };
const cli = (...args) => ['cluster', ...args, '--name', service];
const startArgs = ['start', '--private-ip', address, '--port', String(port), '--cluster-port', String(clusterPort)];
const pg = 'ferry-cluster-database';
const server = 'ferry-cluster-ferry';
const volumes = ['ferry-cluster-database-1', 'ferry-cluster-data-1'];
const source = join(work, 'repository');
const pass = join(work, 'passphrase');
const recovery = join(work, 'recovery');
const nodeFile = join(state, 'cluster', 'node.json');
const person = { name: 'Backup administrator', email: 'backup@example.test', password: 'Backup-fixture-password' };

const run = (cmd, args, timeout = 240_000) =>
  spawnSync(cmd, args, { encoding: 'utf8', env, timeout, windowsHide: true });
function must(cmd, ...args) {
  const result = run(cmd, args);
  assert.equal(result.status, 0, `${cmd} ${args[0]}: ${result.error || result.stderr || result.stdout}`);
  return result.stdout.trim();
}
const docker = (...args) => must('docker', ...args);
const ferry = (...args) => must(executable, ...cli(...args));
const sql = statement => docker('exec', pg, 'psql', '-U', 'postgres', '-d', 'ferry', '-v', 'ON_ERROR_STOP=1', '-Atc', statement);
const node = async () => JSON.parse(await readFile(nodeFile, 'utf8'));
async function until(check, description, timeout = 90, interval = 350) {
  let last;
  const end = Date.now() + timeout * 1000;
  while (Date.now() < end) {
    try {
      const result = await check();
      if (result) return result;
    } catch (error) { last = error; }
    await sleep(interval);
  }
  throw new Error(description, { cause: last });
}

class Session {
  cookies = new Map();
  constructor(ca) { this.ca = ca; }
  async send(method, path, body, type) {
    const bytes = body === undefined ? undefined : Buffer.isBuffer(body) ? body : Buffer.from(JSON.stringify(body));
    return new Promise((resolve, reject) => {
      const req = request({
        host: address, port, path, method, ca: this.ca, agent: false, timeout: 5000,
        headers: {
          'x-ferry-request': '1',
          'accept-language': 'en-US',
          cookie: [...this.cookies].map(pair => pair.join('=')).join('; '),
          ...(bytes && { 'content-type': type || 'application/json', 'content-length': bytes.length }),
        },
      }, res => {
        const parts = [];
        res.on('data', part => parts.push(part));
        res.on('error', reject);
        res.on('end', () => {
          for (const value of res.headers['set-cookie'] || []) {
            const cookie = value.split(';')[0];
            const at = cookie.indexOf('=');
            this.cookies.set(cookie.slice(0, at), cookie.slice(at + 1));
          }
          const data = Buffer.concat(parts);
          let json;
          try { json = JSON.parse(data.toString()); } catch { /* binary or HTML */ }
          resolve({ status: res.statusCode, bytes: data, json });
        });
      });
      req.on('error', reject);
      req.on('timeout', () => req.destroy(new Error('no response')));
      req.end(bytes);
    });
  }
  async ok(...args) {
    const answer = await this.send(...args);
    assert(answer.status >= 200 && answer.status < 300, `${args[0]} ${args[1]}: ${answer.status} ${answer.bytes.toString()}`);
    return answer.json ?? answer.bytes;
  }
}

let calls = 0;
const counter = createServer((_, response) => {
  calls += 1;
  response.writeHead(204).end();
});
await new Promise(resolve => counter.listen(0, '0.0.0.0', resolve));
const webhook = `http://${address}:${counter.address().port}/received`;
let ownsCluster = false;
let interrupted;
function stopCluster() {
  run('systemctl', ['stop', service]);
  for (const name of [
    server, `${server}.previous`, pg, 'ferry-cluster-backup-admin',
    'ferry-cluster-backup-dump', 'ferry-cluster-restore-postgres', 'ferry-cluster-drill-postgres',
  ]) {
    run('docker', ['rm', '-f', name]);
  }
  for (const volume of volumes) {
    if (run('docker', ['volume', 'inspect', volume]).status === 0) docker('volume', 'rm', volume);
  }
}

try {
  for (const name of [server, pg]) assert.notEqual(run('docker', ['container', 'inspect', name]).status, 0);
  for (const volume of volumes) assert.notEqual(run('docker', ['volume', 'inspect', volume]).status, 0);
  ownsCluster = true;
  docker('run', '-d', '--name', registry, '-p', `127.0.0.1:${registryPort}:5000`, `${mirror}/registry:2`);
  await cp(builtBinary('ferry-server'), join(work, 'ferry-server'));
  await writeFile(join(work, 'Dockerfile'), `FROM ${mirror}/ubuntu:24.04
RUN groupadd --gid 10001 ferry && useradd --uid 10001 --gid ferry --no-create-home ferry && mkdir /data && chown ferry:ferry /data
COPY ferry-server /usr/local/bin/ferry-server
ENV FERRY_DATA_DIR=/data FERRY_BIND=0.0.0.0:4290 FERRY_SERVER_MODE=true
USER 10001:10001
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/ferry-server"]
`);
  docker('build', '-q', '-t', image, work);
  await until(() => run('docker', ['push', image]).status === 0, 'publish fixture image');
  const installed = ferry(...startArgs);
  const before = await node();
  const browser = new Session(before.certificates.ca);
  await browser.ok('POST', '/api/setup', { ...person, token: installed.match(/#setup=(\w{64})/)[1] });
  // Registration can replace the bootstrap server even after it has served setup.
  await until(async () => {
    const { phase, node: member } = JSON.parse(ferry('status', '--json'));
    if (phase !== 'committed' || member?.activation.state !== 'ready') return false;
    const runningMember = docker('exec', server, 'printenv', 'FERRY_CLUSTER_MEMBER');
    return runningMember === member.id && (await browser.ok('GET', '/api/ready')).ready === true;
  }, 'the registered cluster server accepts writes after setup');
  const workspace = (await browser.ok('POST', '/api/workspaces', { name: 'Backup workspace', slug: 'backup-workspace' })).id;
  const root = `/api/workspaces/${workspace}`;
  const graph = { engine: 'ferry-graph', schema: 1, nodes: [{ id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1, params: { input_schema: { type: 'object', properties: {} } }, position: [0, 0] }], connections: [] };
  const workflow = (await browser.ok('POST', root + '/workflows', { name: 'Backed up file', definition: JSON.stringify(graph) })).id;
  const assets = `${root}/workflows/${workflow}/assets`;
  const payload = randomBytes(128 * 1024 + 17);
  const boundary = randomBytes(16).toString('hex');
  const upload = Buffer.concat([
    Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="backup.bin"\r\nContent-Type: application/octet-stream\r\n\r\n`),
    payload, Buffer.from(`\r\n--${boundary}--\r\n`),
  ]);
  const { asset } = await browser.ok('POST', assets, upload, `multipart/form-data; boundary=${boundary}`);
  const variable = (await browser.ok('POST', root + '/variables', {
    name: 'BACKUP_SECRET', scope: 'global', scope_ref: '0', kind: 'secret', value: 'fixture-backup-secret',
  })).id;
  const host = (await browser.ok('POST', root + '/nodes', { name: 'Offline fixture', connection: 'runner' })).id;
  const alert = (await browser.ok('POST', root + '/alert-rules', {
    name: 'Count deliveries', target_kind: 'host', target_ref: host, metric: 'offline', threshold: 0, enabled: false, webhook,
  })).id;
  const job = (await browser.ok('POST', root + '/cron-jobs', {
    name: 'Count work', scope: 'host', schedule: '0 0 1 1 *', timezone: 'UTC', enabled: false,
    action: 'command', target_kind: 'host', target_ref: host, command: `curl -fsS "${webhook}"`, timeout_seconds: 10,
  })).id;
  const queued = (await browser.ok('POST', `${root}/cron-jobs/${job}/runs`, {})).id;
  await writeFile(pass, 'test-only recovery passphrase\n', { mode: 0o600 });
  ferry('recovery-file', 'export', '--output', recovery, '--passphrase-file', pass);
  assert.equal((await stat(recovery)).mode & 0o777, 0o600);

  // Freeze the business server before making the schedule due and restoring a queued fixture.
  docker('stop', server);
  sql(`UPDATE cron_jobs SET enabled=1,next_run_at=1 WHERE id=${job};
       UPDATE cron_runs SET state='queued',started_at=0,finished_at=0 WHERE id=${queued};
       UPDATE alert_rules SET enabled=1 WHERE id=${alert};`);
  assert.equal(calls, 0);
  const saved = ferry('backup', '--to', source).split(/\r?\n/).at(-1);
  assert.equal(dirname(saved), source);
  assert(existsSync(join(saved, 'manifest.json')));
  assert.equal(JSON.parse(ferry('status', '--json')).backup.outside_machine, false);

  // Stop the driver after the snapshot handshake. Feed its one-shot container a dump
  // with the same database contents and leave the publish acknowledgement absent.
  const incomplete = join(work, 'interrupted');
  const wrapper = join(work, 'bin');
  const stopped = join(work, 'driver-stopped');
  await mkdir(wrapper);
  await writeFile(join(wrapper, 'docker'), `#!/bin/sh
case " $* " in
  *" --name ferry-cluster-backup-dump "*)
    kill -STOP "$PPID"
    : > "$BACKUP_TEST_STOPPED"
    exit 73
    ;;
esac
exec "$BACKUP_TEST_DOCKER" "$@"
`, { mode: 0o700 });
  interrupted = spawn(executable, cli('backup', '--to', incomplete), {
    env: {
      ...env, PATH: `${wrapper}:${env.PATH}`, BACKUP_TEST_STOPPED: stopped,
      BACKUP_TEST_DOCKER: must('sh', '-c', 'command -v docker'),
    },
    stdio: 'ignore', windowsHide: true,
  });
  await until(() => existsSync(stopped), 'driver stopped before starting pg_dump', 30);
  const control = await until(async () => {
    const scratch = join(state, 'cluster', 'backup-work');
    for (const name of await readdir(scratch)) {
      const dir = join(scratch, name);
      if (name.startsWith('transfer-') && existsSync(join(dir, 'snapshot.json'))) {
        return dir;
      }
    }
  }, 'snapshot handshake', 30, 10);
  assert(!existsSync(join(control, 'publish.ready')));
  await cp(join(saved, 'database.dump'), join(control, 'database.dump'), { force: false, errorOnExist: true });
  await writeFile(join(control, 'dump.done'), '', { flag: 'wx' });
  await until(() => existsSync(join(control, 'payloads.done')), 'payloads durable before manifest');
  interrupted.kill('SIGKILL');
  docker('rm', '-f', 'ferry-cluster-backup-admin');
  interrupted = undefined;
  const abandoned = (await readdir(incomplete, { withFileTypes: true }))
    .find(item => item.isDirectory() && existsSync(join(incomplete, item.name, 'database.dump')));
  assert(abandoned);
  assert(!existsSync(join(incomplete, abandoned.name, 'manifest.json')));
  assert(existsSync(join(saved, 'manifest.json')));

  const wrongState = join(work, 'wrong-state');
  const wrong = join(work, 'wrong-recovery');
  await mkdir(join(wrongState, 'cluster'), { recursive: true });
  before.master_key = randomBytes(32).toString('hex');
  await writeFile(join(wrongState, 'cluster', 'node.json'), JSON.stringify(before), { mode: 0o600 });
  must(executable, 'cluster', 'recovery-file', 'export', '--state-dir', wrongState, '--output', wrong, '--passphrase-file', pass);
  const damaged = join(work, 'damaged');
  await cp(source, damaged, { recursive: true });
  const damagedBackup = join(damaged, saved.split('/').at(-1));
  await writeFile(join(damagedBackup, 'database.dump'), 'corrupt');

  stopCluster();
  await rm(state, { recursive: true, force: true });
  const restoreArgs = (backup, key) => [...startArgs, '--restore', backup, '--recovery', key, '--passphrase-file', pass];
  assert.notEqual(run('docker', ['container', 'inspect', pg]).status, 0, 'fixture PostgreSQL was removed before restore');
  for (const [name, backup, key] of [
    ['damaged dump', damagedBackup, recovery],
    ['incomplete backup', join(incomplete, abandoned.name), recovery],
    ['wrong recovery key', saved, wrong],
  ]) {
    const rejected = run(executable, cli(...restoreArgs(backup, key)));
    assert.ifError(rejected.error);
    assert.notEqual(rejected.status, 0, `${name}: bad restore refused`);
    const detail = rejected.stderr.trim().slice(-1500);
    assert(!existsSync(nodeFile), `${name}: bad restore does not publish node state. ${detail}`);
    assert.notEqual(run('docker', ['container', 'inspect', pg]).status, 0, `${name}: bad restore does not start PostgreSQL. ${detail}`);
    for (const volume of volumes) {
      assert.notEqual(run('docker', ['volume', 'inspect', volume]).status, 0, `${name}: bad restore does not create ${volume}. ${detail}`);
    }
  }

  console.log('PASS corrupt, incomplete, and wrong-key backups were refused without creating data');
  // A valid restore stages objects, loads and syncs PostgreSQL, and starts the service.
  const restore = run(executable, cli(...restoreArgs(saved, recovery)), 720_000);
  if (restore.status !== 0) {
    for (const [command, args] of [
      ['journalctl', ['-u', service, '-n', '60', '--no-pager']],
      ['docker', ['logs', '--tail', '40', 'ferry-cluster-restore-postgres']],
      ['docker', ['logs', '--tail', '40', server]],
    ]) {
      const result = run(command, args, 10_000);
      console.error(`${command} ${args.join(' ')}\n${(result.stdout || result.stderr || '').slice(-8000)}`);
    }
  }
  assert.equal(restore.status, 0, [restore.error, restore.stderr, restore.stdout].filter(Boolean).join('\n'));
  const fresh = await node();
  assert.notEqual(fresh.cluster_id, before.cluster_id);
  const restored = new Session(fresh.certificates.ca);
  async function assertIsolated() {
    assert.equal((await restored.ok('GET', '/api/ready')).restoring, true);
    assert.match((await restored.ok('GET', '/')).toString(), /Restore in isolation/);
    for (const [method, path] of [
      ['GET', '/api/runners/connect'], ['GET', '/api/client-updates'], ['GET', root + '/cron-jobs'],
      ['POST', '/api/sessions'], ['POST', '/api/repository-events/1'],
    ]) assert.equal((await restored.send(method, path)).status, 503);
    assert.notEqual((await restored.send('GET', '/api/restore')).status, 200);
    assert.equal(sql(`SELECT state FROM cron_runs WHERE id=${queued}`), 'queued');
    assert.equal(sql(`SELECT next_run_at FROM cron_jobs WHERE id=${job}`), '1');
    assert.equal(sql(`SELECT count(*) FROM alert_events WHERE rule_id=${alert}`), '0');
    assert.equal(calls, 0);
  }
  await until(() => restored.ok('GET', '/api/ready'), 'isolated server ready');
  await assertIsolated();
  for (const backup of [saved, damagedBackup]) {
    const rejected = run(executable, cli(...restoreArgs(backup, recovery)));
    assert.ifError(rejected.error);
    assert.equal(rejected.signal, null);
    assert.notEqual(rejected.status, 0, 'restore over an existing cluster is refused');
    assert.match(rejected.stderr, /Restore requires an empty host/);
    assert.equal((await node()).cluster_id, fresh.cluster_id);
    await assertIsolated();
  }
  docker('restart', server);
  await until(() => restored.ok('GET', '/api/ready'), 'isolated server restarted');
  await sleep(6500);
  await assertIsolated();

  await restored.ok('POST', '/api/restore/login', person);
  const { work: choices } = await restored.ok('GET', '/api/restore');
  assert(choices.find(choice => choice.id === 'cron_jobs')?.entries.some(entry => entry.id === `cron_jobs:${job}`));
  assert.deepEqual(choices.find(choice => choice.id === 'cron_runs')?.entries, []);
  assert.equal(choices.find(choice => choice.id === 'alert_rules')?.count, 1);
  assert.equal((await restored.send('POST', '/api/restore/release', { old_installation_off: false, resume: [] })).status, 400);
  await restored.ok('POST', '/api/restore/release', {
    old_installation_off: true, resume: ['alert_rules'],
  });
  await until(async () => {
    const ready = await restored.ok('GET', '/api/ready');
    return !ready.restoring && !ready.restore_released;
  }, 'normal server after release');
  await restored.ok('POST', '/api/sessions', person);
  assert.equal((await restored.ok('GET', root + `/workflows/${workflow}`)).name, 'Backed up file');
  assert.deepEqual(await restored.ok('GET', `${assets}/${asset.slice(7)}`), payload);
  assert.equal((await restored.ok('POST', root + `/variables/${variable}/disclosures`, {})).value, 'fixture-backup-secret');
  assert.equal(sql(`SELECT state FROM cron_runs WHERE id=${queued}`), 'failed');
  assert.equal(sql(`SELECT enabled FROM cron_jobs WHERE id=${job}`), '0');
  await until(() => calls === 1, 'approved alert delivers after release');
  console.log('PASS backup, refused restore, persistent isolation, release, and recovered data');
} finally {
  interrupted?.kill('SIGKILL');
  if (ownsCluster) {
    stopCluster();
    run('systemctl', ['disable', service]);
    await rm(`/etc/systemd/system/${service}.service`, { force: true });
    run('systemctl', ['daemon-reload']);
    await rm(state, { recursive: true, force: true });
  }
  run('docker', ['rm', '-f', registry]);
  counter.close();
  await rm(work, { recursive: true, force: true });
}
