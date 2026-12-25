/**
 * Every list offers view, edit, clone and delete; every detail page offers
 * clone and edit; every edit page offers cancel and save. Clones real records
 * through the pages, and maintains a platform user including the password.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, open, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer as netServer } from 'node:net';
import { preview } from 'vite';
import { chromium } from 'playwright';

const freePort = async () => {
  const listener = netServer();
  await new Promise(r => listener.listen(0, '127.0.0.1', r));
  const port = listener.address().port;
  await new Promise(r => listener.close(r));
  return port;
};
const shots = process.env.SCREENSHOT_DIR;
if (shots) await mkdir(shots, { recursive: true });
const work = await mkdtemp(join(tmpdir(), 'standard-actions-'));
const port = await freePort();
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
const failures = [];
const step = async (name, run) => { try { await run(); console.log('ok   ' + name); } catch (error) { failures.push(name); await globalThis.failureShot?.(name.replace(/\W+/g, '-').slice(0, 40)).catch(() => {}); console.log('FAIL ' + name + '\n     ' + String(error.message).split('\n').slice(0, 6).join('\n     ')); } };
const client = () => {
  let cookie = '';
  return {
    cookies: () => cookie.split('; ').map(c => ({ name: c.slice(0, c.indexOf('=')), value: c.slice(c.indexOf('=') + 1), url: backend })),
    async call(path, data, method = data ? 'POST' : 'GET', expected) {
      const response = await fetch(`${backend}/api${path}`, { method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN', 'Content-Type': 'application/json', Cookie: cookie }, ...(data ? { body: JSON.stringify(data) } : {}), signal: AbortSignal.timeout(30000) });
      const set = response.headers.getSetCookie();
      if (set.length) cookie = set.map(c => c.split(';')[0]).join('; ');
      const text = await response.text();
      assert(expected ? response.status === expected : response.ok, `${method} ${path}: ${response.status} ${text}`);
      return text ? JSON.parse(text) : null;
    },
  };
};
try {
  for (let i = 0; ; i++) {
    assert.equal(server.exitCode, null, 'server exited');
    try { if ((await fetch(`${backend}/api/status`)).ok) break; } catch {}
    assert(i < 300, 'server startup timed out');
    await new Promise(r => setTimeout(r, 100));
  }
  vite = await preview({ preview: { host: '127.0.0.1', port: await freePort(), strictPort: true, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  const admin = client();
  const adminPassword = 'temporary-admin-password', userPassword = 'temporary-user-password', resetPassword = 'replacement-user-password';
  await admin.call('/setup', { name: 'Admin', email: 'admin@example.invalid', password: adminPassword, token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await admin.call('/workspaces', { name: 'Actions', slug: 'actions' })).id;
  const root = `/workspaces/${workspace}`;
  const me = await admin.call('/me');

  // resource -> [create body, clone's name when it is not "<name>（副本）", extra input before saving a clone]
  const model = { name: 'Model one', kind: 'cli', runtime: 'claude', state: 'enabled', models: [], default_model: '' };
  const seeds = [
    ['variables', { name: 'PLAIN', scope: 'global', kind: 'plain', value: 'one' }, 'PLAIN_COPY'],
    ['credentials', { name: 'Token one', kind: 'token', username: 'u', secret: 'credential-secret-value', description: '' }],
    ['roles', { name: 'Role one', permissions: ['hosts.read', 'pipelines.read'] }],
    ['health-checks', { name: 'Check one', description: '', kind: 'http', role: 'entry', address: 'http://127.0.0.1:9/', enabled: false }],
    ['dictionaries', { key: 'one', name: 'Dictionary one', description: '', category: 'general', items: JSON.stringify([{ value: 'a', label: 'A' }]) }],
    ['workflows', { name: 'Workflow one', definition: JSON.stringify({ engine: 'ferry-graph', schema: 1, nodes: [], connections: [] }) }],
    ['ai-models', model],
  ];
  const ids = {};
  for (const [resource, body] of seeds) await step(`create ${resource}`, async () => { ids[resource] = (await admin.call(`${root}/${resource}`, body)).id; });
  await step('create ai-agents', async () => {
    const role = (await admin.call(`${root}/roles?page_size=1`)).items[0].id;
    const owner = me.user.id;
    ids['ai-agents'] = (await admin.call(`${root}/ai-agents`, { name: 'Agent one', model_profile_id: ids['ai-models'], model: '', platform_role_id: role, owner_id: owner, visibility: 'workspace', state: 'enabled', system_prompt: 'Be brief' })).id;
    seeds.push(['ai-agents', { name: 'Agent one' }]);
  });
  await step('create collaboration records', async () => {
    await admin.call(`${root}/work-items`, { kind: 'requirement', title: 'Item one' });
    await admin.call(`${root}/iterations`, { name: 'Iteration one', start_date: '2026-12-01', due_date: '2026-12-31' });
  });

  browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
  const context = await browser.newContext({ locale: 'zh-CN', extraHTTPHeaders: { 'Accept-Language': 'zh-CN' }, viewport: { width: 1440, height: 900 } });
  await context.addCookies(admin.cookies());
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const at = path => page.goto(`${origin}/zh-CN${path}`);
  const shot = async name => { if (shots) await page.screenshot({ path: join(shots, `${name}.png`) }); };
  globalThis.failureShot = name => shot(`failed-${name}`);
  const named = (scope, name) => scope.locator('a,button').filter({ visible: true }).and(scope.getByRole('link', { name, exact: true }).or(scope.getByRole('button', { name, exact: true })));
  const fits = async label => { const [width, view] = await page.evaluate(() => [document.documentElement.scrollWidth, innerWidth]); assert(width <= view + 1, `${label} scrolls sideways (${width} > ${view})`); };

  for (const [resource, body, copyName = `${body.name}（副本）`] of seeds) await step(`${resource}: list, detail, edit and clone`, async () => {
    const list = `${root}/${resource}${resource === 'variables' ? '?scope=global' : ''}`;
    await at(list);
    const row = page.getByRole('row').filter({ hasText: body.name }).first();
    await row.waitFor();
    const labels = await row.locator('a,button').evaluateAll(nodes => nodes.map(node => (node.getAttribute('aria-label') || node.textContent).trim()));
    // A workflow is archived first and deleted from the archive.
    const order = ['查看', '编辑', '克隆', ...(resource === 'workflows' ? [] : ['删除'])].map(label => labels.lastIndexOf(label));
    assert(order.every((n, i) => n >= 0 && (i === 0 || n > order[i - 1])), `actions are ${labels.join(', ')}`);
    await shot(`list-${resource}`);
    await named(row, '查看').last().click();
    await page.waitForURL(url => url.pathname.endsWith(`/${ids[resource]}`));
    await named(page, '克隆').first().waitFor();
    await named(page, '编辑').first().waitFor();
    await shot(`detail-${resource}`);
    await named(page, '编辑').first().click();
    await named(page, resource === 'workflows' ? '返回' : '取消').first().waitFor().catch(error => { if (resource !== 'workflows') throw error; });
    if (resource !== 'workflows') await named(page, '保存').first().waitFor();
    await shot(`edit-${resource}`);
    await at(list);
    await named(page.getByRole('row').filter({ hasText: body.name }).first(), '克隆').click();
    await page.waitForURL(url => url.pathname.endsWith('/new') && url.searchParams.get('copy') === ids[resource]);
    await page.waitForFunction(value => [...document.querySelectorAll('input')].some(input => input.value === value), copyName);
    await shot(`clone-${resource}`);
    if (resource === 'credentials') {
      assert(!(await page.content()).includes('credential-secret-value'));
      await page.locator('input[type="password"],textarea').first().fill('another-secret');
    }
    await named(page, resource === 'workflows' ? '保存' : '创建').last().click();
    await page.waitForURL(url => !url.pathname.endsWith('/new'));
    const { items } = await admin.call(`${root}/${resource}?page_size=100`);
    assert(items.some(item => item.name === copyName), `no ${copyName} in ${items.map(item => item.name)}`);
    assert(items.some(item => item.id === ids[resource] && item.name === body.name), 'the source is unchanged');
  });

  await step('a used model is not deleted, an unused clone is', async () => {
    await at(`${root}/ai-models`);
    const remove = async name => {
      await named(page.getByRole('row').filter({ hasText: name }).first(), '删除').click();
      await page.getByRole('dialog').getByRole('button', { name: /^确认/ }).click();
    };
    await remove('Model one（副本）');
    await page.waitForFunction(() => !document.body.innerText.includes('Model one（副本）'));
    await remove('Model one');
    const inUse = JSON.parse(await readFile(new URL('../crates/server/src/i18n/models-zh-CN.json', import.meta.url), 'utf8'))['models.inUse'];
    await page.getByText(inUse).first().waitFor();
    await page.keyboard.press('Escape');
  });

  await step('work item and iteration lists offer the same actions', async () => {
    for (const [path, name] of [[`${root}/work-items?view=requirements`, 'Item one'], [`${root}/work-items?view=iterations`, 'Iteration one']]) {
      await at(path);
      await page.getByText(name).first().waitFor();
      for (const label of ['查看', '编辑', '克隆', '删除']) assert(await page.getByRole('link', { name: label, exact: true }).or(page.getByRole('button', { name: label, exact: true })).count(), `${path} has no ${label}`);
      await shot(`list-${path.split('=').pop()}`);
    }
  });

  let user;
  await step('an administrator sees and maintains a platform user', async () => {
    const other = client();
    await other.call('/users', { name: 'Ada', email: 'ada@example.invalid', password: userPassword });
    user = (await admin.call('/platform/users?q=ada')).items[0];
    await at('/platform/users');
    await named(page.getByRole('row').filter({ hasText: 'Ada' }), '查看').click();
    await page.getByText('ada@example.invalid').first().waitFor();
    await page.getByText('登录安全').first().waitFor();
    await shot('platform-user');
    await named(page, '编辑').first().click();
    await page.locator('input[name="name"]').fill('Ada Renamed');
    await page.locator('input[name="new_password"]').fill(resetPassword);
    await page.locator('input[name="admin_password"]').fill('wrong-admin-password');
    await shot('platform-user-edit');
    await named(page, '保存').first().click();
    await page.getByRole('alert').first().waitFor();
    assert.equal((await admin.call(`/platform/users/${user.id}`)).name, 'Ada', 'a wrong password saves nothing');
    await page.locator('input[name="admin_password"]').fill(adminPassword);
    const saved = page.waitForResponse(r => r.request().method() === 'PATCH' && r.url().endsWith(`/platform/users/${user.id}`));
    await named(page, '保存').first().click();
    assert.equal((await saved).status(), 200);
    assert.equal((await admin.call(`/platform/users/${user.id}`)).name, 'Ada Renamed');
    await other.call('/me', undefined, 'GET', 401);
    const signIn = password => client().call('/sessions', { email: 'ada@example.invalid', password }, 'POST');
    await assert.rejects(signIn(userPassword));
    await signIn(resetPassword);
  });

  await step('pages fit phones, pads and desktops', async () => {
    const pages = [`${root}/variables`, `${root}/variables/${ids.variables}`, `${root}/variables/new?copy=${ids.variables}`, `${root}/work-items?view=requirements`, `/platform/users`, `/platform/users/${user.id}`, `/platform/users/${user.id}/edit`];
    for (const [width, height] of [[320, 640], [390, 844], [768, 1024], [1200, 800]]) {
      await page.setViewportSize({ width, height });
      for (const path of pages) {
        await at(path);
        await page.waitForLoadState('networkidle').catch(() => {});
        await fits(`${width} ${path}`);
        if (width <= 768 && width !== 390) await shot(`${width}-${pages.indexOf(path)}`);
      }
    }
  });
  assert.deepEqual(errors, [], 'page errors');
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
  await log.close();
  if (!failures.length) await rm(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }).catch(() => {});
}
assert.deepEqual(failures, [], `${failures.length} failed`);
console.log('standard actions passed');
