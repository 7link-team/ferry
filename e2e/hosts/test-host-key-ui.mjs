// A changed SSH fingerprint is compared and accepted on the host page; the API is stubbed.
// The SSH side runs against a real server in crates/server/src/hosts/host_key.rs.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const out = await evidence('host-key');
const { origin, close } = await servePage(process.env.FERRY_E2E_ORIGIN);
const OLD = `SHA256:${'a'.repeat(43)}`, NEW = `SHA256:${'b'.repeat(43)}`;
const workspace = '109124796398174208';
let browser;
try {
  browser = await launchBrowser();
  for (const { name, width, height, locale, use, trust } of [
    { name: 'desktop', width: 1280, height: 800, locale: 'zh-CN', use: true, trust: '已核对，信任当前指纹' },
    { name: 'phone', width: 375, height: 760, locale: 'en-US', use: true, trust: 'I have compared them; trust the current fingerprint' },
    { name: 'reader', width: 1280, height: 800, locale: 'zh-CN', use: false, trust: '已核对，信任当前指纹' },
  ]) {
    const page = await browser.newPage({ locale, viewport: { width, height } });
    const errors = [], sent = [];
    let recorded = OLD;
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/**', async route => {
      const path = new URL(route.request().url()).pathname.replace(`/api/workspaces/${workspace}`, '');
      const json = (body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
      const permissions = ['hosts.read', 'host-groups.read', 'credentials.read', 'tags.read', ...(use ? ['hosts.update', 'credentials.use'] : [])];
      if (path === '/api/me') return json({ user: { id: 'u1', name: 'Tester', email: 'test@example.invalid', is_superadmin: false }, workspaces: [{ id: workspace, slug: 'ops', name: 'Ops', role_name: 'Owner', permissions }] });
      if (path === '/api/setup') return json({ required: false });
      if (path === '/preferences') return json({ default_page_size: 20, dictionaries: {} });
      if (path === '/nodes/7') return json({ id: '7', name: 'web-01', address: '192.0.2.10', port: 22, username: 'root', connection: 'ssh', state: 'offline', host_key: recorded, tags: [], tag_ids: [], group_id: '0', credential_id: '0', jump_host_id: '0', description: '', seen_at: 0, version: 1 });
      if (path === '/nodes/7/host-key-checks') return json({ recorded, presented: NEW, changed: recorded !== NEW });
      if (path === '/nodes/7/host-key') { sent.push([route.request().method(), route.request().postDataJSON()]); recorded = NEW; return json({ ok: true }); }
      if (path === '/nodes/7/connection-tests') return json({ ok: true, code: 0, stderr: '' });
      return json({ items: [], total: 0, page: 1, page_size: 200 });
    });
    await page.goto(`${origin}/${locale}/workspaces/${workspace}/nodes/7`);
    const panel = page.locator('section').filter({ hasText: OLD }).filter({ hasText: NEW }).last();
    await panel.waitFor();
    assert.deepEqual(sent, [], `${name}: a changed key is never accepted by itself`);
    const box = await panel.boundingBox();
    assert(box.x >= 0 && box.x + box.width <= width + 1, `${name}: the panel fits the screen`);
    assert(await panel.evaluate(node => [...node.querySelectorAll('dd,code,p,button')].every(item => item.scrollWidth <= item.clientWidth + 1)), `${name}: nothing is cut off`);
    await page.screenshot({ path: join(out, `${name}-changed.png`) });
    const button = page.getByRole('button', { name: trust });
    if (use) {
      await button.click();
      await page.getByRole('status').filter({ hasText: /连接正常|connection works/ }).waitFor();
      assert.deepEqual(sent, [['PUT', { recorded: OLD, fingerprint: NEW }]]);
      assert.equal(await page.getByText(OLD).count(), 0);
      await page.screenshot({ path: join(out, `${name}-trusted.png`) });
    } else assert.equal(await button.count(), 0);
    assert.deepEqual(errors, []);
    console.log('PASS', name);
    await page.close();
  }
  console.log('Screenshots:', out);
} finally {
  await browser?.close();
  await close();
}
