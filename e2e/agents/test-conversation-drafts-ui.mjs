import assert from 'node:assert/strict';
import { evidence } from '../lib/env.mjs';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { join } from 'node:path';

const shots = await evidence('conversation-drafts');
const input = page => page.locator('textarea').last();
const notice = page => page.locator('[data-draft-notice]');
const value = (page, text) => wait('composer has the expected draft', async () =>
  await input(page).inputValue({ timeout: 3000 }).catch(() => undefined) === text);
const pageErrors = [];
const secret = "private-draft-marker-" + crypto.randomUUID();

await acceptance(async ({ api, db, origin, room, pageFor, member, checkLogs, login }) => {
  const path = await room();
  const draft = path + '/draft';
  const id = path.split('/').at(-1);
  const stored = expected => wait('draft committed', async () => {
    const result = await api(draft);
    return result.body.prompt === expected && result;
  });

  const [firstSession, secondSession] = await Promise.all([login(), login()]);
  const first = await pageFor({ multiPage: true, storageState: firstSession.storageState });
  const second = await pageFor({ multiPage: true, width: 390, storageState: secondSession.storageState });
  const open = async page => {
    page.on('pageerror', error => pageErrors.push(error.message));
    await page.goto(origin + '/en-US' + path);
    await input(page).waitFor();
  };
  await Promise.all([open(first), open(second)]);

  // Dropping draft network traffic isolates the on-device reload assertion.
  const route = '**/api' + draft;
  await first.route(route, request => request.abort());
  await input(first).fill('Local copy before debounce');
  await first.reload();
  await value(first, 'Local copy before debounce');
  await notice(first).getByText('Draft not synced').waitFor();
  // The page may still have saved it while closing; with its reads blocked, the text shown came from this device.
  await first.unroute(route);
  await first.reload();
  await stored('Local copy before debounce');
  await value(second, 'Local copy before debounce');

  // Stop one device from reading or saving until the other device commits.
  await second.route(route, request => request.abort());
  await input(second).fill('Offline competing copy');
  await notice(second).getByText('Draft not synced').waitFor();
  await input(first).fill(secret);
  await stored(secret);
  await second.unroute(route);
  await second.reload();
  await notice(second).getByText('Another device has a newer draft.').waitFor();
  assert.equal(await input(second).inputValue(), 'Offline competing copy');
  for (const [name, width] of [['small', 320], ['phone', 390], ['pad', 900], ['desktop', 1440]]) {
    await second.setViewportSize({ width, height: 900 });
    assert.match(await notice(second).locator('[data-other-draft]').innerText(), new RegExp(secret));
    for (const option of ['Keep this draft', 'Use the other draft', 'Combine and edit'])
      await notice(second).getByRole('button', { name: option }).waitFor({ state: 'visible' });
    assert(await second.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await second.screenshot({ path: join(shots, name + '-conflict.png') });
    // The sentence gets a line of its own instead of a narrow column beside the buttons.
    const text = await notice(second).getByRole('status').boundingBox();
    assert(text.width >= Math.min(240, width - 60), `${name}: the notice is only ${text.width} px wide`);
  }
  await second.setViewportSize({ width: 390, height: 900 });
  await notice(second).getByRole('button', { name: 'Use the other draft' }).click();
  await value(second, secret);

  await input(first).fill('probe-turn-1');
  const before = await stored('probe-turn-1');
  await value(second, 'probe-turn-1');
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  let received;
  const posted = new Promise(resolve => { received = resolve; });
  await first.route('**/api' + path + '/turns', async request => {
    if (request.request().method() !== 'POST') return request.continue();
    received(request.request().postDataJSON());
    await gate;
    await request.continue();
  });
  try {
    await input(first).press('Enter');
    const request = await Promise.race([posted, first.waitForTimeout(10_000).then(() => null)]);
    assert(request, 'send did not reach the browser route');
    assert.equal(request.draft_version, before.version);
    // The composer is free while the message is still on its way.
    assert.equal(await input(first).inputValue(), '');
    await input(first).fill('Typed during send');
    // Hold the new edit on the first device so the second device must see the clear.
    await first.route(route, request => request.request().method() === 'PUT' ? request.abort() : request.continue());
    release();
    await value(second, '');
    await value(first, 'Typed during send');
    assert.equal((await api(draft)).version, before.version + 1);
  } finally { release(); }
  await first.unroute(route);
  await first.reload();
  await stored('Typed during send');
  await value(second, 'Typed during send');

  const outsider = await member('draft-outsider');
  const secretResponse = await fetch(origin + '/api' + draft, { headers: outsider.headers });
  assert.equal(secretResponse.status, 404);
  await secretResponse.body?.cancel();
  await wait('turn settled', async () => {
    const { turns } = await api(path);
    return turns.length === 1 && !['queued', 'running', 'waiting', 'stopping'].includes(turns[0].state);
  });
  await api(path, undefined, 'DELETE');
  assert.equal(db.prepare('SELECT count(*) AS n FROM ai_chat_drafts WHERE conversation_id = ?').get(id).n, 0);
  await wait('deleted draft removed from the device', () => second.evaluate(() =>
    Object.keys(sessionStorage).every(key => !key.startsWith('conversation-draft/'))));
  const logoutRoom = await room();
  await first.goto(origin + '/en-US' + logoutRoom);
  await input(first).fill('Survives sign-out on the server');
  await wait('logout draft committed', async () => (await api(logoutRoom + '/draft')).body.prompt === 'Survives sign-out on the server');
  await first.getByRole('button', { name: 'Owner', exact: true }).click();
  await first.getByRole('menuitem', { name: 'Sign out' }).click();
  await wait('signed-out device cleared its local copies', () => first.evaluate(() =>
    Object.keys(sessionStorage).every(key => !key.startsWith('conversation-draft/'))));
  assert.equal((await api(logoutRoom + '/draft')).body.prompt, 'Survives sign-out on the server');
  const stale = await firstSession.api(logoutRoom + '/draft').then(() => false, () => true);
  assert(stale, 'the signed-out session can still read drafts');
  checkLogs();
  assert.deepEqual(pageErrors, []);
  console.log('PASS P4 A18 reload, offline conflict, send, isolation, logout and deletion');
}, { 1: { lead_ms: 50, tail_ms: 100, fragments: [{ marker: 0, text: 'done' }], interval_ms: 0 } },
{ captureLogs: true, forbiddenLogText: secret, agentPermissions: ['conversations.read'] });
