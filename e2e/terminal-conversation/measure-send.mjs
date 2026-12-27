// Windows, with an isolated terminal-conversation-test server and Runner, and
// Claude already signed in. Run: node e2e/terminal-conversation/measure-send.mjs 20
// TERMINAL_MEASURE_URL is the server origin. TERMINAL_MEASURE_COOKIE is the
// test user's Cookie header. Set TERMINAL_MEASURE_WORKSPACE, _HOST, _AGENT,
// _REVISION and _CWD to the test resources. Each trial creates and stops a lane.
// RESTART and NODE_CHANGE, when set, are JSON argv arrays for local test
// commands that restart this Runner or move its owner to OTHER_URL. The
// script calls them at a boundary observed by the test-build Runner.
import { randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { chromium } from 'playwright';
import { setTimeout as delay } from 'node:timers/promises';

const env = key => process.env[`TERMINAL_MEASURE_${key}`];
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

async function connect(browser, origin, endpoint, generation) {
  const context = await browser.newContext();
  try {
    await context.addCookies(env('COOKIE').split(/;\s*/).map(pair => {
      const equal = pair.indexOf('=');
      return { url: origin, name: pair.slice(0, equal), value: pair.slice(equal + 1) };
    }));
    const page = await context.newPage();
    await page.route(origin + '/_terminal_measure', route => route.fulfill({ body: '<!doctype html>' }));
    await page.goto(origin + '/_terminal_measure');
    await page.evaluate(({ endpoint, generation }) => {
      const url = new URL(endpoint + '/stream', location.href);
      url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const ws = new WebSocket(url);
      const send = (type, args = {}) => ws.send(JSON.stringify({ type, generation, ...args }));
      const state = window.trialSocket = { connection: undefined, reason: undefined, epoch: null,
        ack: false, applied: false, send };
      ws.onopen = () => send('subscribe', { after: null });
      ws.onmessage = ({ data }) => {
        const frame = JSON.parse(data);
        if (frame.type === 'chat_state') { state.connection = frame.connection_id; state.reason = frame.chat.reason; }
        if (frame.type === 'writer_state') state.epoch = frame.epoch;
        if (frame.type === 'input_result') state.applied = frame.status === 'applied';
        if (frame.type === 'snapshot' && frame.part === frame.parts - 1
          || frame.type === 'output' || frame.type === 'resize') { send('ack', { seq: frame.seq }); state.ack = true; }
      };
    }, { endpoint, generation });
    await page.waitForFunction(() => !!window.trialSocket.connection, undefined, { timeout: 15_000 });
    return {
      connection: await page.evaluate(() => window.trialSocket.connection),
      reason: () => page.evaluate(() => window.trialSocket.reason),
      idle: () => page.waitForFunction(() => window.trialSocket.reason === null, undefined, { timeout: 60_000 }),
      draft: async () => {
        await page.waitForFunction(() => window.trialSocket.ack);
        await page.evaluate(() => window.trialSocket.send('acquire'));
        await page.waitForFunction(() => window.trialSocket.epoch != null);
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

async function localCommand(key) {
  const argv = JSON.parse(env(key) ?? '[]');
  if (!Array.isArray(argv) || !argv.length || !argv.every(arg => typeof arg === 'string')) return false;
  const [file, ...args] = argv;
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, { stdio: 'ignore', windowsHide: true, signal: AbortSignal.timeout(30_000) });
    child.once('error', reject);
    child.once('exit', code => resolve(code === 0));
  });
}

async function main() {
  const n = Number(process.argv[2] ?? 20);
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
        ...(connection ? { 'x-terminal-connection': connection } : {}) },
      body: body === undefined ? undefined : JSON.stringify(body),
      redirect: 'error',
      signal: AbortSignal.timeout(65_000),
    });
    if (!response.ok) throw new Error('measurement HTTP failure');
    const text = await response.text();
    return text ? JSON.parse(text) : null;
  };
  const root = `/api/workspaces/${encodeURIComponent(env('WORKSPACE'))}/terminal-conversations`;
  const capability = await request(`${root}/capability?agent_id=${encodeURIComponent(env('AGENT'))}&host_id=${encodeURIComponent(env('HOST'))}`);
  if (!capability.terminal_v1) throw new Error('measurement capability false');
  const browser = await chromium.launch({ headless: true });
  try {
  for (const [name, prompt, inject] of cases) {
    const totals = { trials: n, sent: 0, waited: 0, rejected: 0, unconfirmed: 0,
      duplicates: 0, wrongApproval: 0, joinedDraft: 0, missing: 0, failed: 0,
      uncovered: 0, totalMs: 0, maxMs: 0 };
    for (let trial = 0; trial < n; trial++) {
      let endpoint;
      let detail;
      let socket;
      let trialState;
      const started = performance.now();
      const requestId = randomUUID();
      const marker = randomUUID();
      const text = prompt(marker);
      try {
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
        socket = await connect(browser, origin, endpoint, detail.generation);
        await socket.idle();
        const post = (id, text) => request(endpoint + '/messages', {
          generation: detail.generation, request_id: id, text,
        }, socket.connection);
        const [fault, phase] = name.split('/');
        const probe = (fault) => request(endpoint + '/chat-trials', {
          generation: detail.generation, request_id: requestId, fault,
        });
        if (name === 'busy') {
          const first = await post(randomUUID(), 'Without using tools, write the integers 1 through 1800, one per line.');
          if (first.result.status !== 'sent') throw new Error('busy setup');
          if (await socket.reason() === 'busy') totals.waited++;
          else { totals.uncovered++; continue; }
          await socket.idle();
        }
        if (name === 'draft') await socket.draft();
        if (name === 'approval' || name === 'echo-failure' || phase) {
          await probe(phase ? phase.replaceAll('-', '_') : name === 'approval' ? 'approval' : 'missing_echo');
        }
        const answer = post(requestId, text).catch(() => null);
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
          await socket.close();
          socket = undefined;
          let target = origin;
          if (fault === 'node-change') {
            if (!env('OTHER_URL') || !await localCommand('NODE_CHANGE')) { totals.uncovered++; continue; }
            target = new URL(env('OTHER_URL')).origin;
          } else if (fault === 'runner-restart' && !await localCommand('RESTART')) {
            totals.uncovered++;
            continue;
          }
          if (fault !== 'runner-restart') socket = await connect(browser, target, endpoint, detail.generation);
          const receipt = endpoint + '/message-receipts/' + requestId + '?generation=' + detail.generation;
          if (fault === 'runner-restart') {
            // The command waits for the replacement Runner to be online. The old
            // Job may already have exited, in which case lookup can be unavailable.
            try { await request(receipt, undefined, undefined, target); } catch {}
          } else {
            const lookup = await request(receipt, undefined, undefined, target);
            if (lookup.result.status === 'never_admitted') totals.missing++;
          }
        }
        const reply = await answer;
        const result = reply?.result ?? { status: 'unconfirmed' };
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

        const until = performance.now() + (result.status === 'not_sent' ? 3_000 : 60_000);
        let cursor;
        let firstSeen;
        const offsets = new Set();
        do {
          const page = await request(`${endpoint}/messages?limit=100${cursor ?
            `&line_offset=${cursor.line_offset}&block_no=${cursor.block_no}` : ''}`);
          for (const row of page.items) {
            if (row.role === 'user' && row.body.includes(marker)) {
              offsets.add(row.line_offset);
              if (row.body.includes('draft-ferry-measure ')) totals.joinedDraft++;
            }
          }
          cursor = page.items.at(-1) ?? cursor;
          if (offsets.size > 1) break;
          if (offsets.size === 1) firstSeen ??= performance.now();
          await delay(300);
        } while (performance.now() < until &&
          (firstSeen === undefined || performance.now() < firstSeen + 3_000));

        if (offsets.size > 1) totals.duplicates++;
        if ((result.status === 'sent' && !offsets.size)
            || (result.status === 'not_sent' && offsets.size)) totals.missing++;
        if (name === 'slash' && result.reason !== 'slash'
            || name === 'draft' && result.reason !== 'draft'
            || name === 'echo-failure' && result.reason !== 'echo'
            || name === 'approval' && result.reason !== 'waiting'
            || name === 'busy' && (result.status !== 'sent' || !offsets.size)) totals.failed++;
        if (!inject && name !== 'slash' && !offsets.size
            && !(name.startsWith('at-') && result.reason === 'echo')) totals.failed++;
      } catch {
        totals.failed++;
      } finally {
        try { await socket?.close(); } catch { totals.failed++; }
        if (endpoint && detail) {
          try { await request(`${endpoint}/stops`, { generation: detail.generation, confirmed: true }); }
          catch { totals.failed++; }
        }
        const ms = Math.round(performance.now() - started);
        totals.totalMs += ms;
        totals.maxMs = Math.max(totals.maxMs, ms);
      }
    }
    console.log(JSON.stringify({ case: name, ...totals }));
    if (totals.failed || totals.uncovered || totals.duplicates || totals.wrongApproval ||
        totals.joinedDraft || totals.missing) process.exitCode = 1;
  }
  } finally { await browser.close(); }
}

try {
  await main();
} catch {
  console.log(JSON.stringify({ setupFailed: 1 }));
  process.exitCode = 1;
}
