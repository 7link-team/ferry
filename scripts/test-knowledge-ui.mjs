/**
 * The knowledge base and rich descriptions end to end: folders and documents,
 * formatting stored as Markdown, image and video uploads, document links from
 * a task back to the document, search, and quick create from the views.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, open, readFile } from 'node:fs/promises';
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
const work = await mkdtemp(join(tmpdir(), 'knowledge-'));
const port = await freePort();
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
try {
  for (let i = 0; ; i++) {
    assert.equal(server.exitCode, null, 'server exited');
    try { if ((await fetch(`${backend}/api/status`)).ok) break; } catch {}
    assert(i < 300, 'server startup timed out');
    await new Promise(r => setTimeout(r, 100));
  }
  vite = await preview({ preview: { host: '127.0.0.1', port: await freePort(), strictPort: true, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
  const context = await browser.newContext({ locale: 'zh-CN', extraHTTPHeaders: { 'Accept-Language': 'zh-CN' }, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  let cookie = '';
  async function post(path, data) {
    const response = await fetch(`${backend}/api${path}`, { method: 'POST', headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN', 'Content-Type': 'application/json', Cookie: cookie }, body: JSON.stringify(data), signal: AbortSignal.timeout(30000) });
    const cookies = response.headers.getSetCookie();
    if (cookies.length) {
      cookie = cookies.map(c => c.split(';')[0]).join('; ');
      await context.addCookies(cookies.map(c => {
        const value = c.split(';')[0], at = value.indexOf('=');
        return { name: value.slice(0, at), value: value.slice(at + 1), url: backend };
      }));
    }
    assert(response.ok, `${path}: ${!response.ok ? await response.text() : response.status}`);
    return response.json();
  }
  await post('/setup', { name: 'KB Admin', email: 'kb@example.invalid', password: 'temporary-kb-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await post('/workspaces', { name: 'KB', slug: 'kb' })).id;


  const shots = process.env.KNOWLEDGE_SHOTS;
  const shot = async name => { if (shots) await page.screenshot({ path: join(shots, `${name}.png`), fullPage: false }); };
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');
  const base = `/zh-CN/workspaces/${workspace}/work-items`;

  // Knowledge base, browsed like the file library: a folder as a space, a document with formatting and an image.
  const items = page.locator('[data-file-id]');
  const docDialog = page.locator('[data-doc-dialog]');
  const nameField = page.locator('#file-editor-name');
  await page.goto(`${origin}${base}?view=knowledge`);
  await page.getByText('还没有文档').first().waitFor();
  await page.getByRole('button', { name: '新建文件夹', exact: true }).click();
  await nameField.fill('测试空间');
  await nameField.press('Enter');
  const spaceRow = items.filter({ hasText: '测试空间' });
  await spaceRow.waitFor();
  await spaceRow.locator('button[title="测试空间"]').last().dblclick();
  await page.getByRole('navigation', { name: '当前位置' }).getByText('测试空间').waitFor();
  await page.getByRole('button', { name: '新建文档', exact: true }).click();
  await nameField.fill('验收指南');
  await nameField.press('Enter');
  const editor = page.locator('[data-rich-editor] .tiptap');
  await editor.waitFor();
  await editor.click();
  await page.keyboard.type('运行 ');
  await page.getByRole('button', { name: '加粗' }).click();
  await page.keyboard.type('冒烟');
  await page.getByRole('button', { name: '加粗' }).click();
  await page.keyboard.type(' 用例，然后签字。');
  await page.locator('[data-rich-editor] input[type="file"]').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: png });
  await editor.locator('img').waitFor();
  await page.getByRole('tab', { name: 'Markdown' }).click();
  const source = await page.locator('[data-rich-editor] textarea').inputValue();
  assert.match(source, /运行 \*\*冒烟\*\* 用例/);
  assert.match(source, /!\[shot\.png\]\(\/api\/workspaces\/\d+\/collaboration-files\/\d+\)/);
  await page.getByRole('tab', { name: '富文本' }).click();
  await shot('knowledge-edit');
  await docDialog.getByRole('button', { name: '保存' }).click();
  await docDialog.locator('article strong', { hasText: '冒烟' }).waitFor();
  const image = docDialog.locator('article img');
  await image.waitFor();
  assert(await image.evaluate(img => img.complete && img.naturalWidth > 0), 'uploaded image loads');
  const docUrl = new URL(page.url());
  const docId = docUrl.searchParams.get('doc');
  assert(docId, 'document id in the URL');
  await shot('knowledge-view');

  // Search by body text; a hit opens the document again.
  await docDialog.getByRole('button', { name: '关闭' }).click();
  await docDialog.waitFor({ state: 'detached' });
  await items.filter({ hasText: '验收指南' }).waitFor();
  await page.getByLabel('搜索文档和文件').fill('冒烟');
  await page.locator('[data-search-mode="keyword"]', { hasText: '按关键词匹配（未开启语义检索）' }).waitFor();
  await items.filter({ hasText: '验收指南' }).locator('button[title="验收指南"]').last().click();
  await docDialog.locator('article strong', { hasText: '冒烟' }).waitFor();

  // The board's New menu opens a task; its description links the document and attaches a video.
  await page.goto(`${origin}${base}?view=board`);
  await page.getByRole('button', { name: '新建' }).click();
  await page.getByRole('menuitem', { name: '新建任务' }).click();
  const drawer = page.locator('[data-work-item-drawer]');
  await drawer.getByLabel('标题').fill('上线检查');
  await drawer.locator('[data-rich-editor] .tiptap').click();
  await page.keyboard.type('按指南验收：');
  await drawer.getByRole('button', { name: '引用文档' }).click();
  await page.getByRole('button', { name: /验收指南/ }).click();
  await drawer.locator('[data-rich-editor] input[type="file"]').setInputFiles({ name: 'demo.mp4', mimeType: 'video/mp4', buffer: Buffer.from('not really a video') });
  await drawer.locator('[data-rich-editor] .tiptap a', { hasText: 'demo.mp4' }).waitFor();
  await shot('task-editor');
  await drawer.getByRole('button', { name: '保存' }).click();
  await drawer.waitFor({ state: 'detached' });

  // The document lists the task that links it.
  await page.goto(`${origin}${base}?view=knowledge&doc=${docId}`);
  await page.getByText('引用此文档的工作项').waitFor();
  await page.getByRole('link', { name: /#1 上线检查/ }).waitFor();

  // The task shows the link and the video read-only to a reader; the API keeps Markdown.
  const tasks = await (await fetch(`${backend}/api/workspaces/${workspace}/work-items?kind=task`, { headers: { Cookie: cookie } })).json();
  assert.match(tasks.items[0].description, new RegExp(`\\[验收指南\\]\\(doc:${docId}\\)`));
  assert.match(tasks.items[0].description, /\[demo\.mp4\]\(\/api\/workspaces\/\d+\/collaboration-files\/\d+\)/);

  // The calendar offers to add on a day.
  await page.goto(`${origin}${base}?view=calendar`);
  await page.locator('[data-day] button[aria-label^="新建截止于"]').first().waitFor({ state: 'attached' });
  const day = await page.locator('[data-day]').nth(10).getAttribute('data-day');
  await page.locator(`[data-day="${day}"]`).hover();
  await page.locator(`[data-day="${day}"] button[aria-label^="新建截止于"]`).click();
  assert.equal(await page.locator('[data-work-item-drawer] #wi-due').inputValue(), day);
  await shot('calendar-add');
  await page.keyboard.press('Escape');

  // History: an edit keeps the previous text, which can be viewed and restored.
  await page.goto(`${origin}${base}?view=knowledge&doc=${docId}`);
  await docDialog.getByRole('button', { name: '编辑' }).click();
  const body = docDialog.locator('[data-rich-editor] .tiptap');
  await body.click();
  await page.keyboard.press('Control+A');
  await page.keyboard.type('新版内容');
  await docDialog.getByRole('button', { name: '保存' }).click();
  await page.locator('article', { hasText: '新版内容' }).waitFor();
  await page.getByRole('button', { name: '历史版本' }).click();
  // The current text heads the list; the blank start is no version.
  const versions = page.locator('[data-history] li button');
  await versions.first().waitFor();
  assert.equal(await versions.first().getAttribute('data-version-current'), 'true');
  assert.equal(await versions.count(), 2);
  await versions.nth(1).click();
  await page.getByText(/正在查看 .* 的版本/).waitFor();
  await page.locator('article strong', { hasText: '冒烟' }).waitFor();
  await shot('knowledge-history');
  await page.getByRole('button', { name: '恢复此版本' }).click();
  await page.getByText(/正在查看/).waitFor({ state: 'detached' });
  await page.locator('article strong', { hasText: '冒烟' }).waitFor();
  assert.equal(await page.locator('article', { hasText: '新版内容' }).count(), 0);

  // Restricting a folder: the creator picks who reads it from the folder's settings.
  const tree = await (await fetch(`${backend}/api/workspaces/${workspace}/knowledge-docs`, { headers: { Cookie: cookie } })).json();
  const space = tree.items.find(d => d.title === '测试空间');
  await page.goto(`${origin}${base}?view=knowledge`);
  await spaceRow.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '文件夹设置' }).click();
  await page.locator('[data-access]').getByLabel('仅指定成员').check();
  await page.locator('[data-access]').getByLabel('KB Admin').check();
  await docDialog.getByRole('button', { name: '保存' }).click();
  await docDialog.waitFor({ state: 'detached' });
  await spaceRow.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '文件夹设置' }).click();
  await docDialog.locator('[data-restricted]').waitFor();
  await shot('restricted-folder');
  await docDialog.getByRole('button', { name: '关闭' }).click();
  const saved = await (await fetch(`${backend}/api/workspaces/${workspace}/knowledge-docs/${space.id}`, { headers: { Cookie: cookie } })).json();
  assert.equal(saved.access, 'members');
  assert.equal(saved.members.length, 1);

  // Search settings: without a model connection search stays on words.
  await page.goto(`${origin}${base}?view=knowledge`);
  await page.locator('[data-settings-toggle]').click();
  await page.locator('[data-search-enabled="false"]').waitFor();
  await page.getByText('请先添加一个兼容 OpenAI 协议的模型连接。').waitFor();
  assert(await page.locator('[data-search-settings] button', { hasText: '保存' }).isDisabled(), 'save needs a connection and a model');
  await shot('knowledge-settings');
  await page.getByRole('dialog').getByRole('button', { name: '关闭' }).click();
  await page.locator('[data-root-id="drafts"]').click();
  await page.getByText('没有待确认的文档。').waitFor();

  // The file library: a folder tree for uploads, with attachments from documents and tasks alongside.
  await page.goto(`${origin}${base}?view=files`);
  const rows = page.locator('[data-file-id]');
  const roots = page.getByRole('navigation', { name: '文件根目录' });
  await page.locator('input[type=file][aria-label="上传文件"]').setInputFiles({ name: '部署手册.md', mimeType: 'text/markdown', buffer: Buffer.from('# 部署 先备份数据库，再升级。') });
  const manual = rows.filter({ hasText: '部署手册.md' });
  await manual.waitFor();
  await page.getByLabel('搜索当前页').fill('部署');
  await manual.waitFor();
  await page.getByLabel('搜索当前页').fill('');
  await shot('library');
  // Files a document uses sit under the knowledge root, in the document's folder.
  await roots.getByRole('button', { name: /知识库文件/ }).click();
  await rows.filter({ hasText: '测试空间' }).locator('button[title="测试空间"]').last().dblclick();
  await rows.filter({ hasText: 'shot.png' }).waitFor();
  // A document lists there as Markdown, with its history to look at.
  const guide = rows.filter({ hasText: '验收指南.md' });
  await guide.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '历史版本' }).click();
  const history = page.locator('[data-file-versions]');
  await history.locator('[data-version-current="true"]').waitFor();
  assert((await history.locator('[data-version]').count()) >= 2, 'the document history shows');
  await history.getByText('知识库文档请到知识库中恢复', { exact: false }).waitFor();
  assert.equal(await history.getByRole('button', { name: '恢复为当前版本' }).count(), 0);
  await history.locator('[data-version]').nth(1).getByRole('button', { name: '打开' }).click();
  // History: restored text now, the edit before it, then the first text.
  await page.getByText('新版内容', { exact: false }).last().waitFor();
  await shot('library-versions');
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  // Attachments are read-only: they open and copy, but never move to the trash from here.
  await roots.getByRole('button', { name: /附件/ }).click();
  const used = rows.filter({ hasText: 'demo.mp4' });
  await used.waitFor();
  await used.click({ button: 'right' });
  assert(await page.getByRole('menuitem', { name: '移入回收站' }).isDisabled(), 'attachments stay put');
  await page.keyboard.press('Escape');
  await roots.getByRole('button', { name: /工作区/ }).click();
  await manual.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '移入回收站' }).click();
  await page.getByRole('dialog').getByRole('button', { name: '移入回收站' }).click();
  await manual.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: '回收站' }).click();
  await rows.filter({ hasText: '部署手册.md' }).waitFor();

  // My work on the overview: an overdue item assigned to me stands out.
  const meId = (await (await fetch(`${backend}/api/me`, { headers: { Cookie: cookie } })).json()).user.id;
  await post(`/workspaces/${workspace}/work-items`, { kind: 'task', title: '我的检查', assignee_kind: 'user', assignee_id: meId, due_date: '2020-01-02' });
  await page.goto(`${origin}${base}?view=overview`);
  const mine = page.locator('[data-my-work]');
  await mine.getByText('我的检查').waitFor();
  assert.match(await mine.textContent(), /逾期 \d+ 天/);
  assert.match(await mine.textContent(), /1 项临期或逾期/);
  await shot('overview-mine');

  // Phone width: the knowledge page and the editor fit without sideways scrolling.
  const phone = await browser.newContext({ locale: 'zh-CN', viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  await phone.addCookies(await context.cookies());
  const small = await phone.newPage();
  await small.goto(`${origin}${base}?view=knowledge&doc=${docId}`);
  await small.locator('[data-doc-dialog] article strong', { hasText: '冒烟' }).waitFor();
  const fits = () => small.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  assert(await fits(), 'knowledge page fits a phone');
  if (shots) await small.screenshot({ path: join(shots, 'phone-knowledge.png') });
  await small.locator('[data-doc-dialog]').getByRole('button', { name: '编辑' }).click();
  await small.locator('[data-rich-editor] .tiptap').waitFor();
  assert(await fits(), 'editor fits a phone');
  if (shots) await small.screenshot({ path: join(shots, 'phone-editor.png') });
  await small.goto(`${origin}${base}?view=files`);
  await small.locator('input[type=file][aria-label="上传文件"]').waitFor({ state: 'attached' });
  await small.getByText('可见 0 项', { exact: false }).waitFor();
  assert(await fits(), 'file library fits a phone');
  if (shots) await small.screenshot({ path: join(shots, 'phone-library.png') });
  await phone.close();
  console.log('knowledge base, editor uploads, document links and quick create, history, restricted folders, search settings, the file library, my work and phone layout verified');
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
}
