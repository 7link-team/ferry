import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { wait } from '../lib/conversation-stream.mjs';

const loopback = '127.0.0.1';
const port = 38271;
const mobile = fileURLToPath(new URL('../../mobile/', import.meta.url));
const control = '/__terminal_app_smoke__';

async function flutterSdk() {
  const explicit = process.env.FLUTTER_ROOT;
  const roots = explicit ? [explicit] : (process.env.PATH || '').split(delimiter).filter(Boolean).map(dirname);
  for (const root of new Set(roots)) {
    const cache = join(root, 'bin', 'cache');
    const sdk = { root, dart: join(cache, 'dart-sdk', 'bin', 'dart.exe'), tools: join(cache, 'flutter_tools.snapshot') };
    if (await Promise.all([access(sdk.dart), access(sdk.tools)]).then(() => true, () => false)) return sdk;
  }
  assert.fail('An installed Flutter SDK is required. Set FLUTTER_ROOT or add Flutter to PATH.');
}

async function run(binary, args, options = {}) {
  const { capture = false, ...launch } = options;
  const child = spawn(binary, args, {
    ...launch, windowsHide: true, stdio: ['ignore', capture ? 'pipe' : 'inherit', capture ? 'pipe' : 'inherit'],
  });
  let stdout = '';
  child.stdout?.setEncoding('utf8').on('data', chunk => stdout += chunk);
  child.stderr?.resume();
  const [code, signal] = await once(child, 'close');
  return { code, signal, stdout };
}

function respond(response, status, value = {}) {
  response.writeHead(status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
  response.end(JSON.stringify(value));
}

function bridge({ origin, reconnectOrigin, endpoint, config, disconnect, reconnect }) {
  const initialTarget = new URL(origin);
  const restoredTarget = new URL(reconnectOrigin);
  for (const target of [initialTarget, restoredTarget]) {
    assert(target.protocol === 'http:' && target.hostname === loopback && target.pathname === '/',
      'Android smoke only forwards to the isolated loopback HTTP fixture');
  }
  let target = initialTarget;
  const appOrigin = 'http://' + loopback + ':' + port;
  const messagePath = '/api' + endpoint + '/messages';
  const streamPath = '/api' + endpoint + '/stream';
  const sends = [];
  const sockets = new Set();
  const viewers = new Map();
  const wire = { origins: [], closed: 0 };
  let state = 'initial', operation;

  function upstream(incoming, destination) {
    return request({
      hostname: destination.hostname, port: destination.port, method: incoming.method,
      path: incoming.url, headers: incoming.headers, agent: false,
    });
  }

  const server = createServer((incoming, outgoing) => {
    if (incoming.headers.host !== new URL(appOrigin).host) return respond(outgoing, 404);
    if (incoming.url?.startsWith(control + '/')) {
      incoming.resume();
      if (incoming.url === control + '/config' && incoming.method === 'GET' && state === 'initial') {
        state = 'running';
        return respond(outgoing, 200, config);
      }
      if (incoming.method !== 'POST' || operation) return respond(outgoing, 409);
      const action = incoming.url.slice(control.length + 1);
      if (action === 'attaching' && state === 'running' && viewers.size === 1 &&
        wire.origins.length === 1 && wire.origins[0] === initialTarget.origin) {
        state = 'attached';
        return respond(outgoing, 200);
      }
      if (action === 'complete' && state === 'restored' && wire.origins.length >= 2 &&
        [...viewers.values()].includes(restoredTarget.origin)) {
        state = 'complete';
        return respond(outgoing, 200);
      }
      const step = action === 'disconnect' && state === 'attached' ? disconnect
        : action === 'reconnect' && state === 'offline' && viewers.size === 0 ? reconnect : null;
      if (!step) return respond(outgoing, 409);
      operation = Promise.resolve().then(step).then(() => {
        if (action === 'reconnect') target = restoredTarget;
        state = action === 'disconnect' ? 'offline' : 'restored';
        respond(outgoing, 200);
      }).catch(() => respond(outgoing, 500)).finally(() => { operation = undefined; });
      return;
    }
    if (!incoming.url?.startsWith('/api/')) return respond(outgoing, 404);
    const destination = target;

    // Inspect only the test lane's Chat POST. Login credentials and other
    // HTTP bodies are streamed through without inspection.
    if (incoming.method === 'POST' && incoming.url === messagePath) {
      let size = 0;
      const chunks = [];
      incoming.on('data', chunk => {
        size += chunk.length;
        if (size <= 32 * 1024) chunks.push(chunk);
      });
      incoming.on('end', () => {
        if (size > 32 * 1024) return sends.push(null);
        try {
          const body = JSON.parse(Buffer.concat(chunks));
          sends.push({
            id: body.request_id,
            generation: body.generation,
            body: body.text,
            connection: incoming.headers['x-terminal-connection'],
            origin: destination.origin,
          });
        } catch {
          sends.push(null);
        }
      });
    }
    const forwarded = upstream(incoming, destination);
    forwarded.once('response', answer => {
      outgoing.writeHead(answer.statusCode, answer.headers);
      answer.pipe(outgoing);
    });
    forwarded.once('error', () => {
      if (outgoing.headersSent) outgoing.destroy();
      else respond(outgoing, 502);
    });
    outgoing.once('close', () => forwarded.destroy());
    incoming.pipe(forwarded);
  });

  server.on('connection', client => {
    sockets.add(client);
    client.once('close', () => sockets.delete(client));
  });
  server.on('upgrade', (incoming, client, head) => {
    const path = incoming.url?.split('?')[0];
    if (path !== streamPath || incoming.headers.origin !== appOrigin ||
      incoming.headers.host !== new URL(appOrigin).host) {
      client.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n');
      return;
    }
    const destination = target;
    const forwarded = upstream(incoming, destination);
    client.once('close', () => forwarded.destroy());
    forwarded.once('response', answer => {
      answer.resume();
      client.end(`HTTP/1.1 ${answer.statusCode} Upstream rejected connection\r\nConnection: close\r\n\r\n`);
    });
    forwarded.once('error', () => {
      if (!client.destroyed) client.end('HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n');
    });
    forwarded.once('upgrade', (answer, remote, remoteHead) => {
      wire.origins.push(destination.origin);
      viewers.set(client, destination.origin);
      client.once('close', () => {
        wire.closed++;
        viewers.delete(client);
        remote.destroy();
      });
      remote.once('close', () => client.destroy());
      remote.once('error', () => client.destroy());
      client.once('error', () => remote.destroy());
      const headers = [];
      for (let index = 0; index < answer.rawHeaders.length; index += 2) {
        headers.push(answer.rawHeaders[index] + ': ' + answer.rawHeaders[index + 1]);
      }
      client.write('HTTP/1.1 101 Switching Protocols\r\n' + headers.join('\r\n') + '\r\n\r\n');
      if (remoteHead.length) client.write(remoteHead);
      if (head.length) remote.write(head);
      client.pipe(remote).pipe(client);
    });
    forwarded.end();
  });

  return {
    sends, wire, get complete() { return state === 'complete'; },
    async start() {
      server.listen(port, loopback);
      await once(server, 'listening');
    },
    async close() {
      for (const client of sockets) client.destroy();
      if (server.listening) await new Promise(resolve => server.close(resolve));
      await operation;
    },
  };
}

export async function androidTerminalSmoke({
  device, origin, reconnectOrigin = origin, credentials, workspace, room, title, generation,
  api, endpoint, output, marker, disconnect, reconnect,
}) {
  assert.match(device, /^[\w.:-]+$/, 'Specify one Android ADB device serial');
  const reportPath = join(output, 'android-smoke.json');
  await rm(reportPath, { force: true });
  const sdk = await flutterSdk();
  const android = process.env.ANDROID_SDK_ROOT || process.env.ANDROID_HOME;
  const adb = android ? join(android, 'platform-tools', 'adb.exe') : 'adb.exe';
  const onDevice = (...args) => run(adb, ['-s', device, ...args], { capture: true });
  const connection = await onDevice('get-state');
  assert(connection.code === 0 && connection.stdout.trim() === 'device', 'Android device is not online');

  const generated = await readFile(join(mobile, 'brand', 'generated', 'brand.properties'), 'utf8');
  const appId = generated.match(/^applicationId=(.+)$/m)?.[1].trim();
  assert.match(appId || '', /^[a-zA-Z][\w]*(?:\.[\w]+)+$/, 'Generated Android application ID is missing');
  const installed = await onDevice('shell', 'pm', 'path', appId);
  assert(!installed.stdout.includes('package:'),
    'The selected device already has this application ID. Use a device without the app or an unused test brand.');

  const prompt = 'Reply with exactly ' + marker + ' and use no tools.';
  const server = bridge({
    origin, reconnectOrigin, endpoint, disconnect, reconnect,
    config: { origin: 'http://' + loopback + ':' + port, credentials, workspace, room, title, generation, prompt, marker },
  });
  const mapping = 'tcp:' + port;
  let mapped = false;
  let launched = false;
  let report;
  try {
    await server.start();
    const reverse = await onDevice('reverse', '--no-rebind', mapping, mapping);
    assert.equal(reverse.code, 0, 'ADB reverse failed or the smoke port is already mapped');
    mapped = true;
    launched = true;
    // The device driver waits for the root isolate during a cold emulator startup.
    // Flutter registers its drive timeout alongside the screenshot callback.
    const screenshots = join(output, 'android-screenshots');
    await mkdir(screenshots, { recursive: true });
    const status = await run(sdk.dart, [
      sdk.tools, 'drive', '--debug', '--no-pub', '-d', device, '--timeout=240',
      '--screenshot=' + screenshots,
      '--driver=integration_test/terminal_smoke_driver.dart',
      '--target=integration_test/terminal_smoke_test.dart',
      '--dart-define=TERMINAL_ANDROID_SMOKE=true',
    ], { cwd: mobile, env: { ...process.env, FLUTTER_ROOT: sdk.root } });
    assert.equal(status.code, 0, 'Android Flutter terminal integration test failed');
    assert(server.complete, 'Flutter did not finish the live reconnect scenario');
    const { origins, closed } = server.wire;
    assert(origins.length >= 2 && closed >= 1, 'a real viewer reconnect was not observed');
    assert.equal(origins[0], origin, 'Android did not open its first viewer on Server A');
    assert(origins.slice(1).every(destination => destination === reconnectOrigin),
      'Android viewer reconnected to an unexpected Server');
    assert.equal(server.sends.length, 1, 'Android delivered more than one Chat POST or none');
    const sent = server.sends[0];
    assert(sent && typeof sent.id === 'string'
      && /^[a-f0-9]{8}-[a-f0-9]{4}-7[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/i.test(sent.id)
      && typeof sent.connection === 'string'
      && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/i.test(sent.connection)
      && sent.generation === generation && sent.body === prompt && sent.origin === origin,
      'App Chat POST did not match the test send on Server A');
    const receipt = await wait('Android delivery receipt', async () => {
      const value = await api(endpoint + '/message-receipts/' + sent.id + '?generation=' + generation);
      assert(value.send_id === sent.id && !['not_sent', 'never_admitted', 'dismissed'].includes(value.result.status),
        'Android Chat POST was not delivered');
      return value.result.status === 'sent' && value.result.line_offset != null && value.result;
    }, 35_000);
    const { items } = await api(endpoint + '/messages?limit=100');
    const rows = items.filter(item => item.role === 'user' && item.body.includes(marker));
    assert(rows.length === 1 && rows[0].body === prompt && rows[0].line_offset === receipt.line_offset,
      'Confirmed Android receipt did not match exactly one native prompt');
    assert(items.some(item => item.role === 'assistant' && item.body.trim() === marker), 'Native Claude reply missing');
    const detail = await api(endpoint);
    assert(detail.phase === 'running' && detail.generation === generation, 'terminal identity changed');
    report = {
      result: 'PASS', generation, viewerConnections: origins.length, viewerOrigins: origins,
      closedViewers: server.wire.closed, chatPosts: server.sends.length,
      confirmedReceipt: true, nativePromptCount: rows.length, claudeReply: true,
    };
  } finally {
    try { await server.close(); } finally {
      try {
        if (mapped) {
          const removed = await onDevice('reverse', '--remove', mapping);
          assert.equal(removed.code, 0, 'Could not remove the smoke ADB reverse mapping');
        }
      } finally {
        if (launched) {
          const remaining = await onDevice('shell', 'pm', 'path', appId);
          if (remaining.stdout.includes('package:')) {
            const removed = await onDevice('uninstall', appId);
            assert(removed.code === 0 && removed.stdout.trim() === 'Success',
              'Could not remove the installed smoke APK');
          }
        }
      }
    }
  }
  await writeFile(reportPath, JSON.stringify(report, null, 2) + '\n');
  return report;
}
