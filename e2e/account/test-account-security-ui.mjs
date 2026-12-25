/** Real server and Chromium: devices, personal API tokens and password reset on the account pages. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, open, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createServer } from 'node:net';
import { builtBinary, evidence, launchBrowser } from '../lib/env.mjs';

const work = await mkdtemp(join(tmpdir(), 't37-'));
const output = await evidence('account-security');
const listener = createServer(); await new Promise(done => listener.listen(0, '127.0.0.1', done));
const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
await new Promise(done => listener.close(done));
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE', 'FERRY_MASTER_KEY', 'FERRY_MASTER_KEY_PREVIOUS']) delete env[key];
const log = await open(join(output, 'server.log'), 'w');
const binary = process.argv[2] ? resolve(process.argv[2]) : builtBinary('ferry-server');
const report = { work, origin, checks: [], screenshots: [], result: 'RUNNING' };
const pass = name => { report.checks.push(name); console.log('PASS', name); };
const wait = async fn => { for (let i = 0; i < 300; i++) { if (await fn()) return; await new Promise(done => setTimeout(done, 150)); } throw Error('timed out'); };
const server = spawn(binary, [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
let browser;
const call = context => async (path, data, method = data ? 'POST' : 'GET', status = 200, headers = {}) => {
  const response = await context.request.fetch(origin + '/api' + path, { method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US', ...headers }, ...(data ? { data } : {}) });
  assert.equal(response.status(), status, `${method} ${path}: ${await response.text()}`); return response;
};
const noOverflow = async page => assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'horizontal overflow');
try {
  await wait(async () => { assert.equal(server.exitCode, null); try { return (await fetch(origin + '/api/status')).ok; } catch { return false; } });
  browser = await launchBrowser();
  const owner = await browser.newContext({ userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36' });
  const phone = await browser.newContext({ userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1' });
  const o = call(owner), p = call(phone), anon = call(await browser.newContext());
  await o('/setup', { email: 'owner@example.invalid', name: 'Owner', password: 'security-test-pass', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = await (await o('/workspaces', { name: 'Operations', slug: 'ops', timezone: 'Asia/Kuala_Lumpur' })).json();
  await p('/sessions', { email: 'owner@example.invalid', password: 'security-test-pass' });
  const sessions = (await (await o('/profile/sessions')).json()).items;
  assert.equal(sessions.length, 2); assert.equal(sessions.filter(item => item.current).length, 1);
  assert(sessions.some(item => item.user_agent.includes('iPhone') && item.ip === '127.0.0.1'));
  pass('session list shows both devices with IP and User-Agent');
  const created = await (await o('/profile/tokens', { name: 'deploy-bot', workspace_id: workspace.id, expires_in_days: 30 })).json();
  assert(created.token.startsWith('fy_pat_'));
  const bearer = { Authorization: `Bearer ${created.token}` };
  await anon(`/workspaces/${workspace.id}/tags`, undefined, 'GET', 200, bearer);
  await anon('/me', undefined, 'GET', 403, bearer);
  await anon('/profile/tokens', undefined, 'GET', 403, bearer);
  pass('bearer token reads its workspace and is refused outside it');
  const listed = (await (await o('/profile/tokens')).json()).items;
  assert.equal(listed.length, 1); assert(!JSON.stringify(listed).includes(created.token));
  pass('token list never returns the secret');
  const status = await (await anon('/setup')).json(); assert.equal(status.password_reset, false);
  await anon('/password-reset/code', { email: 'owner@example.invalid' }, 'POST', 403);
  pass('password reset is unavailable without verified platform mail');

  const page = await owner.newPage();
  for (const [width, height] of [[1366, 900], [900, 1000], [390, 844]]) {
    await page.setViewportSize({ width, height });
    await page.goto(origin + '/en-US/account');
    await page.getByRole('tab', { name: 'Account security' }).or(page.getByRole('button', { name: 'Account security' })).or(page.getByRole('link', { name: 'Account security' })).first().click();
    await page.getByText('Signed-in devices').first().waitFor();
    await page.getByText('deploy-bot').waitFor();
    await page.getByText('This device').scrollIntoViewIfNeeded();
    await noOverflow(page);
    const path = join(output, `account-security-${width}.png`);
    await page.screenshot({ path, fullPage: true }); report.screenshots.push(path);
  }
  pass('account page renders sessions and tokens at 1366/900/390 without horizontal overflow');
  await page.getByRole('button', { name: 'Create token', exact: true }).click();
  await page.getByRole('dialog').waitFor();
  await page.locator('input[name="token_name"]').fill('phone-check');
  await noOverflow(page);
  await page.screenshot({ path: join(output, 'token-create-390.png') }); report.screenshots.push(join(output, 'token-create-390.png'));
  await page.getByRole('dialog').getByRole('button', { name: 'Create token', exact: true }).click();
  await page.locator('input[name="new_token"]').waitFor();
  const secret = await page.locator('input[name="new_token"]').inputValue();
  assert(secret.startsWith('fy_pat_'));
  await page.screenshot({ path: join(output, 'token-created-390.png') }); report.screenshots.push(join(output, 'token-created-390.png'));
  await page.getByRole('button', { name: 'Close', exact: true }).click();
  await page.getByText('phone-check').waitFor();
  assert(!(await page.content()).includes(secret));
  pass('created token is shown once and only its prefix stays listed');
  await page.getByRole('button', { name: 'Sign out all other devices', exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Confirm', exact: true }).click();
  await page.getByText('No other devices are signed in.').waitFor();
  await p('/me', undefined, 'GET', 401);
  pass('sign out other devices ends the phone session');

  // No SMTP server is available locally: the reset page is shown with the
  // public flag and the code endpoint answered by the browser, as the server
  // would answer for any address.
  const visitor = await browser.newContext();
  await visitor.route('**/api/setup', async route => { const response = await route.fetch(); await route.fulfill({ response, json: { ...(await response.json()), password_reset: true } }); });
  await visitor.route('**/api/password-reset/code', route => route.fulfill({ json: { retry_after: 60, expires_in: 1800 } }));
  const reset = await visitor.newPage();
  for (const [width, height] of [[1366, 900], [900, 1000], [390, 844]]) {
    await reset.setViewportSize({ width, height });
    await reset.goto(origin + '/en-US/login');
    await reset.getByRole('button', { name: 'Forgot password?', exact: true }).click();
    await reset.locator('input[name="email"]').fill('owner@example.invalid');
    await reset.getByRole('button', { name: 'Send code', exact: true }).click();
    await reset.locator('input[name="code"]').waitFor();
    await noOverflow(reset);
    const path = join(output, `password-reset-${width}.png`);
    await reset.screenshot({ path, fullPage: true }); report.screenshots.push(path);
  }
  pass('password reset page renders both steps at 1366/900/390 without horizontal overflow');
  report.result = 'PASS';
} catch (error) {
  report.result = 'FAIL'; report.error = String(error?.stack || error); console.error(error); process.exitCode = 1;
} finally {
  await browser?.close();
  if (server.exitCode === null) { const ended = once(server, 'exit'); server.kill(); await ended; }
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2));
}
