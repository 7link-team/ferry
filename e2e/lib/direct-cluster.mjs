import { createServer, createConnection } from 'node:net';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { spawn } from 'node:child_process';

const listen = (server, options) => new Promise((resolve, reject) => {
  server.once('error', reject);
  server.listen(options, resolve);
});

function line(socket) {
  return new Promise((resolve, reject) => {
    let value = Buffer.alloc(0);
    const timeout = setTimeout(() => done(new Error('link acknowledgement timed out')), 2000);
    function done(error, answer) {
      clearTimeout(timeout);
      socket.off('data', read);
      socket.off('close', closed);
      if (error) reject(error);
      else resolve(answer);
    }
    function closed() { done(new Error('link closed')); }
    function read(chunk) {
      const end = chunk.indexOf(10);
      value = Buffer.concat([value, end < 0 ? chunk : chunk.subarray(0, end)]);
      if (value.length > 64) return done(new Error('invalid link ID'));
      if (end < 0) return;
      socket.pause();
      if (chunk.length > end + 1) socket.unshift(chunk.subarray(end + 1));
      const id = value.toString('ascii');
      if (!/^[a-zA-Z0-9_.-]+$/.test(id)) return done(new Error('invalid link ID'));
      done(null, id);
    }
    socket.on('data', read);
    socket.once('close', closed);
    socket.resume();
  });
}

// Observe control wake metadata without retaining request/session data. The
// server hello and verdict are two JSON lines, followed by length-prefixed frames.
function inspectControl(socket, wake) {
  let pending=Buffer.alloc(0), hello=0;
  function inspect(chunk) {
    pending=Buffer.concat([pending,chunk]);
    while(hello<2){
      const end=pending.indexOf(10);
      if(end<0)return;
      if(hello===0){
        let purpose;
        try{purpose=JSON.parse(pending.subarray(0,end)).purpose?.type;}catch{}
        if(purpose!=='control'){
          socket.off('data',inspect);
          return;
        }
      }
      pending=pending.subarray(end+1);
      hello++;
    }
    while(pending.length>=4){
      const end=4+pending.readUInt32BE();
      if(pending.length<end)return;
      if((pending[12]&1)!==0){
        const metadataEnd=15+pending.readUInt16BE(13);
        const metadata=pending.toString('utf8',15,metadataEnd);
        const id=metadata.match(/"wake":\{"id":(\d+)/)?.[1];
        if(id)wake(id,metadata,pending[12]===3&&end===metadataEnd);
      }
      pending=pending.subarray(end);
    }
  }
  socket.on('data',inspect);
}

/** Local ends of the node program's peers.sock and link.sock protocol. */
export async function directLinks(directory, ids) {
  const members = new Map();
  const modes = new Map(), links = new Set(), sockets = new Set(), listeners = [], observers = new Map();
  const wake = (id, metadata, empty) => observers.get(id)?.(metadata, empty);
  const key = (a, b) => [a, b].sort().join('/');
  const failure = (socket, reason) => socket.end(`error ${reason}\n`);
  function track(socket) {
    sockets.add(socket);
    socket.on('error', () => socket.destroy());
    socket.on('close', () => sockets.delete(socket));
  }
  for (const id of ids) {
    const path = join(directory, `links-${id}`);
    await mkdir(path);
    const idle = new Set();
    members.set(id, { path, idle });
    // A sender ends its half and still waits for the receipt.
    const incoming = createServer({ allowHalfOpen: true }, socket => {
      track(socket);
      socket.once('close', () => idle.delete(socket));
      socket.once('readable', () => {
        if (idle.delete(socket)) socket.destroy();
      });
      idle.add(socket);
    });
    const outgoing = createServer({ allowHalfOpen: true }, async local => {
      track(local);
      let remote;
      try {
        const target = await line(local);
        const peer = members.get(target);
        if (!peer || target === id) return failure(local, 'unknown member');
        const pair = key(id, target);
        if (modes.get(pair) === 'cut') return failure(local, 'link cut');
        if (modes.get(pair) === 'stall') {
          local.resume();
          return;
        }
        const deadline = Date.now() + 5000;
        let boot;
        while (!local.destroyed && Date.now() < deadline) {
          remote = peer.idle.values().next().value;
          if (!remote) {
            await new Promise(resolve => setTimeout(resolve, 10));
            continue;
          }
          peer.idle.delete(remote);
          remote.removeAllListeners('readable');
          remote.write(`${id}\n`);
          try {
            boot = await line(remote);
            break;
          } catch {
            remote.destroy();
          }
        }
        if (!boot || local.destroyed || modes.get(pair)) {
          remote?.destroy();
          return failure(local, 'no server connection');
        }
        const link = { pair, local, remote };
        links.add(link);
        const close = () => {
          links.delete(link);
          local.destroy();
          remote.destroy();
        };
        local.on('close', close);
        remote.on('close', close);
        local.write(`ok ${boot}\n`);
        inspectControl(local,wake);
        inspectControl(remote,wake);
        local.pipe(remote);
        remote.pipe(local);
      } catch {
        remote?.destroy();
        failure(local, 'invalid handshake');
      }
    });
    listeners.push(incoming, outgoing);
    await Promise.all([
      listen(incoming, join(path, 'link.sock')),
      listen(outgoing, join(path, 'peers.sock')),
    ]);
  }
  return {
    directory: id => members.get(id).path,
    observeWakes(id) {
      id = String(id);
      let count = 0, invalid = false;
      observers.set(id, (metadata, empty) => {
        count++;
        const prefix = '{"wake":{"id":' + id + ',"state":';
        if (!empty || (metadata !== prefix + 'true}}' && metadata !== prefix + 'false}}')) invalid = true;
      });
      return () => {
        observers.delete(id);
        return count > 0 && !invalid;
      };
    },
    set(a, b, mode) {
      const pair = key(a, b);
      if (mode) modes.set(pair, mode);
      else modes.delete(pair);
      for (const link of links) {
        if (link.pair !== pair) continue;
        if (mode === 'cut') {
          link.local.destroy();
          link.remote.destroy();
        } else if (mode === 'stall') {
          link.local.unpipe(link.remote);
          link.remote.unpipe(link.local);
          link.local.resume();
          link.remote.resume();
        } else {
          link.local.pipe(link.remote);
          link.remote.pipe(link.local);
        }
      }
    },
    async close() {
      for (const socket of sockets) socket.destroy();
      await Promise.all(listeners.map(server => new Promise(resolve => server.close(resolve))));
    },
  };
}

/** Fault only the servers' database network, including their pooled connections. */
export async function directDatabase(url) {
  const database = new URL(url);
  const postgres = /^postgres(?:ql)?:$/.test(database.protocol);
  const connections = new Set();
  let blocked = false;
  const server = createServer(client => {
    if (blocked) return client.destroy();
    const upstream = createConnection({
      host: database.hostname, port: Number(database.port || (postgres ? 5432 : 3306)),
    });
    const close = () => {
      connections.delete(close);
      client.destroy();
      upstream.destroy();
    };
    connections.add(close);
    for (const socket of [client, upstream]) {
      socket.on('error', close);
      socket.on('close', close);
    }
    client.pipe(upstream).pipe(client);
  });
  await listen(server, { host: '127.0.0.1', port: 0 });
  const proxy = new URL(url);
  proxy.hostname = '127.0.0.1';
  proxy.port = server.address().port;
  return {
    url: proxy.toString(),
    block(value) {
      blocked = value;
      if (value) for (const close of connections) close();
    },
    async close() {
      this.block(true);
      await new Promise(resolve => server.close(resolve));
    },
    query(sql) {
      const args = postgres
        ? ['-XAt', '-v', 'ON_ERROR_STOP=1', url]
        : ['--protocol=TCP', '--batch', '--skip-column-names', '-h', database.hostname, '-P', database.port || '3306',
            '-u', decodeURIComponent(database.username), database.pathname.slice(1)];
      const env = postgres ? process.env : { ...process.env, MYSQL_PWD: decodeURIComponent(database.password) };
      return new Promise((resolve, reject) => {
        const child = spawn(postgres ? 'psql' : 'mysql', args, { env, windowsHide: true });
        let output = '', errors = '';
        child.stdout.on('data', chunk => { output += chunk; });
        child.stderr.on('data', chunk => { errors += chunk; });
        child.on('error', reject);
        child.stdin.on('error', reject);
        child.on('close', code => code === 0 ? resolve(output.trim()) : reject(new Error(errors)));
        child.stdin.end(sql);
      });
    },
  };
}
