/** Isolated local service for notification acceptance. Never print HTTP bodies or credentials. */
import { builtBinary } from './env.mjs';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { setTimeout as delay } from 'node:timers/promises';
import assert from 'node:assert/strict';

export async function notificationService(run) {
  const socket = createServer();
  socket.listen(0, '127.0.0.1');
  await once(socket, 'listening');
  const bind = '127.0.0.1:' + socket.address().port;
  await new Promise((resolve) => socket.close(resolve));
  const work = await mkdtemp(join(tmpdir(), 'notification-service-'));
  const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
  delete env.FERRY_DATABASE_URL;
  const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: 'ignore' });
  const origin = 'http://' + bind;
  const cookies = new Map();
  const headers = { 'X-Ferry-Request': '1', 'Content-Type': 'application/json', 'Accept-Language': 'en-US' };
  async function request(path, method = 'GET', body, status = 200, jar = cookies) {
    const res = await fetch(origin + '/api' + path, {
      method,
      headers: { ...headers, Cookie: [...jar].map(([k, v]) => k + '=' + v).join('; ') },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(30000),
    });
    for (const raw of res.headers.getSetCookie()) {
      const pair = raw.split(';')[0],
        i = pair.indexOf('=');
      jar.set(pair.slice(0, i), pair.slice(i + 1));
    }
    if (Array.isArray(status)) assert(status.includes(res.status), method + ' expected access denial');
    else if (status) assert.equal(res.status, status, method + ' status');
    else assert(res.ok, 'setup failed');
    return res.status === 204 ? null : res.json();
  }
  try {
    for (let i = 0; ; i++) {
      assert(server.exitCode === null && i < 300, 'local startup failed');
      if (
        await fetch(origin + '/api/status').then(
          (r) => r.ok,
          () => false,
        )
      )
        break;
      await delay(100);
    }
    await request(
      '/setup',
      'POST',
      {
        name: 'Admin',
        email: 'notification@example.invalid',
        password: 'local-test-password',
        token: (await readFile(join(work, 'setup-token'), 'utf8')).trim(),
      },
      0,
    );
    const { id } = await request('/workspaces', 'POST', { name: 'Inbox', slug: 'inbox' }, 0);
    await run({
      origin,
      request,
      session() {
        const jar = new Map();
        return (path, method, body, status) => request(path, method, body, status, jar);
      },
      id,
      w: '/workspaces/' + id,
      login: (context) => context.addCookies([...cookies].map(([name, value]) => ({ name, value, url: origin }))),
    });
  } finally {
    if (server.exitCode === null) {
      const stopped = once(server, 'exit');
      server.kill();
      await stopped;
    }
    await rm(work, { recursive: true, force: true, maxRetries: 3 });
  }
}
