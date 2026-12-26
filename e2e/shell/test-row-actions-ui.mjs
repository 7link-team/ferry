// Every row of a list shows the same action places: at most four, greyed out with a reason where a
// row cannot do something, and the rest in one menu. The API is stubbed.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';
import { rowAction } from '../lib/row-actions.mjs';

const out = await evidence('row-actions');
const { origin, close } = await servePage(process.env.FERRY_E2E_ORIGIN);
const workspace = '109124796398174208';
const now = Date.now();
const resources = ['hosts', 'host-groups', 'workflows', 'workflow-groups', 'roles', 'members', 'notifications', 'holes', 'credentials', 'cron-jobs', 'marketplace-sources'];
const permissions = [...resources.flatMap(name => ['read', 'create', 'update', 'delete', 'run', 'send', 'sync'].map(verb => `${name}.${verb}`)), 'hosts.terminal', 'hosts.files', 'pipelines.run', 'collaboration.read', 'collaboration.create', 'collaboration.update', 'collaboration.delete'];
const hole = { id: '1', name: 'Manual preview', source_kind: 'manual', source_id: '0', source_ref: '', review_state: 'none', state: 'active', probe_state: 'reachable', host_id: '7', host_name: 'web-01', host_state: 'online', target_scheme: 'http', target_host: '127.0.0.1', target_port: 3000, url: '/p/a', ingress_available: true, created_at: now, expires_at: now + 1e7, version: 1 };
const data = {
  '/nodes': [{ id: '7', name: 'web-01', connection: 'ssh', address: '192.0.2.10' }, { id: '8', name: 'agent-02', connection: 'runner', address: '' }].map(row => ({ ...row, port: 22, username: 'root', state: 'online', tags: [], tag_ids: [], group_id: '0', seen_at: now, version: 1 })),
  '/workflows': [{ id: '1', name: 'Nightly report', lifecycle: 'active' }, { id: '2', name: 'Old import', lifecycle: 'archived' }].map(row => ({ ...row, group_name: '', description: '', updated_at: now, draft_revision_id: '1', published_revision_id: '1', version: 3 })),
  '/roles': [{ id: '1', name: 'Owner', builtin: true, permissions: [] }, { id: '2', name: 'Release', builtin: false, permissions: ['hosts.read'] }],
  '/members': [{ id: '1', user_id: '1', name: 'Ada', email: 'ada@example.invalid', owner: true, role_name: 'Owner', state: 'active' }, { id: '2', user_id: '2', name: 'Bo', email: 'bo@example.invalid', owner: false, role_name: 'Developer', state: 'active' }],
  '/notification-channels': [{ id: '1', name: 'Team chat', provider: 'WeCom', enabled: true }, { id: '2', name: 'Text message', provider: 'Aliyun SMS', enabled: true }, { id: '3', name: 'Muted', provider: 'WeCom', enabled: false }].map(row => ({ ...row, created_at: now, last_test: null })),
  '/holes': [hole, { ...hole, id: '2', name: 'Review me', source_kind: 'pipeline', source_id: '81', source_ref: 'build', review_state: 'waiting' }, { ...hole, id: '3', name: 'Gone', state: 'revoked' }],
  '/credentials': [{ id: '1', name: 'Deploy key', kind: 'token', module: 'hosts', scope: 'hosts', username: 'ci', created_at: now, updated_at: now }],
  '/nodes/7/files': [['logs', 'directory'], ['note.txt', 'file'], ['current', 'symlink']].map(([name, kind]) => ({ name, kind, size: 12, mode: 420, modified_at: now })),
};
/** page, places per row, inline names, menu names, [row, greyed names] */
const lists = [
  { name: 'hosts', path: '/nodes', rows: 2, icons: ['查看', '编辑', '克隆'], menu: ['打开终端', '打开文件', '测试连接', '删除'], grey: { 'agent-02': ['克隆'] } },
  { name: 'workflows', path: '/workflows', rows: 2, icons: ['查看', '编辑', '克隆'], menu: ['归档', '删除'], grey: { 'Nightly report': ['删除'], 'Old import': ['编辑', '归档'] } },
  { name: 'roles', path: '/roles', rows: 2, icons: ['查看', '编辑', '克隆', '删除'], menu: [], grey: { Owner: ['编辑', '删除'] } },
  { name: 'members', path: '/members', rows: 2, icons: ['查看', '调整角色', '移除'], menu: [], grey: { Ada: ['调整角色', '移除'] } },
  { name: 'channels', path: '/notification-channels', rows: 3, icons: ['查看', '编辑', '克隆'], menu: ['发送通知', '测试渠道', '删除'], grey: { 'Text message': ['测试渠道'], Muted: ['发送通知', '测试渠道'] } },
  { name: 'holes', path: '/holes', rows: 3, icons: ['查看', '编辑', '克隆'], menu: ['复制链接', '打开预览', '立即检测', '撤销', '通过', '驳回', '删除'], grey: { 'Manual preview': ['通过', '驳回'], 'Review me': ['编辑'], Gone: ['编辑', '立即检测', '撤销', '通过', '驳回'] } },
  { name: 'credentials', path: '/credentials', rows: 1, icons: ['查看', '编辑', '克隆', '删除'], menu: [], grey: {} },
  { name: 'host-files', path: '/nodes/7/workspace?tool=files', rows: 3, table: true, icons: ['预览和编辑', '在此目录打开终端'], grey: { logs: [], 'note.txt': [], current: [] } },
];
const places = row => row.locator('[data-row-action],[data-row-actions-more]').evaluateAll(nodes => nodes.map(node => {
  const box = node.getBoundingClientRect();
  return { key: node.getAttribute('data-row-action') ?? 'more', label: node.getAttribute('title').split('：')[0], reason: node.getAttribute('title').split('：')[1] ?? '', off: node.getAttribute('aria-disabled') === 'true', x: Math.round(box.x), left: box.left, right: box.right, width: box.width, height: box.height };
}));

let browser;
try {
  browser = await launchBrowser();
  for (const [width, height, touch] of [[1280, 800], [768, 1024, true], [375, 760, true], [320, 640, true]]) {
    const phone = width < 768;
    const context = await browser.newContext({ locale: 'zh-CN', viewport: { width, height }, hasTouch: !!touch, isMobile: !!touch });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    const errors = [], sent = [];
    page.on('pageerror', error => errors.push(error.message));
    await context.route('**/api/**', async route => {
      const request = route.request(), path = new URL(request.url()).pathname.replace(`/api/workspaces/${workspace}`, '');
      const json = (body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
      if (request.method() !== 'GET') { if (path !== '/api/monitor/pageview') sent.push(`${request.method()} ${path}`); return json({ id: '1', ok: true }); }
      if (path === '/api/me') return json({ user: { id: '1', name: 'Tester', email: 'test@example.invalid', is_superadmin: false }, workspaces: [{ id: workspace, slug: 'ops', name: 'Ops', role_name: 'Owner', permissions }] });
      if (path === '/api/setup') return json({ required: false });
      if (path === '/preferences') return json({ default_page_size: 20, dictionaries: {} });
      if (path === '/workflow-node-catalog') return json({ nodes: [] });
      if (path === '/nodes/7') return json(data['/nodes'][0]);
      if (path === '/nodes/7/file-systems') return json({ platform: 'unix', items: [{ path: '/', name: '/', total: 10, used: 1 }] });
      if (path === '/nodes/7/files') return json({ path: '/', items: data[path] });
      const items = data[path] ?? [];
      return json({ items, total: items.length, page: 1, page_size: 200 });
    });
    for (const list of lists) {
      const label = `${width} ${list.name}`;
      await page.goto(`${origin}/zh-CN/workspaces/${workspace}${list.path}`);
      const rows = phone && !list.table ? page.locator('[data-phone-row]') : page.locator('tbody tr').filter({ has: page.locator('[data-row-actions]') });
      await rows.nth(list.rows - 1).waitFor().catch(async error => { await page.screenshot({ path: join(out, `failed-${list.name}.png`) }); throw error; });
      assert.equal(await rows.count(), list.rows, label);
      await page.screenshot({ path: join(out, `${width}-${list.name}.png`) });
      const all = [];
      for (let i = 0; i < list.rows; i++) all.push(await places(rows.nth(i)));
      const shape = all.map(row => row.map(item => [item.key, item.x]));
      for (const row of shape) assert.deepEqual(row, shape[0], `${label}: the icons of all rows line up`);
      assert(all[0].length <= 4, `${label}: at most four places`);
      assert(all.flat().every(item => item.left >= 0 && item.right <= width), `${label}: inside the screen`);
      assert(all.flat().every(item => Math.min(item.width, item.height) >= (touch ? 44 : 32)), `${label}: large enough to hit`);
      assert(all.flat().every(item => item.off === !!item.reason), `${label}: greyed out exactly with a reason`);
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${label}: no sideways scrolling`);
      if (phone) assert.deepEqual(all[0].map(item => item.label), ['操作'], label);
      else assert.deepEqual(all[0].map(item => item.label).slice(0, list.icons.length), list.icons, label);
      if (list.menu) for (const [name, grey] of Object.entries({ ...list.grey, ...(Object.keys(list.grey).length ? {} : { '': [] }) })) {
        const row = rows.filter({ hasText: name }).first(), inline = (await places(row)).filter(item => item.off).map(item => item.label);
        let found = inline;
        if (phone || list.menu.length) {
          await row.locator('[data-row-actions-more]').click();
          const menu = page.getByRole('menu');
          await menu.waitFor();
          const items = await menu.getByRole('menuitem').evaluateAll(nodes => nodes.map(node => {
            const text = node.querySelector('span'), box = node.getBoundingClientRect();
            return { label: text.firstChild.textContent, reason: text.querySelector('span')?.textContent ?? '', off: node.getAttribute('aria-disabled') === 'true', icon: !!node.querySelector('svg'), height: box.height, fits: box.left >= 0 && box.right <= innerWidth };
          }));
          assert.deepEqual(items.map(item => item.label), phone ? [...list.icons, ...list.menu] : list.menu, `${label}: menu of ${name}`);
          assert(items.every(item => item.icon && item.fits && item.off === !!item.reason && item.height >= (touch ? 44 : 32)), `${label}: menu items ${JSON.stringify(items)}`);
          if (['workflows', 'holes'].includes(list.name)) await page.screenshot({ path: join(out, `${width}-${list.name}-menu-${name.replace(/\W/g, '')}.png`) });
          found = [...inline, ...items.filter(item => item.off).map(item => item.label)];
          await page.keyboard.press('Escape');
          await menu.waitFor({ state: 'detached' });
        }
        assert.deepEqual(found, grey, `${label}: what ${name} cannot do`);
      }
      console.log('PASS', label);
    }

    // From the menu: a link opens its own tab, a greyed item does nothing, a delete is confirmed first.
    await page.goto(`${origin}/zh-CN/workspaces/${workspace}/nodes`);
    const row = (phone ? page.locator('[data-phone-row]') : page.locator('tbody tr')).filter({ hasText: 'web-01' });
    await row.waitFor();
    sent.length = 0; // opening a host's files page tests its connection
    const popup = context.waitForEvent('page');
    await (await rowAction(row, '打开文件')).click();
    const tab = await popup;
    await tab.waitForURL(/\/nodes\/7\/workspace\?tool=files/);
    await tab.close();
    sent.length = 0;
    await (await rowAction(row, '删除')).click();
    assert.deepEqual(sent, [], 'nothing happens before the confirmation');
    await page.getByRole('dialog').getByRole('button', { name: '确认删除', exact: true }).click();
    await page.getByRole('dialog').waitFor({ state: 'detached' });
    assert.deepEqual(sent, ['DELETE /nodes/7']);
    assert.notEqual(await page.evaluate(() => getComputedStyle(document.body).pointerEvents), 'none', 'the page reacts again after the dialog');
    // A dialog with parameters opens from the menu too.
    await page.goto(`${origin}/zh-CN/workspaces/${workspace}/notification-channels`);
    await (await rowAction((phone ? page.locator('[data-phone-row]') : page.locator('tbody tr')).filter({ hasText: 'Team chat' }), '发送通知')).click();
    await page.getByRole('dialog').getByRole('button', { name: '取消', exact: true }).click();
    await page.getByRole('dialog').waitFor({ state: 'detached' });
    if (!phone) {
      await page.goto(`${origin}/zh-CN/workspaces/${workspace}/workflows`);
      const active = page.locator('tbody tr').filter({ hasText: 'Nightly report' });
      // Keyboard: open the menu, reach the greyed item, and leave without running it.
      await active.locator('[data-row-actions-more]').focus();
      await page.keyboard.press('Enter');
      const focused = text => page.waitForFunction(start => document.activeElement?.getAttribute('role') === 'menuitem' && document.activeElement.textContent.startsWith(start), text);
      await focused('归档');
      await page.keyboard.press('End');
      await focused('删除');
      assert.match(await page.locator(':focus').textContent(), /^删除.*先归档/);
      await page.keyboard.press('Enter');
      assert.equal(await page.getByRole('dialog').count(), 0);
      await page.keyboard.press('Escape');
      await page.waitForFunction(() => document.activeElement?.hasAttribute('data-row-actions-more'));
      // A tap on a greyed icon says why.
      await page.locator('tbody tr').filter({ hasText: 'Old import' }).getByRole('button', { name: '编辑', exact: true }).click({ force: true });
      await page.locator('[data-sonner-toast]').filter({ hasText: '已归档' }).waitFor();
    }
    assert.deepEqual(errors, []);
    console.log('PASS', width, 'menu actions');
    await context.close();
  }
  console.log('Screenshots:', out);
} finally {
  await browser?.close();
  await close();
}
