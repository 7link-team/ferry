/**
 * Switch a protected PostgreSQL cluster under writes and recover an isolated copy
 * after quorum loss. Needs Linux, root, Docker, and built ferry binaries.
 */
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import deployment from '../../crates/server/src/i18n/deployment-en-US.json' with { type: 'json' };
import execution from '../../crates/server/src/i18n/execution-en-US.json' with { type: 'json' };
import runner from '../../crates/server/src/i18n/runner-en-US.json' with { type: 'json' };
import {
  docker, joinTokenFile, machineLab, primaryDatabase, readDatabase, replicaName,
  sleep, until, waitForReplicas,
} from '../lib/machines.mjs';

const lab = await machineLab('cluster-switch');
const { Machine, at, id, person, login, passed, setCa } = lab;
const hosts = [11, 12, 13, 14, 21, 22].map(n => new Machine(n, ['private', 'public']));
const [one, two, three, replacement, recoveryPrimary, survivor] = hosts;
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const memberId = machine => machine.status().node.id;
const recordAt = machine => machine.status().node.failover?.record;
const listed = record => Object.values(record.listed);
const isPrimary = (record, member) =>
  record?.primary != null && record.listed[member]?.replica_id === record.primary.replica_id;
const ready = async machine => (await machine.ok('GET', '/api/ready')).json;
const mustCluster = async (machine, args, input) => {
  const result = await machine.cluster(args, input);
  assert.equal(result.status, 0, `${machine.name} ${args.join(' ')}: ${result.stderr}\n${result.stdout}`);
  return result;
};

async function start(machine, initial) {
  const env = ['RUST_LOG=info,ferry_runner::cluster::failover=debug,ferry_runner::cluster::replica=debug'];
  if (initial) env.push('FERRY_SERVER_IMAGE=registry:5000/server:test');
  machine.create(env);
  await until(() => machine.exec('docker', 'version').status === 0, `Docker runs on ${machine.name}`, 60);
  machine.args = ['--private-ip', at('private', machine.n), '--public-ip', at('public', machine.n)];
}

async function joinToken(machine) {
  const deadline = Date.now() + 90_000;
  let result = await machine.cluster(['token']);
  // The initial plan can replace the Server after its first ready response.
  // A refused connection does not reach the endpoint that creates the token.
  while (result.status === 1 && !result.stdout.trim() &&
         result.stderr.trim() === 'Error: Connection refused (os error 111)' && Date.now() < deadline) {
    await sleep(300);
    result = await machine.cluster(['token']);
  }
  assert.equal(result.status, 0, `${machine.name} token: ${result.stderr}\n${result.stdout}`);
  return result.stdout.trim();
}

async function join(machine, via) {
  await start(machine, false);
  const token = await joinToken(via);
  machine.writeJoinToken(token);
  machine.start([...machine.args, '--join', at('public', via.n), '--token', joinTokenFile]);
  await machine.ready();
  machine.start(machine.args);
}

async function install(machine) {
  await start(machine, true);
  machine.start(machine.args);
  await machine.ready(400);
  setCa(machine.state().certificates.ca);
  return until(() => machine.must('cat', '/var/lib/ferry-cluster/setup-link').split('#setup=')[1]?.trim(),
    'the first node writes its setup link', 60);
}

async function databaseOn(machine, standby) {
  const names = machine.must('docker', 'ps', '--format', '{{.Names}}')
    .split('\n').filter(name => name === primaryDatabase || replicaName.test(name));
  for (const name of names) {
    if (readDatabase(machine, name, 'select pg_is_in_recovery()') === (standby ? 't' : 'f')) {
      return name;
    }
  }
  return false;
}

async function writeRow(machine, slug, cookies) {
  return machine.ok('POST', '/api/workspaces', { name: slug, slug }, cookies);
}

async function startFiles(machine, workspace, cookies) {
  const graph = {
    engine: 'ferry-graph', schema: 1, connections: [],
    nodes: [{
      id: 'start', name: 'Start', type: 'core.trigger.manual', type_version: 1,
      params: { input_schema: { type: 'object', properties: {} } }, position: [0, 0],
    }],
  };
  const { json } = await machine.ok('POST', `/api/workspaces/${workspace}/workflows`, {
    name: 'Switch fixture', definition: JSON.stringify(graph),
  }, cookies);
  return `/api/workspaces/${workspace}/workflows/${json.id}/assets`;
}

async function upload(machine, assets, name, cookies) {
  const bytes = randomBytes(128 * 1024 + 17);
  const boundary = randomBytes(12).toString('hex');
  const body = Buffer.concat([
    Buffer.from(`--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${name}.bin"\r\nContent-Type: application/octet-stream\r\n\r\n`),
    bytes, Buffer.from(`\r\n--${boundary}--\r\n`),
  ]);
  const { json } = await machine.ok('POST', assets, body, cookies, `multipart/form-data; boundary=${boundary}`);
  return { path: `${assets}/${json.asset.slice(7)}`, digest: hash(bytes), name, uploadedTo: machine.name };
}

async function expectAssets(machine, files, cookies, inspectFailure) {
  for (const file of files) {
    const { path, digest, name, uploadedTo } = file;
    try {
      const { bytes } = await machine.ok('GET', path, undefined, cookies);
      assert.equal(hash(bytes), digest, `${path} has the acknowledged bytes`);
    } catch (cause) {
      if (inspectFailure) {
        try {
          await inspectFailure(file);
        } catch (error) {
          console.error(`${machine.name}: asset diagnostics failed: ${error.message}`);
        }
      }
      throw new Error(`File ${name} acknowledged by ${uploadedTo} is unreadable from ${machine.name}`, { cause });
    }
  }
}

function recoveryFileInventory(machine, database, workspace, files, catalogue = machine) {
  assert.match(String(workspace), /^\d+$/);
  const objects = readDatabase(catalogue, database, `
    SELECT id, convert_from(object_key, 'UTF8'), sha256 FROM file_objects
    WHERE state = 'ready' AND head_key IS NOT NULL
      AND convert_from(object_key, 'UTF8') LIKE 'assets/${workspace}/%'
  `).split('\n').map(row => row.split('|'));
  const localObjects = new Map();
  const checksums = machine.must('docker', 'exec', 'ferry-cluster-ferry', 'find',
    '/data/cluster-files', '-mindepth', '2', '-maxdepth', '2', '-type', 'f',
    '-exec', 'sha256sum', '{}', '+');
  for (const line of checksums.split('\n')) {
    const match = /^([a-f0-9]{64})  \/data\/cluster-files\/([a-f0-9]{32})\/[a-f0-9]{32}$/.exec(line);
    if (!match) continue;
    const [, checksum, object] = match;
    if (!localObjects.has(object)) localObjects.set(object, new Set());
    localObjects.get(object).add(checksum);
  }
  return files.map(file => {
    const prefix = `assets/${workspace}/${file.digest}/`;
    const published = objects.filter(([, key]) => key?.startsWith(prefix));
    assert(published.length > 0, `${file.name} is published in the surviving database`);
    const missing = published.filter(([object, , checksum]) => !localObjects.get(object)?.has(checksum))
      .map(([object]) => object);
    return { ...file, objects: published.map(([object]) => object), missing };
  });
}

async function expectRows(machine, slugs, standby = false) {
  const database = await databaseOn(machine, standby);
  assert(database, `${machine.name} is serving the ${standby ? 'standby' : 'primary'} database`);
  const found = new Set(readDatabase(machine, database,
    `select slug from workspaces where slug like '%-${id}%'`).split('\n'));
  for (const slug of slugs) assert(found.has(slug), `${slug} was acknowledged`);
  return true;
}

async function protectedOn(machine, primary, count, epoch = 0) {
  return until(() => {
    const status = machine.status().node.failover;
    const record = status?.record;
    if (!status?.reachable || record?.phase !== 'active' || record.epoch <= epoch ||
        !isPrimary(record, memberId(primary)) || listed(record).length < count) return false;
    assert.equal(status.automatic, false);
    return record;
  }, `${machine.name} discovers ${primary.name} as the active primary`, 120);
}

async function runRecovery(machine, args, answer) {
  for (let retry = 0; ; retry++) {
    const result = await machine.cluster(args, answer);
    // This lock is acquired before selecting a copy or changing installation state.
    if (result.status !== 1 ||
        !result.stderr.includes('Could not acquire upgrade-actions.lock') ||
        !result.stderr.includes('lock acquisition failed because the operation would block')) return result;
    if (retry === 4) {
      const locks = machine.exec('lslocks', '--noheadings', '--notruncate', '--output', 'PID,COMMAND,TYPE,MODE,PATH');
      const matching = locks.stdout?.split('\n').filter(line => line.trimEnd().endsWith('/upgrade-actions.lock'));
      console.error(`${machine.name}: recovery action lock snapshot: ${locks.status !== 0
        ? `lslocks exited ${locks.status}` : matching?.join('\n') || 'no matching lock visible'}`);
      return result;
    }
    console.warn(`${machine.name}: recovery action lock busy, retrying (${retry + 1}/4)`);
    await sleep(500);
  }
}

async function recover(machine, copy, gone) {
  const previous = machine.state();
  for (const old of gone) docker('kill', old.name);
  const args = copy ? ['recover', copy] : ['recover'];
  const refused = await runRecovery(machine, args, 'no\n');
  const refusal = `${machine.name} ${args.join(' ')}: ${refused.stderr}\n${refused.stdout}`;
  assert.equal(refused.status, 1, refusal);
  assert.ok(refused.stderr.includes(runner['runner.recoverConfirm']), refusal);
  assert.ok(refused.stderr.includes(runner['runner.recoverDeclined']), refusal);
  assert.equal(machine.state().cluster_id, previous.cluster_id, 'declining recovery preserves identity');
  const answer = await runRecovery(machine, args, 'OTHER MACHINES ARE OFF\n');
  assert.equal(answer.status, 0, `${machine.name} ${args.join(' ')}: ${answer.stderr}\n${answer.stdout}`);
  const fresh = await until(() => {
    const state = machine.state();
    return state.cluster_id !== previous.cluster_id && state;
  }, 'the survivor adopts a fresh cluster identity', 90);
  assert.notEqual(fresh.certificates.ca, previous.certificates.ca);
  setCa(fresh.certificates.ca);
  await until(async () => (await ready(machine)).restoring === true, 'recovered database opens in isolation', 120);
  assert.equal((await machine.send('POST', '/api/sessions', person)).status, 503);
  assert.equal((await machine.send('GET', '/api/runners/connect')).status, 503);
  const { cookies } = await machine.ok('POST', '/api/restore/login', person);
  assert.equal((await machine.ok('GET', '/api/restore', undefined, cookies)).json.isolated, true);
  return { answer, cookies, fresh };
}

let failed = false;
let running = false;
let writerTasks = [];
try {
  await lab.prepare();
  const token = await install(one);
  await join(two, one);
  const { cookies } = await two.ok('POST', '/api/setup', { ...person, token });
  await two.working();
  await join(three, two);
  await Promise.all([one, two, three].map(machine => machine.working()));
  await waitForReplicas(one, [two, three], 180);
  await until(() => one.status().node.failover?.voters.length === 3, 'three voters are committed', 45);

  const seed = `switch-seed-${id}`;
  const workspace = (await writeRow(two, seed, cookies)).json.id;
  const assets = await startFiles(three, workspace, cookies);
  const acknowledgedRows = new Set([seed]);
  const acknowledgedFiles = [await upload(two, assets, 'before-protection', cookies)];

  await mustCluster(one, ['protect']);
  let active = await protectedOn(three, one, 3);
  const [syncList, syncCommit] = await until(async () => {
    const database = await databaseOn(one, false);
    return database && readDatabase(one, database,
      "select current_setting('synchronous_standby_names'), current_setting('synchronous_commit')").split('|');
  }, 'protected primary accepts local SQL', 120);
  assert.match(syncList, /^ANY 1\s*\(/i);
  for (const { replica_id } of listed(active)) {
    if (replica_id !== active.primary.replica_id) assert(syncList.includes(replica_id));
  }
  assert.equal(syncCommit, 'on');
  passed('three physical copies enter protection and the primary waits for one standby');

  const counts = new Map();
  running = true;
  writerTasks = [one, two, three].map(async machine => {
    for (let i = 0; running; i++) {
      const slug = `switch-${id}-${machine.n}-${i}`;
      try {
        await writeRow(machine, slug, cookies);
        acknowledgedRows.add(slug);
        const count = (counts.get(machine) ?? 0) + 1;
        counts.set(machine, count);
        if (count % 5 === 1) acknowledgedFiles.push(await upload(machine, assets, slug, cookies));
      } catch {
        // A connection can break during commit. Each request ID is used once.
      }
      await sleep(500);
    }
  });
  const waitForWrites = (machines, label) => {
    const previous = new Map(counts);
    return until(() => machines.every(machine => (counts.get(machine) ?? 0) >= (previous.get(machine) ?? 0) + 3),
      label, 120);
  };
  await waitForWrites([one, two, three], 'writes through every entry before a switch');
  const planned = await mustCluster(three, ['failover', String(memberId(two))]);
  assert.match(planned.stdout + planned.stderr, /preserves acknowledged|no acknowledged|no data loss|不丢|不会丢/i);
  active = await protectedOn(one, two, 2, active.epoch);
  await waitForWrites([one, two, three], 'writes through every entry after the planned switch');
  const plannedRows = [...acknowledgedRows];
  const plannedFiles = [...acknowledgedFiles];
  active = await protectedOn(two, two, 3);
  // PostgreSQL reports the replication login as the application name.
  const standbys = [one, three].map(machine => `r_${active.listed[memberId(machine)].replica_id}`);
  await until(async () => {
    const database = await databaseOn(two, false);
    if (!database) return false;
    const streaming = readDatabase(two, database,
      "select application_name from pg_stat_replication where state = 'streaming'").split('\n');
    return standbys.every(replica => streaming.includes(replica));
  }, 'both protected standbys stream from the new primary', 180);
  await Promise.all([one, two, three].map(async machine => {
    await machine.ready(120);
    await machine.working(120);
  }));
  await until(async () => (await ready(three)).ready,
    'the file-reading entry is ready after the planned switch', 120);
  await expectRows(two, plannedRows);
  await expectAssets(three, plannedFiles, cookies);
  passed('planned switch retains acknowledged rows and files and every entry resumes writes');

  const poweredOffId = memberId(two);
  docker('kill', two.name);
  await sleep(16000);
  const waiting = await until(() => {
    const status = three.status().node.failover;
    return status?.reachable && status;
  }, 'a Raft majority survives the loss without SQL', 45);
  assert(isPrimary(waiting.record, poweredOffId), 'automatic switch stays disabled');
  const switched = await mustCluster(three, ['failover']);
  assert.match(switched.stdout + switched.stderr, /preserves acknowledged|no acknowledged|no data loss|不丢|不会丢/i);
  const recovered = await until(() => {
    const record = recordAt(three);
    return record?.phase === 'active' && record.epoch > active.epoch && record;
  }, 'manual switch activates after sudden power loss', 120);
  const current = [one, three].find(machine => isPrimary(recovered, memberId(machine)));
  assert(current, 'a survivor is the newly authorized primary');
  await waitForWrites([one, three], 'writes through both survivors after an unplanned shutdown');
  running = false;
  await Promise.all(writerTasks);
  await Promise.all([one, three].map(machine => machine.working()));
  await expectRows(current, acknowledgedRows);
  await expectAssets(current, acknowledgedFiles, cookies);
  passed('after a hard power cut and manual failover every acknowledged row and file is present');

  docker('start', two.name);
  await two.working();
  await protectedOn(two, current, 3, active.epoch);
  await until(() => expectRows(two, acknowledgedRows, true), 'the previous primary rejoins and replays as a standby', 150);
  passed('the old primary returns as a read-only copy');

  const via = [one, two, three].find(machine => machine !== current);
  await until(async () => {
    const { json } = await via.ok('GET', `/api/platform/workspaces/${workspace}`, undefined, cookies);
    assert.equal(json.id, workspace);
    return true;
  }, 'replacement entry reconnects to the database after the old primary rejoins', 60);
  await join(replacement, via);
  await replacement.working();
  await until(() => expectRows(replacement, acknowledgedRows, true), 'a replacement finishes its copy before removal', 180);
  const beforeReplacement = await protectedOn(current, current, 3);
  await mustCluster(via, ['failover', String(memberId(via))]);
  const replacementPrimary = via;
  await protectedOn(replacement, replacementPrimary, 2, beforeReplacement.epoch);
  const replacementId = String(memberId(replacement));
  await until(() => {
    const raw = replacementPrimary.must('ferry', 'cluster', 'status', '--json');
    // Raft member IDs are u64; preserve them when parsing the CLI snapshot.
    const { node } = JSON.parse(raw, (_key, value, context) =>
      Number.isInteger(value) && !Number.isSafeInteger(value) ? context.source : value);
    const status = node?.failover;
    return status?.reachable && String(status.record?.replacement?.member_id) === replacementId
      && !status.voters.some(voter => String(voter) === replacementId);
  }, 'the new primary confirms the replacement copy in Raft', 180);
  const retired = memberId(current);
  // Each remove gives file replication eight seconds before checking the remaining copies.
  // The CLI exposes this conflict as a localized error string in the default English response.
  const pending = JSON.stringify({ error: deployment['deployment.clusterRemovalFilesPending'] });
  const remove = () => replacementPrimary.cluster(['remove', String(retired)]);
  const deadline = Date.now() + 120_000;
  let removal = await remove();
  while (removal.status === 1 && removal.stderr.includes(`409：${pending}`) && Date.now() < deadline) {
    await sleep(1000);
    removal = await remove();
  }
  assert.equal(removal.status, 0, `${replacementPrimary.name} remove ${retired}: ${removal.stderr}\n${removal.stdout}`);
  await until(() => {
    const { members, failover } = replacement.status().node;
    return !members.some(member => member.id === retired)
      && !failover.record.listed[retired]
      && failover.record.listed[memberId(replacement)]
      && listed(failover.record).length >= 2;
  }, 'the old primary is retired and the replacement participates in protection', 120);
  await until(() => current.status().node?.membership?.state === 'refused',
    'the old primary receives confirmed retirement', 120);
  await current.stop();
  await mustCluster(current, ['leave']);
  await expectRows(replacementPrimary, acknowledgedRows);
  // Membership and Raft can settle before the replacement's HTTPS entry reopens.
  await replacement.working(120);
  await until(async () => (await ready(replacement)).ready,
    'the replacement entry is ready after retirement', 120);
  await expectAssets(replacement, acknowledgedFiles, cookies, async file => {
    // Capture the serving process before the broader cluster dump scrolls past this request.
    const logs = replacement.exec('docker', 'logs', '--since', '2m', 'ferry-cluster-ferry');
    const failures = `${logs.stdout ?? ''}\n${logs.stderr ?? ''}`.split('\n')
      .filter(line => /file storage (operation failed|unavailable)|cluster file operation failed/i.test(line));
    console.error(`${replacement.name}: recent storage errors (docker logs status ${logs.status}):\n${failures.slice(-20).join('\n') || 'none'}`);
    const database = await databaseOn(replacementPrimary, false);
    assert(database, 'the primary database serves the file catalogue for diagnostics');
    for (const machine of [replacement, replacementPrimary]) {
      const [inventory] = recoveryFileInventory(machine, database, workspace, [file], replacementPrimary);
      console.error(`${machine.name}: acknowledged asset ${file.name} has ${inventory.missing.length}/${inventory.objects.length} objects missing locally or failing their checksum`);
    }
  });
  passed('the original primary can be replaced after the new machine catches up');

  const third = [one, two, three].find(machine => machine !== current && machine !== replacementPrimary);
  const beforeDisaster = await protectedOn(replacement, replacementPrimary, 3);
  const local = beforeDisaster.listed[memberId(replacement)].replica_id;
  await Promise.all([replacement, replacementPrimary, third].map(machine => machine.working()));
  const localFile = await upload(replacement, assets, 'disaster-local', cookies);
  const remoteFile = await upload(replacementPrimary, assets, 'disaster-remote', cookies);
  const database = await databaseOn(replacementPrimary, false);
  assert(database, 'the primary database serves the file catalogue');
  const fileWal = readDatabase(replacementPrimary, database, 'SELECT pg_current_wal_flush_lsn()');
  assert.match(fileWal, /^[0-9A-F]+\/[0-9A-F]+$/i);
  const standby = await until(async () => {
    const name = await databaseOn(replacement, true);
    return name && readDatabase(replacement, name, `SELECT pg_last_wal_replay_lsn() >= '${fileWal}'`) === 't' && name;
  }, 'the chosen disaster copy replays the file catalogue', 45);
  await expectRows(replacement, acknowledgedRows, true);
  const disasterFiles = recoveryFileInventory(replacement, standby, workspace,
    [...acknowledgedFiles, localFile, remoteFile]);
  assert.deepEqual(disasterFiles.find(file => file.name === localFile.name).missing, [],
    'the replacement holds the complete local fixture');
  assert(disasterFiles.find(file => file.name === remoteFile.name).missing.length > 0,
    'the remote fixture has objects on powered-off members only');
  const isolated = await recover(replacement, local, [replacementPrimary, third]);
  const report = new Set(JSON.parse(replacement.must('cat', '/var/lib/ferry-cluster/cluster/recover-missing.json')));
  for (const file of disasterFiles) {
    for (const object of file.objects) {
      assert.equal(report.has(object), file.missing.includes(object),
        `${file.name} object ${object} is reported missing only when absent from the survivor`);
    }
  }
  await replacement.ok('POST', '/api/restore/release', { old_installation_off: true, resume: [] }, isolated.cookies);
  await until(async () => {
    const status = await ready(replacement);
    return status.ready && !status.restoring && !status.restore_released;
  }, 'normal server after release', 120);
  await expectRows(replacement, acknowledgedRows);
  const recoveredCookies = await login(replacement);
  await expectAssets(replacement, disasterFiles.filter(file => file.missing.length === 0), recoveredCookies);
  for (const { path, name, missing } of disasterFiles) {
    if (missing.length === 0) continue;
    const result = await replacement.send('GET', path, undefined, recoveredCookies);
    assert.equal(result.status, 503, `${name} reports unavailable data after recovery`);
    assert.equal(result.json?.error, execution['storage.unavailable'], `${name} fails in file storage`);
  }
  passed('one surviving protected copy is recovered under a new cluster identity');

  const freshToken = await install(recoveryPrimary);
  await join(survivor, recoveryPrimary);
  const freshSession = (await survivor.ok('POST', '/api/setup', { ...person, token: freshToken })).cookies;
  await waitForReplicas(recoveryPrimary, [survivor], 180);
  const asyncRow = `recover-async-${id}`;
  await writeRow(recoveryPrimary, asyncRow, freshSession);
  await until(() => expectRows(survivor, [asyncRow], true), 'the asynchronous copy has replayed a Ferry row', 45);
  await recover(survivor, undefined, [recoveryPrimary]);
  await expectRows(survivor, [asyncRow]);
  docker('start', recoveryPrimary.name);
  await until(() => {
    if (recoveryPrimary.exec('docker', 'version').status !== 0) return false;
    return Object.values(recoveryPrimary.status()).some(value => value?.membership?.state === 'refused')
      && !recoveryPrimary.must('docker', 'ps', '--format', '{{.Names}}').split('\n').includes(primaryDatabase);
  }, 'a reachable former primary permanently stops', 120);
  passed('two-machine recovery preserves the asynchronous copy and retires the old primary');
} catch (error) {
  failed = true;
  for (const host of hosts) {
    const snapshot = host.ferry('status', '--json');
    if (snapshot.status !== 0) continue;
    try {
      const { node, phase, roles, error: planError } = JSON.parse(snapshot.stdout);
      const evidence = {
        phase, roles, planError,
        database: node.database, server: node.server, membership: node.membership, activation: node.activation,
        files: node.files, failover: node.failover, replicas: node.replicas, replica_epoch: node.replica_epoch,
      };
      console.error(`--- ${host.name} failover\n${JSON.stringify(evidence, null, 2)}`);
    } catch {
      console.error(`--- ${host.name} failover status unavailable`);
    }
    const route = host.exec('cat', '/var/lib/ferry-cluster/cluster/sockets/database-route.json');
    const server = host.exec('docker', 'container', 'inspect', '--format',
      '{{.State.Status}} {{.State.ExitCode}} {{.RestartCount}}', 'ferry-cluster-ferry');
    console.error(`--- ${host.name} route: ${route.stdout || route.stderr}`);
    console.error(`--- ${host.name} Server state, exit code, restart count: ${server.stdout || server.stderr}`);
    const postgres = host.exec('docker', 'ps', '-a', '--format', '{{.Names}}');
    for (const name of postgres.stdout?.trim().split('\n') ?? []) {
      if (name !== primaryDatabase && !replicaName.test(name)) continue;
      const { stdout, stderr } = host.exec('docker', 'logs', '--tail', '40', name);
      console.error(`--- ${host.name} ${name}\n${stdout}${stderr}`);
    }
  }
  lab.logs();
  throw error;
} finally {
  running = false;
  await Promise.allSettled(writerTasks);
  await lab.close(failed);
}
