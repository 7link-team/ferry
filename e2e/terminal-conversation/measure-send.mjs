// Windows, with an isolated terminal-conversation-test server and Runner, and
// Claude already signed in. Run: node e2e/terminal-conversation/measure-send.mjs 20
// TERMINAL_MEASURE_URL is the server origin. TERMINAL_MEASURE_COOKIE is the
// test user's Cookie header. Set TERMINAL_MEASURE_WORKSPACE, _HOST, _AGENT,
// _REVISION and _CWD to the test resources. Each trial creates and stops a lane.
// RESTART and NODE_CHANGE, when set, are JSON argv arrays for local test
// commands that restart this Runner or move its owner to OTHER_URL. The
// script calls them at a boundary observed by the test-build Runner.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { parseArgs } from 'node:util';
import { launchBrowser } from '../lib/env.mjs';
import { wait } from '../lib/conversation-stream.mjs';
import { setTimeout as delay } from 'node:timers/promises';
import { appendNativeUserRows, inspectNativeInputs } from './send-evidence.mjs';

const env = key => process.env[`TERMINAL_MEASURE_${key}`];
const clusterHandoff = env('NODE_CHANGE_IPC') === '1' && process.connected;
const locale = JSON.parse(await readFile(new URL('../../src/shared/i18n/locales/conversations.json', import.meta.url), 'utf8'));
const label = key => locale[key][0];
function creationId() {
  const time = Date.now().toString(16).padStart(12, '0');
  const tail = randomUUID().slice(15);
  return `${time.slice(0, 8)}-${time.slice(8)}-7${tail}`;
}
const cases = [
  ['idle', id => `Reply OK. Trial ${id}`],
  ['multiline', id => `Reply OK.\nTrial ${id}\nFinal line`],
  ['chinese', id => `请只回复好。试验 ${id}`],
  ['emoji', id => `Reply OK 🙂 ${id}`],
  ['slash', id => `/help ${id}`],
  ['bang', id => `!echo ${id}`],
  ['hash', id => `# Reply OK ${id}`],
  ['at-start', id => `@ Reply OK ${id}`],
  ['at-end', id => `Trial ${id} @measure`],
  ['busy', id => `Reply OK. Trial ${id}`],
  ...['draft', 'approval', 'echo-failure'].map(name =>
    [name, id => `Reply OK. Trial ${id}`, true]),
  ...['disconnect', 'node-change', 'runner-restart'].flatMap(fault =>
    ['after-typing', 'after-return', 'before-confirmation'].map(phase =>
      [`${fault}/${phase}`, id => `Reply OK. Trial ${id}`, true])),
];

async function addCookies(context, origin) {
  await context.addCookies(env('COOKIE').split(/;\s*/).map(pair => {
    const equal = pair.indexOf('=');
    return { url: origin, name: pair.slice(0, equal), value: pair.slice(equal + 1) };
  }));
}

async function connect(browser, origin, endpoint, generation) {
  const context = await browser.newContext();
  try {
    await addCookies(context, origin);
    const page = await context.newPage();
    let handshakeStatus, socketError;
    page.on('websocket', socket => {
      socket.on('socketerror', message => {
        handshakeStatus = Number(/response code: ([45]\d\d)\b/i.exec(message)?.[1]) || undefined;
        socketError = /(?:net::)?ERR_[A-Z_]+/.exec(message)?.[0];
      });
    });
    // Use a real loopback response so Chromium classifies this document and its
    // WebSocket in the same network address space.
    const loaded = await page.goto(origin + '/api/status');
    assert(loaded?.ok(), 'terminal fixture origin unavailable');
    await page.evaluate(({ endpoint, generation }) => {
      const url = new URL(endpoint + '/stream', location.href);
      url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const ws = new WebSocket(url);
      const send = (type, args = {}) => ws.send(JSON.stringify({ type, generation, ...args }));
      const state = window.trialSocket = { connection: undefined, reason: undefined, epoch: null,
        ack: false, applied: false, closed: false, frames: [], input: null, send };
      ws.onopen = () => send('subscribe', { after: null });
      ws.onclose = event => { state.closed = event.code; };
      ws.onmessage = ({ data }) => {
        const frame = JSON.parse(data);
        if (state.frames.length < 10) state.frames.push(frame.type);
        if (frame.type === 'chat_state') { state.connection = frame.connection_id; state.reason = frame.chat.reason; }
        if (frame.type === 'writer_state') state.epoch = frame.epoch;
        if (frame.type === 'input_result') {
          state.input = { epoch: frame.epoch, seq: frame.seq, status: frame.status };
          state.applied = frame.status === 'applied';
        }
        if (frame.type === 'snapshot' && frame.part === frame.parts - 1
          || frame.type === 'output' || frame.type === 'resize') { send('ack', { seq: frame.seq }); state.ack = true; }
      };
    }, { endpoint, generation });
    await page.waitForFunction(() => window.trialSocket.connection || window.trialSocket.closed,
      undefined, { timeout: 15_000 });
    const { connection, frames, closed } = await page.evaluate(() => {
      const { connection, frames, closed } = window.trialSocket;
      return { connection, frames, closed };
    });
    if (!connection) throw Object.assign(new Error('terminal viewer closed before subscribing'), {
      status: handshakeStatus, viewer: { frames, closed, socketError },
    });
    async function acquire() {
      await page.waitForFunction(() => window.trialSocket.ack);
      await page.evaluate(() => window.trialSocket.send('acquire'));
      await page.waitForFunction(() => window.trialSocket.epoch != null);
      return page.evaluate(() => window.trialSocket.epoch);
    }
    async function release() {
      await page.evaluate(() => { const { send, epoch } = window.trialSocket; send('release', { epoch }); });
      await page.waitForFunction(() => window.trialSocket.epoch == null);
    }
    return {
      connection,
      reason: () => page.evaluate(() => window.trialSocket.reason),
      busy: () => page.waitForFunction(() => window.trialSocket.reason === 'busy', undefined, { timeout: 10_000 }),
      idle: () => page.waitForFunction(() => window.trialSocket.reason === null, undefined, { timeout: 60_000 }),
      acquire, release,
      closed: () => page.waitForFunction(() => window.trialSocket.closed, undefined, { timeout: 10_000 }),
      staleInput: async (oldEpoch, marker) => {
        const current = await acquire();
        assert.notEqual(oldEpoch, current, 'B reused the old writer epoch');
        try {
          await page.evaluate(({ epoch, marker }) => window.trialSocket.send('input', { epoch, seq: 1,
            text: 'stale-' + marker }), { epoch: oldEpoch, marker });
          await page.waitForFunction(epoch => window.trialSocket.input?.epoch === epoch &&
            window.trialSocket.input.seq === 1, oldEpoch);
          const status = await page.evaluate(() => window.trialSocket.input.status);
          assert(['unknown', 'rejected'].includes(status), 'B accepted stale-epoch input');
          return status;
        } finally { await release(); }
      },
      draft: async () => {
        await acquire();
        await page.evaluate(() => {
          const { send, epoch } = window.trialSocket;
          send('input', { epoch, seq: 1, text: 'draft-ferry-measure ' });
        });
        await page.waitForFunction(() => window.trialSocket.applied);
        await page.evaluate(() => { const { send, epoch } = window.trialSocket; send('release', { epoch }); });
        await page.waitForFunction(() => window.trialSocket.reason === 'draft');
      },
      close: () => context.close(),
    };
  } catch (error) {
    await context.close();
    throw error;
  }
}

async function busyQueue(browser, origin, endpoint, socket, post, text, trial) {
  const width = trial % 2 === 0 ? 1440 : 390;
  const context = await browser.newContext({ viewport: { width, height: 820 }, locale: 'en-US', hasTouch: width < 768 });
  try {
    await addCookies(context, origin);
    const page = await context.newPage();
    const posts = [];
    page.on('request', request => {
      if (request.method() === 'POST' && new URL(request.url()).pathname === endpoint + '/messages') {
        posts.push(request.postDataJSON().text);
      }
    });
    const room = page.locator('[data-terminal-conversation]');
    const input = room.locator('#terminal-chat-message');
    const composer = room.locator('form').filter({ has: page.locator('#terminal-chat-message') });
    const bubble = text => room.locator('[data-message-bubble]').filter({ hasText: text });
    const button = (scope, key) => scope.getByRole('button', { name: label(key), exact: true });
    const queue = async text => {
      await input.fill(text);
      await composer.locator('button[type=submit]').click();
      await bubble(text).getByText(label('terminalChatQueued'), { exact: true }).waitFor({ timeout: 5_000 });
    };
    const primer = 'Without using tools, write the integers 1 through 1800, one per line.';
    const first = await post(randomUUID(), primer);
    assert.equal(first.result.status, 'sent');
    await socket.busy();
    await page.goto(`${origin}/en-US/workspaces/${encodeURIComponent(env('WORKSPACE'))}/conversations/terminal/${endpoint.split('/').at(-1)}`);
    await button(room.getByRole('group', { name: label('terminalSwitch') }), 'terminalChat').click();
    const restored = 'Return to composer ' + randomUUID();
    await queue(restored);
    await page.reload();
    await input.waitFor({ timeout: 10_000 });
    assert.equal(await input.inputValue(), restored);
    assert.equal(await bubble(restored).count(), 0);
    const second = 'Reply OK. Queue second ' + randomUUID();
    const cancelled = 'Cancelled ' + randomUUID();
    await queue(text + ' original');
    await queue(second);
    await queue(cancelled);
    await button(bubble(cancelled), 'terminalChatCancel').click();
    await bubble(cancelled).waitFor({ state: 'detached', timeout: 5_000 });
    const editing = bubble(text + ' original');
    await button(editing, 'terminalChatEdit').click();
    const editor = room.locator('form').filter({ has: page.locator('textarea[name=message]') });
    await editor.locator('textarea').fill(text);
    await button(editor, 'terminalChatSave').click();
    assert.equal(await socket.reason(), 'busy');
    assert.deepEqual(posts, []);
    const isSend = response => response.request().method() === 'POST'
      && new URL(response.url()).pathname === endpoint + '/messages';
    const [firstResponse, secondResponse] = await Promise.all([text, second].map(prompt =>
      page.waitForResponse(response => isSend(response) && response.request().postDataJSON().text === prompt,
        { timeout: 65_000 })));
    assert(firstResponse.ok() && secondResponse.ok());
    const [reply, followup] = await Promise.all([firstResponse.json(), secondResponse.json()]);
    assert.equal(followup.result.status, 'sent');
    assert.deepEqual(posts, [text, second]);
    return { ...reply, nativeQueue: [
      { text: primer, offset: first.result.line_offset },
      { text, offset: reply.result.line_offset },
      { text: second, offset: followup.result.line_offset },
    ] };
  } finally {
    await context.close();
  }
}

async function localCommand(key) {
  if (key === 'RESTART' && !env(key) && process.connected) {
    const response = once(process, 'message', { signal: AbortSignal.timeout(30_000) });
    process.send('restart-runner');
    const [result] = await response;
    return result === 'runner-restarted';
  }
  const argv = JSON.parse(env(key) ?? '[]');
  if (!Array.isArray(argv) || !argv.length || !argv.every(arg => typeof arg === 'string')) return false;
  const [file, ...args] = argv;
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, { stdio: 'ignore', windowsHide: true, signal: AbortSignal.timeout(30_000) });
    child.once('error', reject);
    child.once('exit', code => resolve(code === 0));
  });
}

async function handoff(action, fields = {}) {
  const response = once(process, 'message', { signal: AbortSignal.timeout(150_000) });
  process.send({ scope: 'terminal-handoff', action, ...fields });
  const [result] = await response;
  assert(result?.scope === 'terminal-handoff' && result.ok, `terminal handoff failed at ${action}`);
}

async function sendFromPage(browser, origin, endpoint, prompt, armFault) {
  const context = await browser.newContext({ locale: 'en-US' });
  try {
    await addCookies(context, origin);
    await context.addInitScript(() => localStorage.setItem('terminal-conversation-view', 'chat'));
    const page = await context.newPage();
    const sendPath = endpoint + '/messages';
    const submit = page.locator('form').filter({ has: page.locator('#terminal-chat-message') });
    const posts = [];
    let armed = false;
    let armError;
    await page.route(url => url.pathname === sendPath, async route => {
      if (route.request().method() !== 'POST') {
        await route.continue();
        return;
      }
      const data = route.request().postDataJSON();
      posts.push(data);
      if (posts.length === 1) {
        try {
          assert.equal(data.text, prompt);
          await armFault(data.request_id);
          armed = true;
        } catch (error) {
          armError = error;
          await route.abort();
          return;
        }
      }
      await route.continue();
    });
    await page.goto(`${origin}/en-US/workspaces/${encodeURIComponent(env('WORKSPACE'))}/conversations/terminal/${endpoint.split('/').at(-1)}`);
    await submit.locator('#terminal-chat-message').fill(prompt, { timeout: 35_000 });
    await submit.locator('button[type=submit]').click({ timeout: 35_000 });
    await wait('Web chat request with armed fault', () => {
      if (armError) throw armError;
      return armed;
    }, 10_000);
    const bubble = page.locator('[data-message-bubble]').filter({ hasText: prompt });
    await bubble.getByText(label('terminalChatSending'), { exact: true }).waitFor();
    return {
      requestId: posts[0].request_id,
      async reloadAndCheck() {
        await page.reload();
        await bubble.getByText(label('terminalChatUnconfirmed'), { exact: true }).waitFor();
        assert.equal(await bubble.getByText(label('terminalChatSending'), { exact: true }).count(), 0);
      },
      async close() {
        try { assert.equal(posts.length, 1, 'Web chat unexpectedly resubmitted the message'); }
        finally { await context.close(); }
      },
    };
  } catch (error) {
    await context.close();
    throw error;
  }
}

async function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true, options: { case: { type: 'string', multiple: true } },
  });
  const n = Number(positionals[0] ?? 20);
  const requested = values.case ?? [];
  assert(positionals.length <= 1 && requested.every(name => cases.some(([key]) => key === name)),
    'unknown terminal measurement case or argument');
  const selected = requested.length ? cases.filter(([name]) => requested.includes(name)) : cases;
  if (process.platform !== 'win32' || !Number.isSafeInteger(n) || n < 1 ||
      !['URL', 'COOKIE', 'WORKSPACE', 'HOST', 'AGENT', 'REVISION', 'CWD'].every(env)) {
    console.log(JSON.stringify({ configured: 0, cases: cases.length }));
    process.exitCode = 1;
    return;
  }
  const origin = new URL(env('URL')).origin;
  const request = async (path, body, connection, target = origin) => {
    const response = await fetch(new URL(path, target), {
      method: body === undefined ? 'GET' : 'POST',
      headers: { cookie: env('COOKIE'), origin: target, 'content-type': 'application/json',
        'x-ferry-request': '1',
        ...(connection ? { 'x-terminal-connection': connection } : {}) },
      body: body === undefined ? undefined : JSON.stringify(body),
      redirect: 'error',
      signal: AbortSignal.timeout(65_000),
    });
    if (!response.ok) throw Object.assign(new Error('measurement HTTP failure'), { status: response.status });
    const text = await response.text();
    return text ? JSON.parse(text) : null;
  };
  const root = `/api/workspaces/${encodeURIComponent(env('WORKSPACE'))}/terminal-conversations`;
  const capability = await request(`${root}/capability?agent_id=${encodeURIComponent(env('AGENT'))}&host_id=${encodeURIComponent(env('HOST'))}`);
  if (!capability.terminal_v1) throw new Error('measurement capability false');
  const browser = await launchBrowser();
  try {
  for (const [name, prompt, inject] of selected) {
    const totals = { trials: n, sent: 0, waited: 0, rejected: 0, unconfirmed: 0,
      duplicates: 0, wrongApproval: 0, joinedDraft: 0, missing: 0, failed: 0,
      contentMismatch: 0, wrongNativeQueue: 0, nativeVerified: 0,
      uncovered: 0, receiptUnavailable: 0, browserRecovered: 0, totalMs: 0, maxMs: 0 };
    for (let trial = 0; trial < n; trial++) {
      let endpoint;
      let detail;
      let socket;
      let oldSocket;
      let trialState;
      let recovery;
      let target = origin;
      let oldEpoch, staleInput, oldViewerClosed;
      const started = performance.now();
      let browserSend;
      let requestId = randomUUID();
      const marker = randomUUID();
      const staleMarker = randomUUID();
      const text = prompt(marker);
      const [fault, phase] = name.split('/');
      const realHandoff = fault === 'node-change' && clusterHandoff;
      let lane;
      try {
        if (realHandoff) await handoff('begin', { name, trial: trial + 1 });
        const creation = await request(root, {
          host_id: env('HOST'), agent_id: env('AGENT'), revision_id: env('REVISION'),
          request_id: creationId(), cwd: env('CWD'), title: 'Terminal send measurement',
        });
        endpoint = `${root}/${creation.id}`;
        for (let attempt = 0; attempt < 60; attempt++) {
          detail = await request(endpoint);
          if (detail.phase === 'running') break;
          await delay(500);
        }
        if (detail.phase !== 'running') throw new Error('measurement lane unavailable');
        lane = { id: String(creation.id), generation: detail.generation };
        socket = await connect(browser, origin, endpoint, detail.generation);
        await socket.idle();
        const post = (id, text) => request(endpoint + '/messages', {
          generation: detail.generation, request_id: id, text,
        }, socket.connection);
        if (realHandoff) {
          const primer = await post(randomUUID(), 'Reply only OK. Terminal handoff primer ' + randomUUID());
          assert.equal(primer.result.status, 'sent', 'could not establish an original native prompt');
          await socket.idle();
          await handoff('record', lane);
          oldEpoch = await socket.acquire();
          await socket.release();
          await socket.idle();
        }
        const probe = (fault) => request(endpoint + '/chat-trials', {
          generation: detail.generation, request_id: requestId, fault,
        });
        if (name === 'draft') await socket.draft();
        if (name === 'runner-restart/after-typing') {
          await socket.close();
          socket = undefined;
          browserSend = await sendFromPage(browser, origin, endpoint, text, async id => {
            requestId = id;
            await probe('after_typing');
          });
        } else if (name === 'approval' || name === 'echo-failure' || phase) {
          await probe(phase ? phase.replaceAll('-', '_') : name === 'approval' ? 'approval' : 'missing_echo');
        }
        const answer = browserSend
          ? Promise.resolve(null)
          : name === 'busy'
          ? busyQueue(browser, origin, endpoint, socket, post, text, trial)
          : post(requestId, text).catch(() => null);
        if (phase) {
          for (let i = 0; i < 160; ++i) {
            try { trialState = await probe(); } catch { /* The owner can be briefly busy. */ }
            if (trialState?.reached) break;
            await delay(35);
          }
          if (!trialState?.reached || trialState.returned !== (phase !== 'after-typing')) {
            totals.uncovered++;
            await answer;
            continue;
          }
          if (realHandoff) oldSocket = socket;
          else await socket?.close();
          socket = undefined;
          if (fault === 'node-change') {
            if (realHandoff) {
              target = new URL(env('OTHER_URL')).origin;
              await handoff('switch', { ...lane, returned: trialState.returned });
              await oldSocket.closed();
              oldViewerClosed = true;
            } else if (!env('OTHER_URL') || !await localCommand('NODE_CHANGE')) {
              totals.uncovered++;
              await answer;
              continue;
            } else {
              target = new URL(env('OTHER_URL')).origin;
            }
          } else if (fault === 'runner-restart' && !await localCommand('RESTART')) {
            totals.uncovered++;
            await answer;
            continue;
          }
          if (fault !== 'runner-restart') socket = await connect(browser, target, endpoint, detail.generation);
          if (browserSend) {
            await browserSend.reloadAndCheck();
            totals.browserRecovered++;
          }
          const receipt = endpoint + '/message-receipts/' + requestId + '?generation=' + detail.generation;
          try {
            for (let i = 0; i < 40; i++) {
              const lookup = await request(receipt, undefined, undefined, target);
              assert.equal(lookup.send_id, requestId);
              recovery = lookup.result;
              if (recovery.status !== 'sending') break;
              await delay(100);
            }
            if (recovery.status === 'never_admitted' || recovery.status === 'sending') totals.missing++;
          } catch (error) {
            // A replacement Runner may lack the old Job. Exact recovery is then
            // unverified even when the page can report an uncertain delivery.
            if (fault !== 'runner-restart' || ![409, 503].includes(error.status)) throw error;
            totals.receiptUnavailable++;
            totals.uncovered++;
            recovery = { status: 'unconfirmed' };
          }
        }
        const reply = await answer;
        if (name === 'busy') totals.waited++;
        const result = recovery ?? reply?.result ?? { status: 'unconfirmed' };
        if (realHandoff) {
          assert(recovery, 'receipt was unavailable after attaching on B');
          assert(phase === 'after-typing' ? recovery.status === 'not_sent'
            : ['sent', 'unconfirmed'].includes(recovery.status), 'receipt contradicted the observed Return boundary');
          staleInput = await socket.staleInput(oldEpoch, staleMarker);
        }
        if (recovery && (reply?.result.status === 'sent' && recovery.status === 'not_sent'
          || reply?.result.status === 'not_sent' && recovery.status === 'sent')) totals.failed++;
        if (name === 'approval' || name === 'echo-failure') {
          trialState = await probe();
          if (!trialState.reached) totals.uncovered++;
          if (trialState.returned && name === 'approval') totals.wrongApproval++;
          if (trialState.returned && name === 'echo-failure') totals.failed++;
        }
        if (result.status === 'sent') totals.sent++;
        else if (result.status === 'not_sent') totals.rejected++;
        else if (result.status === 'unconfirmed') totals.unconfirmed++;
        else totals.failed++;

        const until = performance.now() + (result.status === 'not_sent' || phase === 'after-typing' ? 3_000 : 60_000);
        let cursor;
        let firstSeen;
        const records = new Map();
        let native;
        do {
          const page = await request(`${endpoint}/messages?limit=100${cursor ?
            `&line_offset=${cursor.line_offset}&block_no=${cursor.block_no}` : ''}`, undefined, undefined, target);
          appendNativeUserRows(records, page.items);
          cursor = page.items.at(-1) ?? cursor;
          native = inspectNativeInputs(records, marker, text, result.line_offset, reply?.nativeQueue);
          if (native.count > 1) break;
          if (native.count === 1 && (!reply?.nativeQueue || records.size >= reply.nativeQueue.length)) {
            firstSeen ??= performance.now();
          }
          if (page.items.length === 100 && performance.now() < until) continue;
          if (performance.now() >= until || (firstSeen !== undefined && performance.now() >= firstSeen + 3_000)) break;
          await delay(300);
        } while (true);

        if (native.count > 1) totals.duplicates++;
        if (native.joinedDraft) totals.joinedDraft++;
        if (native.contentMismatch) totals.contentMismatch++;
        if (native.wrongQueue) totals.wrongNativeQueue++;
        if (result.status === 'sent' && native.count === 1 && !native.contentMismatch && !native.wrongQueue) {
          totals.nativeVerified++;
        }
        if (realHandoff) {
          assert(![...records.values()].some(body => body.includes(staleMarker)), 'stale input reached native history');
          assert.equal(native.count, phase === 'after-typing' ? 0 : 1, 'handoff record count');
        }
        if ((result.status === 'sent' && !native.count)
            || (result.status === 'not_sent' && native.count)
            || (phase === 'after-typing' && native.count)) totals.missing++;
        if (name === 'slash' && result.reason !== 'slash'
            || name === 'draft' && result.reason !== 'draft'
            || name === 'echo-failure' && result.reason !== 'echo'
            || name === 'approval' && result.reason !== 'waiting'
            || name === 'busy' && (result.status !== 'sent' || !native.count)) totals.failed++;
        if (!inject && name !== 'slash' && !native.count
            && !(name.startsWith('at-') && result.reason === 'echo')) totals.failed++;
      } catch (error) {
        totals.failed++;
        console.error(JSON.stringify({ case: name, trial, error: error.name, status: error.status, viewer: error.viewer }));
      } finally {
        try { await browserSend?.close(); } catch { totals.failed++; }
        try { await socket?.close(); } catch { totals.failed++; }
        try { await oldSocket?.close(); } catch { totals.failed++; }
        if (endpoint) {
          try {
            const current = await request(endpoint, undefined, undefined, target);
            const restarted = fault === 'runner-restart' && Boolean(trialState?.reached);
            if (!restarted && current.phase !== 'ended') {
              await request(`${endpoint}/stops`, { generation: current.generation, confirmed: true }, undefined, target);
            }
            let proof = 'job_empty';
            if (restarted) {
              const unknown = await wait('unproven exit after forced Runner restart', async () => {
                const stopped = await request(endpoint, undefined, undefined, target);
                assert.notEqual(stopped.phase, 'ended', 'a Runner restart manufactured exit proof');
                return stopped.phase === 'unknown' && stopped;
              }, 35_000);
              assert.equal(unknown.exit_proof ?? null, null);
              await request(`${endpoint}/exit-confirmations`, {
                generation: unknown.generation, confirmed: true,
              }, undefined, target);
              proof = 'confirmed';
            }
            await wait('terminal exit', async () => {
              const stopped = await request(endpoint, undefined, undefined, target);
              if (stopped.phase !== 'ended') return false;
              assert.equal(stopped.exit_proof, proof);
              return true;
            }, 35_000);
            if (realHandoff && target !== origin) await handoff('exit', { ...lane, marker, staleMarker, receipt: recovery?.status,
              staleInput, oldViewerClosed });
          } catch (error) {
            totals.failed++;
            console.error(JSON.stringify({ case: name, trial, cleanup: error.name, status: error.status }));
          }
        }
        const ms = Math.round(performance.now() - started);
        totals.totalMs += ms;
        totals.maxMs = Math.max(totals.maxMs, ms);
      }
    }
    const summary = { case: name, approvalEvidence: name === 'approval' ? 'synthetic_hook' : undefined, ...totals };
    console.log(JSON.stringify(summary));
    if (process.connected) await new Promise((resolve, reject) => {
      process.send({ scope: 'terminal-measurement', summary }, error => error ? reject(error) : resolve());
    });
    if (totals.failed || totals.uncovered || totals.duplicates || totals.wrongApproval ||
        totals.joinedDraft || totals.missing || totals.contentMismatch || totals.wrongNativeQueue) process.exitCode = 1;
  }
  } finally { await browser.close(); }
}

try {
  await main();
} catch {
  console.log(JSON.stringify({ setupFailed: 1 }));
  process.exitCode = 1;
} finally {
  if (process.connected) process.disconnect();
}
