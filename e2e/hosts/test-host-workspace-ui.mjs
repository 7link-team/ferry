import { launchBrowser } from '../lib/env.mjs';
import { rowAction } from '../lib/row-actions.mjs';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { preview } from 'vite';

const server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
let browser;
try {
  browser = await launchBrowser();
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1280, height: 800 } });
  const errors = [];
  let saved = '';
  let createdEntry;
  let deletedPath;
  let windowsFiles = false;
  const longName = 'deployment-artifact-with-a-very-long-filename-that-must-remain-left-aligned-and-truncated-in-the-file-list.log';
  let groups = [
    { id: 'g1', name: 'Alpha', description: '', parent_id: '0', position: 0, version: 1 },
    { id: 'g2', name: 'Beta', description: '', parent_id: '0', position: 1, version: 1 },
  ];
  let reordered = false;
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/api/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    if (path === '/api/me') return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ user: { id: 'u1', name: 'Tester', email: 'test@example.invalid', is_superadmin: false }, workspaces: [{ id: '109124796398174208', slug: 'ops', name: 'Ops', role_name: 'Owner', permissions: ['hosts.read', 'hosts.update', 'hosts.delete', 'hosts.enroll', 'hosts.files', 'hosts.terminal', 'host-groups.read', 'host-groups.update', 'host-groups.delete'] }] }) });
    if (path === '/api/setup') return route.fulfill({ contentType: 'application/json', body: '{"required":false}' });
    if (path === '/api/workspaces/109124796398174208/preferences') return route.fulfill({ contentType: 'application/json', body: '{"default_page_size":20,"dictionaries":{}}' });
    if (path === '/api/workspaces/109124796398174208/tags') return route.fulfill({ contentType: 'application/json', body: '{"items":[],"total":0,"page":1,"page_size":200}' });
    if (path === '/api/workspaces/109124796398174208/node-groups/ordering' && request.method() === 'PATCH') {
      const body = request.postDataJSON();
      assert.deepEqual(body, { parent_id: '0', ids: ['g2', 'g1'] });
      groups = body.ids.map((id, position) => ({ ...groups.find(group => group.id === id), position, version: 2 }));
      reordered = true;
      return route.fulfill({ contentType: 'application/json', body: '{"ok":true}' });
    }
    if (path === '/api/workspaces/109124796398174208/node-groups') return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ items: groups, total: groups.length, page: 1, page_size: 200 }) });
    if (path === '/api/workspaces/109124796398174208/nodes') return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ items: [{ id: 'h1', name: 'build-01', address: '192.168.0.130', connection: 'runner', state: 'online', tags: [], tag_ids: [], group_id: 'g1', seen_at: Date.now(), version: 1 }], total: 1, page: 1, page_size: 20 }) });
    if (path === '/api/workspaces/109124796398174208/nodes/h1') return route.fulfill({ contentType: 'application/json', body: '{"id":"h1","name":"build-01","connection":"runner"}' });
    if (path === '/api/workspaces/109124796398174208/nodes/h1/files') {
      if (request.method() === 'POST') { createdEntry = request.postDataJSON(); return route.fulfill({ status: 201, body: '' }); }
      if (request.method() === 'DELETE') { deletedPath = url.searchParams.get('path'); return route.fulfill({ status: 204, body: '' }); }
      const hidden = url.searchParams.get('show_hidden') === 'true' ? [{ name: '.env', kind: 'file', size: 5, mode: 420, modified_at: 0 }, ...(windowsFiles ? [{ name: 'pagefile.sys', kind: 'file', size: 10, mode: 420, modified_at: 0 }] : [])] : [];
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ path: url.searchParams.get('path'), items: [{ name: 'logs', kind: 'directory', size: 0, mode: 493, modified_at: 0 }, { name: 'note.txt', kind: 'file', size: 12, mode: 420, modified_at: 0 }, { name: longName, kind: 'file', size: 12, mode: 420, modified_at: 0 }, ...hidden] }) });
    }
    if (path === '/api/workspaces/109124796398174208/nodes/h1/file-systems') return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ platform: windowsFiles ? 'windows' : 'unix', items: (windowsFiles ? ['C:/', 'D:/', 'E:/'] : ['/', '/mnt/data', '/media/archive']).map(path => ({ path, name: path, total: 1024, used: 128 })) }) });
    if (path === '/api/workspaces/109124796398174208/nodes/h1/files/content') {
      if (request.method() === 'PUT') { saved = request.postData() ?? ''; return route.fulfill({ status: 204, body: '' }); }
      return route.fulfill({ status: 200, contentType: 'application/octet-stream', body: url.searchParams.get('path') === '/new.txt' ? '' : 'hello world\n' });
    }
    return route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ error: `fixture missing ${path}` }) });
  });
  await page.goto(`${origin}/zh-CN/workspaces/109124796398174208/nodes/h1/workspace?tool=files`);
  await page.getByRole('heading', { name: 'build-01' }).waitFor();
  await page.setViewportSize({ width: 900, height: 800 });
  const longLabel = page.locator('table tbody span[title]').filter({ hasText: longName }).first();
  await longLabel.waitFor();
  assert.equal(await longLabel.getAttribute('title'), longName);
  assert.equal(await longLabel.evaluate(node => getComputedStyle(node).textOverflow), 'ellipsis');
  assert.equal(await longLabel.evaluate(node => node.scrollWidth > node.clientWidth), true, 'long file names truncate instead of wrapping');
  await page.setViewportSize({ width: 1280, height: 800 });
  assert.equal(await page.getByRole('navigation').count(), 0, 'workspace has no application navigation');
  await page.getByRole('button', { name: '预览 note.txt' }).click();
  const editor = page.getByRole('textbox', { name: '文件内容' });
  await editor.waitFor();
  await page.locator('.monaco-editor .view-lines').filter({hasText:'hello world'}).waitFor();
  // Monaco's native EditContext is an accessibility surface beneath the painted
  // text layer. Click the visible editor as a user does, then type normally.
  await page.locator('.monaco-editor .view-lines').click();
  await page.keyboard.press('ControlOrMeta+Home');
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.type('updated note');
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  assert.equal(saved, 'updated note\n');
  await page.getByRole('button', { name: '关闭预览' }).click();
  await page.getByRole('button', { name: '新建文件夹' }).click();
  await page.getByRole('dialog').getByRole('textbox', { name: '名称' }).fill('archive');
  await page.getByRole('dialog').getByRole('button', { name: '创建' }).click();
  assert.deepEqual(createdEntry, { path: '/archive', kind: 'directory' });
  await page.getByRole('tabpanel').getByRole('button', { name: '新建文件', exact: true }).click();
  await page.getByRole('dialog').getByRole('textbox', { name: '名称' }).fill('new.txt');
  await page.getByRole('dialog').getByRole('button', { name: '创建' }).click();
  assert.deepEqual(createdEntry, { path: '/new.txt', kind: 'file' });
  await page.getByRole('dialog').waitFor({ state: 'hidden' });
  assert.equal(await page.getByRole('textbox', { name: '文件内容' }).count(), 0, 'creation leaves preview closed');
  await (await rowAction(page.getByRole('row').filter({ hasText: 'note.txt' }), '删除')).click();
  await page.getByRole('dialog').getByText('确认删除“/note.txt”？').waitFor();
  assert.equal(deletedPath, undefined);
  await page.getByRole('dialog').getByRole('button', { name: '确认删除' }).click();
  assert.equal(deletedPath, '/note.txt');
  await page.getByRole('button', { name: '在 logs 打开终端' }).click();
  assert.equal(await page.getByRole('button', { name: '关闭分屏' }).count(), 2);
  await page.getByRole('button', { name: '上下分屏' }).first().click();
  assert.equal(await page.getByRole('button', { name: '关闭分屏' }).count(), 3);
  await page.getByRole('button', { name: '新建终端' }).click();
  assert.equal(await page.getByRole('tablist', { name: '主机工作标签' }).getByRole('tab').count(), 2);
  await page.getByRole('tab', { name: '文件 1' }).click();
  assert.equal(await page.getByRole('button', { name: '关闭分屏' }).count(), 3);
  if (process.env.FERRY_SCREENSHOT_DIR) await page.screenshot({ path: join(process.env.FERRY_SCREENSHOT_DIR, 'ferry-host-workspace-desktop.png'), fullPage: true });
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, 'workspace fits the mobile viewport');
  const mobilePanes = await page.locator('[role="tabpanel"]:visible section').evaluateAll(nodes => nodes.map(node => {
    const rect = node.getBoundingClientRect();
    return { top: rect.top, bottom: rect.bottom };
  }));
  assert.equal(mobilePanes.length, 3);
  for (let index = 1; index < mobilePanes.length; index++) assert(mobilePanes[index].top >= mobilePanes[index - 1].bottom - 1, 'mobile panes do not overlap');
  if (process.env.FERRY_SCREENSHOT_DIR) await page.screenshot({ path: join(process.env.FERRY_SCREENSHOT_DIR, 'ferry-host-workspace-mobile.png'), fullPage: true });
  // The host table and group sidebar are desktop/tablet layouts; phones get a list (checked below).
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${origin}/zh-CN/workspaces/109124796398174208/nodes`);
  await page.locator('tbody').getByText('主机代理', { exact: true }).waitFor();
  assert.equal(await page.getByText('代理（runner）', { exact: true }).count(), 0);
  assert.equal(await page.locator('thead th:first-child [role=checkbox]').count(), 1, 'selection header is the leftmost column');
  assert.equal(await page.locator('tbody tr:first-child td:first-child [role=checkbox]').count(), 1, 'row selection is the leftmost column');
  const dataViewport = page.locator('table').locator('..');
  assert(await dataViewport.evaluate(element => element.clientHeight >= element.querySelector('thead').getBoundingClientRect().height + element.querySelector('tbody tr').getBoundingClientRect().height), 'mobile group navigation leaves usable space for the table header and row actions');
  const actions = await page.locator('table tbody tr').first().locator('td').last().locator('a,button').evaluateAll(nodes => nodes.map(node => node.getAttribute('aria-label')));
  assert.deepEqual(actions, ['查看', '编辑', '打开终端', '更多操作']);
  await (await rowAction(page.locator('tbody tr').first(), '删除')).click();
  await page.getByRole('dialog').getByText('确认删除“build-01”？').waitFor();
  await page.getByRole('dialog').getByRole('button', { name: '取消' }).click();
  const terminalLink = await rowAction(page.locator('tbody tr').first(), '打开终端');
  assert.equal(await terminalLink.getAttribute('target'), '_blank');
  assert.equal(new URL(await terminalLink.getAttribute('href'), origin).pathname, '/zh-CN/workspaces/109124796398174208/nodes/h1/workspace');
  assert.equal(await page.getByRole('button', { name: '上移分组 Beta' }).count(), 0);
  await page.getByRole('button', { name: '操作 · Beta', exact: true }).click();
  await page.getByRole('menuitem', { name: '上移', exact: true }).click();
  assert.equal(reordered, true);
  await page.waitForFunction(() => {
    const labels = [...document.querySelectorAll('aside[aria-label="主机分组"] button')].map(button => button.textContent.trim());
    return labels.indexOf('Beta') < labels.indexOf('Alpha');
  });
  // Phones: tappable rows, with every row action in the row menu.
  await page.setViewportSize({ width: 390, height: 844 });
  const phoneRow = page.locator('[data-phone-row]').filter({ hasText: 'build-01' });
  await phoneRow.waitFor();
  assert.equal(await page.locator('table').count(), 0, 'phones show the host list instead of a table');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, 'host list fits the mobile viewport');
  await phoneRow.getByRole('button', { name: '操作', exact: true }).click();
  const menu = page.getByRole('menu');
  for (const label of ['打开终端', '打开文件', '测试连接', '查看', '编辑', '删除']) await menu.getByText(label, { exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await page.setViewportSize({ width: 1280, height: 800 });
  if (process.env.FERRY_SCREENSHOT_DIR) await page.screenshot({ path: join(process.env.FERRY_SCREENSHOT_DIR, 'ferry-host-groups.png'), fullPage: true });
  await page.setViewportSize({ width: 1920, height: 900 });
  // Hold one host's probe open while another row and navigation stay usable.
  let finishProbe;
  let secondProbe = false;
  await page.route('**/api/workspaces/109124796398174208/nodes**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/api/workspaces/109124796398174208/nodes') return route.fulfill({ contentType: 'application/json', body: JSON.stringify({
      items: ['h1', 'h2'].map((id, index) => ({ id, name: `build-0${index + 1}`, connection: 'runner', state: 'online', tags: [], tag_ids: [], group_id: 'g1', seen_at: Date.now(), version: 1 })), total: 2, page: 1, page_size: 20,
    }) });
    if (path.endsWith('/h1/connection-tests')) {
      await new Promise(done => { finishProbe = done; });
      return route.fulfill({ contentType: 'application/json', body: '{"ok":true}' });
    }
    if (path.endsWith('/h2/connection-tests')) { secondProbe = true; return route.fulfill({ contentType: 'application/json', body: '{"ok":true}' }); }
    return route.fallback();
  });
  await page.reload();
  const firstRow = page.getByRole('row').filter({ hasText: 'build-01' });
  const secondRow = page.getByRole('row').filter({ hasText: 'build-02' });
  await (await rowAction(firstRow, '测试连接')).click();
  await firstRow.locator('[data-row-actions-more][aria-busy="true"]').waitFor();
  assert.equal(await (await rowAction(firstRow, '测试连接')).isDisabled(), true);
  await page.keyboard.press('Escape');
  assert.equal(await firstRow.getByRole('link', { name: '查看', exact: true }).isEnabled(), true);
  const secondCompleted = page.waitForResponse(response => response.url().endsWith('/h2/connection-tests') && response.ok());
  await (await rowAction(secondRow, '测试连接')).click();
  await secondCompleted;
  await page.waitForFunction(() => document.querySelectorAll('[data-row-actions-more][aria-busy="true"]').length === 1);
  assert.equal(secondProbe, true);
  const completed = page.waitForResponse(response => response.url().endsWith('/h1/connection-tests'));
  finishProbe(); await completed;
  console.log('PASS pending node probe leaves other nodes and navigation interactive');
  await page.goto(`${origin}/zh-CN/workspaces/109124796398174208/nodes/h1/edit`);
  const form = page.locator('main form');
  await form.waitFor();
  const bounds = await form.boundingBox();
  assert(bounds.width >= 1000, 'host form uses the wide content area');
  assert(Math.abs(bounds.x - (1920 - bounds.x - bounds.width)) < 200, 'host form is centered on wide screens');
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, 'host form fits the mobile viewport');
  await page.goto(`${origin}/zh-CN/workspaces/109124796398174208/nodes/h1/workspace?tool=files`);
  await page.getByLabel('磁盘分区', { exact: true }).selectOption('/mnt/data');
  await page.waitForFunction(() => document.querySelector('input[aria-label="目录路径"]').value === '/mnt/data');
  await page.getByRole('button', { name: '显示隐藏文件', exact: true }).click();
  await page.getByRole('row').filter({ hasText: '.env' }).waitFor();
  await page.getByRole('button', { name: '显示隐藏文件', exact: true }).click();
  await page.getByRole('row').filter({ hasText: '.env' }).waitFor({ state: 'detached' });
  windowsFiles = true;
  await page.goto(`${origin}/zh-CN/workspaces/109124796398174208/nodes/h1/workspace?tool=files`);
  await page.getByText('当前位置： 此电脑', { exact: true }).waitFor();
  assert.equal(await page.locator('table tbody tr').count(), 3, 'all Windows drives appear');
  assert.equal(await page.getByRole('button', { name: '新建文件', exact: true }).isDisabled(), true, 'computer root is not a writable directory');
  const driveRow = page.getByRole('row').filter({ has: page.getByRole('button', { name: 'D:/', exact: true }) });
  await (await rowAction(driveRow, '在此盘符打开终端')).waitFor();
  assert.equal(await page.getByRole('menuitem').count(), 1, 'a drive can only be opened');
  await page.keyboard.press('Escape');
  await page.getByLabel('磁盘分区', { exact: true }).selectOption('D:/');
  await page.waitForFunction(() => document.querySelector('input[aria-label="目录路径"]').value === 'D:/');
  assert.equal(await page.getByRole('row').filter({ hasText: 'pagefile.sys' }).count(), 0);
  await page.getByRole('button', { name: '显示隐藏文件', exact: true }).click();
  await page.getByRole('row').filter({ hasText: 'pagefile.sys' }).waitFor();
  await page.getByRole('button', { name: '上级目录', exact: true }).click();
  await page.getByText('当前位置： 此电脑', { exact: true }).waitFor();
  await page.locator('table').getByRole('button', { name: 'E:/', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('input[aria-label="目录路径"]').value === 'E:/');
  await page.setViewportSize({ width: 390, height: 844 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  assert.deepEqual(errors, []);
  await page.getByRole('button', { name: '新建标签', exact: true }).click();
  await page.getByRole('menuitem', { name: '新建文件管理', exact: true }).click();
  assert.equal(await page.getByRole('tablist', { name: '主机工作标签' }).getByRole('tab').count(), 2);
  await page.getByText('当前位置： 此电脑', { exact: true }).waitFor();
  await page.getByRole('tab', { name: '文件 1', exact: true }).click();
  assert.equal(await page.getByRole('textbox', { name: '目录路径', exact: true }).inputValue(), 'E:/');
  console.log('PASS Unix partitions/hidden toggle and Windows computer root/all drives/cross-drive navigation/hidden system files');
  console.log('PASS host workspace, splits, file edit, list shortcuts and persisted group ordering');
} finally {
  await browser?.close();
  await new Promise((resolve, reject) => server.httpServer.close(error => error ? reject(error) : resolve()));
}
