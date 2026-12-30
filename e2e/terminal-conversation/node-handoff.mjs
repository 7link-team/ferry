/** Windows terminal fault fixture. A and B share only this run's SQLite and JetStream. */
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { readFile, realpath, writeFile } from 'node:fs/promises';
import { createConnection, createServer } from 'node:net';
import { basename, isAbsolute, join, relative } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { wait } from '../lib/conversation-stream.mjs';
import { builtBinary, freePort } from '../lib/env.mjs';

const digest = value => createHash('sha256').update(value).digest('hex');
const loopback = '127.0.0.1';

export function terminalHandoff({ root, bindA, start, stop, env, records }) {
  const database = join(root, 'shared.sqlite');
  const common = { FERRY_DATABASE_URL: `sqlite://${database.replaceAll('\\', '/')}?mode=rwc`,
    FERRY_MASTER_KEY: randomBytes(32).toString('hex'),
    FERRY_CLUSTER_NAMESPACE: 'terminal_' + randomBytes(8).toString('hex'), FERRY_NATS_REPLICAS: '1' };
  const sockets = new Map();
  let db, bindB, broker, peer, target, runnerOrigin;
  const gateway = createServer(client => {
    const upstream = createConnection({ host: loopback, port: Number(target.split(':').at(-1)) });
    for (const [socket, other] of [[client, upstream], [upstream, client]]) {
      sockets.set(socket, target);
      socket.on('error', () => other.destroy());
      socket.on('close', () => { sockets.delete(socket); other.destroy(); });
    }
    client.pipe(upstream).pipe(client);
  });

  function route(bind) {
    if (target === bind) return;
    target = bind;
    for (const [socket, destination] of sockets) if (destination !== bind) socket.destroy();
  }

  async function startBroker() {
    const port = await freePort(), monitor = await freePort();
    const config = join(root, 'nats.json');
    await writeFile(config, JSON.stringify({ host: loopback, port, http: `${loopback}:${monitor}`,
      jetstream: { store_dir: join(root, 'jetstream').replaceAll('\\', '/') } }));
    broker = await start('nats', ['-c', config], env, 'w', env.NATS_SERVER_BINARY || 'nats-server');
    await wait('isolated JetStream ready', async () => {
      assert.equal(broker.exitCode, null, 'isolated JetStream stopped');
      const response = await fetch(`http://${loopback}:${monitor}/jsz`, { signal: AbortSignal.timeout(1000) }).catch(() => null);
      return response?.ok;
    }, 15_000);
    common.FERRY_NATS_URL = `nats://${loopback}:${port}`;
    bindB = `${loopback}:${await freePort()}`;
    route(bindA);
    await new Promise((resolve, reject) => {
      gateway.once('error', reject);
      gateway.listen(0, loopback, resolve);
    });
    runnerOrigin = `http://${loopback}:${gateway.address().port}`;
  }

  async function startPeer() {
    peer = await start('ferry-server-b', [], { ...env, ...common, FERRY_BIND: bindB, FERRY_DATA_DIR: join(root, 'server-b') },
      'w', builtBinary('ferry-server'));
    await wait('terminal Server B ready', async () => {
      assert.equal(peer.exitCode, null, 'Server B stopped');
      return (await fetch(`http://${bindB}/api/status`, { signal: AbortSignal.timeout(1500) }).catch(() => null))?.ok;
    }, 55_000);
    db = new DatabaseSync(database, { readOnly: true, timeout: 2000 });
  }

  async function observeOwner(node, host, previous, api, workspacePath, agentId) {
    const bind = node === 'A' ? bindA : bindB;
    const origin = `http://${bind}`;
    return wait(`Runner terminal ownership on ${node}`, async () => {
      if (target !== bind || ![...sockets.values()].includes(bind)) return false;
      const row = db.prepare(`SELECT locks.owner, locks.expires_at, hosts.terminal_fence AS fence FROM locks
        JOIN hosts ON hosts.id = CAST(? AS INTEGER) WHERE locks.name = ?`).get(host, `runner-owner:${host}`);
      if (!row || row.expires_at <= Date.now() || row.fence <= (previous?.fence ?? 0)
        || digest(row.owner) === previous?.lease) return false;
      const capability = await api(`${workspacePath}/terminal-conversations/capability?agent_id=${agentId}&host_id=${host}`,
        undefined, { target: origin, transient: true });
      if (!capability?.terminal_v1) return false;
      const monitor = await api('/platform/monitor/nats', undefined, { target: origin, transient: true });
      if (!monitor?.connected) return false;
      // There is one Runner gateway. Its only reachable owner is this upstream. The SQL lease and terminal fence
      // independently establish that the destination accepted a different owner connection before we attach.
      return { node, instance: monitor.instance_id, lease: digest(row.owner), fence: row.fence };
    }, 75_000);
  }

  async function lane(id, generation, ended = false) {
    assert.match(id, /^\d+$/);
    const row = db.prepare(`SELECT installation_id, native_id, generation, phase, file_key, exit_proof
      FROM terminal_conversations WHERE id = CAST(? AS INTEGER)`).get(id);
    if (row?.generation !== generation || row.phase !== (ended ? 'ended' : 'running') || !row.file_key) return null;
    const proof = await terminalJournal({ root, records, id, generation, ended });
    if (!proof) return null;
    assert.equal(proof.identity.installation, row.installation_id);
    assert.equal(proof.identity.native, row.native_id);
    assert.equal(proof.identity.file, row.file_key);
    if (ended) assert.equal(row.exit_proof, 'job_empty');
    return proof;
  }

  async function close() {
    try {
      if (gateway.listening) {
        for (const socket of sockets.keys()) socket.destroy();
        await new Promise((resolve, reject) => gateway.close(error => error ? reject(error) : resolve()));
      }
      db?.close();
    } finally {
      try { await stop(peer); } finally { await stop(broker); }
    }
  }

  return { common, startBroker, startPeer, observeOwner, lane, countNative, close,
    routeA: () => route(bindA), routeB: () => route(bindB), get runnerOrigin() { return runnerOrigin; },
    get originB() { return `http://${bindB}`; },
  };
}

export async function terminalJournal({ root, records, id, generation, ended }) {
  assert.match(id, /^\d+$/);
  const journal = JSON.parse(await readFile(join(root, 'runner', 'terminal-conversations', `${id}.json`), 'utf8')
    .catch(error => { if (error.code === 'ENOENT') return 'null'; throw error; }));
  if (journal?.stage.phase !== (ended ? 'proven' : 'bound')) return null;
  const native = journal.binding.native_id;
  assert.equal(journal.binding.key.generation, generation);
  assert.match(native, /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/);
  assert(journal.stage.pid > 0, 'Claude Job root PID was unavailable');
  if (ended) assert.equal(journal.stage.proof?.kind, 'job_empty');
  else process.kill(journal.stage.pid, 0);
  const path = await realpath(journal.record_path);
  const below = relative(records, path);
  assert(below && !isAbsolute(below) && !below.startsWith('..') && basename(path) === `${native}.jsonl`,
    'native test record escaped its Claude projects directory');
  return { identity: { installation: journal.binding.key.installation_id, native, generation,
    pid: journal.stage.pid, file: journal.stage.file_key, boot: journal.boot }, path };
}

export async function countNative(path, marker, staleMarker) {
  assert.match(marker, /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/);
  if (staleMarker !== undefined) assert.match(staleMarker, /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/);
  let count = 0;
  for (const line of (await readFile(path, 'utf8')).trim().split(/\r?\n/)) {
    const row = JSON.parse(line);
    if (row.type !== 'user' || row.isSidechain || row.message?.role !== 'user') continue;
    const { content } = row.message;
    const texts = typeof content === 'string' ? [content]
      : (content ?? []).filter(item => item.type === 'text').map(item => item.text);
    if (staleMarker !== undefined) {
      assert(!texts.some(text => text.includes(staleMarker)), 'old writer input appeared in the native transcript');
    }
    if (texts.some(text => text.includes(marker))) count++;
  }
  return count;
}
