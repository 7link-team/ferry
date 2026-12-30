/** Real API Agent retry controls against a loopback OpenAI-compatible provider. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { access, mkdir, open, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join, relative } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { preview } from 'vite';
import { builtBinary, evidence, freePort, launchBrowser, repo } from '../lib/env.mjs';

assert(process.env.FERRY_BINARY, 'Set FERRY_BINARY to the fixed verification build of ferry-server');
const binary = builtBinary('ferry-server');
await access(binary);
await access(join(repo, 'dist', 'index.html'));

const automatic = 'retry-e2e-automatic';
const manual = 'retry-e2e-manual';
const oldInput = 'retry-e2e-old-input';
const newInput = 'retry-e2e-new-input';
const tracked = [automatic, manual, newInput, oldInput];
const attempts = [];
const count = marker => attempts.filter(item => item.marker === marker).length;
const answer = marker => `Fixture completed ${marker}.`;
const model = createServer(async (req, res) => {
  if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
    res.writeHead(404).end();
    return;
  }
  try {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks));
    const userMessages = body.messages.filter(message => message.role === 'user').map(message =>
      typeof message.content === 'string' ? message.content : message.content.map(part => part.text ?? '').join(''));
    const marker = tracked.find(value => userMessages.at(-1)?.includes(value));
    if (marker) {
      attempts.push({ marker, oldInputOccurrences: userMessages.join('\n').split(oldInput).length - 1 });
      if (marker !== newInput && count(marker) === 1) {
        res.writeHead(429, { 'content-type': 'application/json', 'retry-after': '10' });
        res.end(JSON.stringify({ error: { message: 'Fixture rate limit', type: 'rate_limit_error' } }));
        return;
      }
    }
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({
      id: 'retry-fixture', object: 'chat.completion', model: body.model,
      choices: [{ index: 0, finish_reason: 'stop', message: { role: 'assistant', content: marker ? answer(marker) : 'Fixture ready.' } }],
      usage: { prompt_tokens: 5, completion_tokens: 5, total_tokens: 10 },
    }));
  } catch {
    res.writeHead(400).end();
  }
});

async function until(check, description, timeout = 30_000) {
  const deadline = Date.now() + timeout;
  do {
    const value = await check();
    if (value) return value;
    await delay(200);
  } while (Date.now() < deadline);
  throw new Error(`Timed out waiting for ${description}`);
}

const work = join(repo, '.tmp', 'conversation-retry-ui');
const data = join(work, 'data');
await mkdir(work, { recursive: true });
assert.equal(relative(work, await realpath(work)), '', 'The retry fixture directory must resolve inside the workspace');
const lockPath = join(work, 'run.lock');
const lock = await open(lockPath, 'wx');
let log, server, serverClosed, vite, browser, shots;
try {
  await rm(data, { recursive: true, force: true });
  await mkdir(data);
  shots = await evidence('conversation-retry-ui');
  await Promise.all(['desktop.png', 'pad.png', 'pad-cooldown.png', 'phone.png', 'report.json']
    .map(name => rm(join(shots, name), { force: true })));
  await new Promise((resolve, reject) => model.once('error', reject).listen(0, '127.0.0.1', resolve));
  const modelUrl = `http://127.0.0.1:${model.address().port}/v1`;
  const port = await freePort();
  const backend = `http://127.0.0.1:${port}`;
  log = await open(join(work, 'server.log'), 'w');
  const env = { ...process.env, FERRY_DATA_DIR: data, FERRY_BIND: `127.0.0.1:${port}` };
  for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
  server = spawn(binary, [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
  let spawnError;
  server.on('error', error => { spawnError = error; });
  serverClosed = new Promise(resolve => server.once('close', resolve));
  await until(async () => {
    if (spawnError) throw spawnError;
    assert.equal(server.exitCode, null, `Server exited. See ${join(work, 'server.log')}`);
    return fetch(`${backend}/api/status`).then(response => response.ok, () => false);
  }, 'Server readiness', 60_000);

  vite = await preview({ root: repo, preview: { host: '127.0.0.1', port: await freePort(),
    strictPort: true, open: false, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await launchBrowser();
  const owner = await browser.newContext({ locale: 'en-US' });
  async function api(path, data) {
    const method = data ? 'POST' : 'GET';
    const response = await owner.request.fetch(`${backend}/api${path}`, {
      method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' }, ...(data ? { data } : {}),
    });
    assert(response.ok(), `${method} ${path} returned ${response.status()}`);
    return response.json();
  }
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-conversation-retry',
    token: (await readFile(join(data, 'setup-token'), 'utf8')).trim() });
  const ws = (await api('/workspaces', { name: 'Retry acceptance', slug: 'retry-acceptance' })).id;
  const root = `/workspaces/${ws}`;
  const me = await api('/me');
  const grants = me.workspaces.find(workspace => workspace.id === ws).permissions;
  const role = await api(`${root}/roles`, { name: 'Agent operator', permissions: grants.filter(permission =>
    ['collaboration.', 'conversations.', 'credentials.'].some(prefix => permission.startsWith(prefix))) });
  const profile = await api(`${root}/ai-models`, { name: 'Fixture model', kind: 'api', skip_check: true,
    state: 'enabled', default_model: 'fixture', connection: { name: 'Fixture connection', api_key: 'fixture-key',
      protocol: 'openai', base_url: modelUrl, qps: 1000, concurrency: 10, monthly_limit_micros: 0, prices: [] } });
  const agent = await api(`${root}/ai-agents`, { name: 'Retry fixture Agent', model_profile_id: profile.id,
    model: 'fixture', platform_role_id: role.id, owner_id: me.user.id, visibility: 'workspace', state: 'enabled', system_prompt: '' });

  async function conversation(device, width, height, hasTouch = false, isMobile = false) {
    const room = await api(`${root}/conversations`, { agent_id: agent.id, title: `Retry acceptance ${device}` });
    const context = await browser.newContext({ locale: 'en-US', viewport: { width, height }, hasTouch, isMobile });
    await context.addCookies(await owner.cookies());
    const page = await context.newPage();
    page.setDefaultTimeout(12_000);
    const path = `${root}/conversations/${room.id}`;
    await page.goto(`${origin}/en-US${path}`);
    return { page, path, device };
  }

  async function checkControl(chat, button, touch = true) {
    await button.click({ trial: true });
    const box = await button.boundingBox();
    const { width } = chat.page.viewportSize();
    assert(box && box.x >= 0 && box.x + box.width <= width + 1, `${chat.device} control fits the viewport`);
    if (touch) assert(box.width >= 44 && box.height >= 44, `${chat.device} retry action has a 44px target`);
    assert(await chat.page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1),
      `${chat.device} page has no horizontal overflow`);
  }

  async function send(chat, marker) {
    const composer = chat.page.locator('[data-conversation-composer]');
    await composer.locator('textarea').fill(marker);
    const submit = composer.locator('button[type=submit]');
    await checkControl(chat, submit, false);
    await submit.click();
  }

  async function waitForRetry(chat) {
    const card = chat.page.locator('[data-turn-retry]');
    await card.getByText('Waiting to retry', { exact: true }).waitFor();
    const id = await card.getAttribute('data-turn-retry');
    const turn = (await api(chat.path)).turns.find(item => item.id === id);
    assert.equal(turn?.state, 'retry_wait');
    assert.equal(turn.retry.attempt, 1);
    assert.equal(turn.retry.max_attempts, 10);
    assert(turn.retry.next_attempt_at > Date.now(), 'retry is scheduled in the future');
    const cancel = card.getByRole('button', { name: 'Cancel retry', exact: true });
    await checkControl(chat, cancel);
    await chat.page.screenshot({ path: join(shots, `${chat.device}.png`) });
    return { card, cancel, id, due: turn.retry.next_attempt_at };
  }

  async function turnState(chat, id, state) {
    await until(async () => (await api(chat.path)).turns.find(turn => turn.id === id)?.state === state,
      `${chat.device} turn ${id} to be ${state}`);
  }

  function reply(chat, marker) {
    return chat.page.locator('[data-message-bubble]').getByText(answer(marker), { exact: true });
  }

  async function beyondDue(timestamp) {
    // Leave several worker polls after the original scheduled attempt.
    await delay(Math.max(0, timestamp + 4_000 - Date.now()));
  }

  const desktop = await conversation('desktop', 1366, 900);
  await send(desktop, automatic);
  const scheduled = await waitForRetry(desktop);
  assert.equal(count(automatic), 1);
  const seconds = async () => Number(/Attempt 1 of 10 in (\d+) s/.exec(await scheduled.card.textContent())?.[1]);
  const firstSeconds = await seconds();
  assert(firstSeconds > 0, 'countdown shows the first attempt and time left');
  await until(async () => (await seconds()) < firstSeconds, 'the countdown to decrease', 4_000);
  await reply(desktop, automatic).waitFor({ timeout: 30_000 });
  await turnState(desktop, scheduled.id, 'completed');
  await scheduled.card.waitFor({ state: 'detached' });
  assert.equal(count(automatic), 2);

  const pad = await conversation('pad', 900, 800, true);
  await send(pad, manual);
  const cancelled = await waitForRetry(pad);
  await cancelled.cancel.click();
  await turnState(pad, cancelled.id, 'cancelled');
  const retryNow = cancelled.card.getByRole('button', { name: 'Retry now', exact: true });
  const cooldown = cancelled.card.getByText(/^Manual retry available in [1-9]\d* s$/);
  await cooldown.waitFor({ timeout: 5_000 });
  assert(await retryNow.isDisabled(), 'manual retry is disabled during the provider cooldown');
  assert.equal(await cancelled.cancel.count(), 0);
  await pad.page.screenshot({ path: join(shots, 'pad-cooldown.png') });
  await beyondDue(cancelled.due);
  assert.equal(count(manual), 1, 'cancelling prevents the scheduled provider request');
  await cooldown.waitFor({ state: 'detached' });
  await checkControl(pad, retryNow);
  await retryNow.click();
  await reply(pad, manual).waitFor({ timeout: 30_000 });
  await turnState(pad, cancelled.id, 'completed');
  assert.equal(count(manual), 2);

  const phone = await conversation('phone', 390, 844, true, true);
  await send(phone, oldInput);
  const superseded = await waitForRetry(phone);
  await send(phone, newInput);
  await reply(phone, newInput).waitFor({ timeout: 30_000 });
  await turnState(phone, superseded.id, 'cancelled');
  await superseded.card.waitFor({ state: 'detached' });
  await beyondDue(superseded.due);
  assert.equal(count(oldInput), 1, 'the superseded turn never makes its own second request');
  assert.equal(count(newInput), 1);
  assert.equal(attempts.find(item => item.marker === newInput).oldInputOccurrences, 1,
    'the new turn receives the earlier input exactly once');
  assert.equal(count(automatic), 2);
  assert.equal(count(manual), 2);
  await writeFile(join(shots, 'report.json'), JSON.stringify({ passed: true, attempts }, null, 2));
  console.log(`PASS conversation retry UI (desktop, pad, phone). Evidence: ${shots}`);
} finally {
  try {
    if (server && server.exitCode === null) server.kill();
    await Promise.all([
      serverClosed,
      browser?.close(),
      vite?.close(),
      model.listening && new Promise(resolve => {
        model.close(resolve);
        model.closeAllConnections();
      }),
    ]);
  } finally {
    await log?.close();
    await lock.close();
    await rm(lockPath, { force: true });
  }
}
