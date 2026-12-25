/** Real Chromium check of pipeline import and export. API answers are stubbed. */
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'vite';
import { chromium } from 'playwright';
const vite = await createServer({ server: { port: 0, host: '127.0.0.1' }, logLevel: 'error' });
await vite.listen();
const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
const browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
const jenkinsfile = (await readFile(new URL('../src/features/pipelines/convert/fixtures/declarative.jenkinsfile', import.meta.url), 'utf8'))
  .replace(/^( *)archiveArtifacts/m, "$1sshPublisher 'web'\n$1archiveArtifacts");
const shots = process.env.SCREENSHOT_DIR;
async function check(width, height) {
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width, height }, acceptDownloads: true, hasTouch: width < 1024 });
  await context.route(url => url.pathname.startsWith('/api/'), route => {
    const path = new URL(route.request().url()).pathname;
    const body = path === '/api/setup' ? { required: false, has_users: true }
      : path === '/api/me' ? { user: { id: '1', name: 'Admin', email: 'a@example.invalid', is_superadmin: true }, workspaces: [{ id: '2', name: 'Space', slug: 's', role_name: 'Owner', permissions: ['pipelines.read', 'pipelines.create', 'pipelines.update', 'hosts.read'] }] }
      : path.endsWith('/preferences') ? { default_page_size: 20, dictionaries: {} }
      : { items: [], total: 0, page: 1, page_size: 20 };
    return route.fulfill({ json: body });
  });
  const page = await context.newPage(), errors = [];
  page.setDefaultTimeout(60_000);
  page.on('pageerror', error => errors.push(error.message));
  const fits = async (dialog, name) => {
    const box = await dialog.boundingBox();
    assert(box.x >= 0 && box.y >= 0 && box.x + box.width <= width + 1 && box.y + box.height <= height + 1, `${name} leaves the ${width}px screen: ${JSON.stringify(box)}`);
    const wide = await dialog.evaluate(node => [node, ...node.querySelectorAll('.dialog-body')].filter(item => item.scrollWidth > item.clientWidth + 1).length);
    assert.equal(wide, 0, `${name} scrolls sideways at ${width}px`);
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `page scrolls sideways at ${width}px`);
    for (const button of await dialog.locator('.dialog-footer button').all()) assert((await button.boundingBox()).height >= 44, `${name}: small button`);
    if (shots) await page.screenshot({ path: `${shots}/${name}-${width}.png` });
  };
  await page.goto(`${origin}/zh-CN/workspaces/2/pipelines/new`);
  await page.getByRole('button', { name: '从其他平台导入' }).click();
  const dialog = page.getByRole('dialog', { name: '从其他平台导入' });
  await dialog.getByLabel('源文件内容').fill(jenkinsfile);
  await dialog.getByText('已识别：Jenkins 流水线（Jenkinsfile）').waitFor();
  await dialog.locator('.monaco-editor .view-line').first().waitFor();
  assert(!(await dialog.innerText()).includes('hunter2'), 'a password default is shown in the result');
  await dialog.locator('li').getByText('ADMIN_PASSWORD', { exact: true }).scrollIntoViewIfNeeded();
  await fits(dialog, 'import');
  const open = dialog.locator('[data-note-choice=open]');
  await dialog.getByRole('button', { name: /^确认其余 \d+ 个提示项$/ }).click();
  await dialog.getByRole('button', { name: '下一个待处理项' }).click();
  assert(await open.first().evaluate(node => node === document.activeElement), 'the next open item is focused');
  await open.filter({ has: page.locator('option[value=script]') }).first().selectOption('script');
  assert.match(await dialog.getByRole('region', { name: /^转换说明/ }).locator('textarea').first().inputValue(), /scp -r/, 'a known step comes with a suggestion');
  await dialog.getByRole('region', { name: /^转换说明/ }).locator('textarea').first().fill('echo handled-by-guide');
  await dialog.getByText(/^已处理 \d+ \/ \d+$/).waitFor();
  await fits(dialog, 'guide');
  for (const control of await dialog.locator('[data-note-choice]').all()) assert((await control.boundingBox()).height >= 44, 'small choice');
  await dialog.getByRole('button', { name: '替换流水线内容' }).click();
  const confirm = page.getByRole('dialog').last();
  await confirm.getByText('当前流水线', { exact: true }).waitFor();
  await confirm.getByRole('button').last().click();
  await dialog.waitFor({ state: 'detached' });
  await page.getByText('Checks / Lint').first().waitFor();

  await page.getByRole('button', { name: '导出到其他平台' }).click();
  const target = page.getByRole('dialog', { name: '导出到其他平台' });
  for (const [value, name, needle] of [['jenkinsfile', 'Jenkinsfile', "junit 'reports/**/*.xml'"], ['gitlab', /gitlab-ci\.yml$/, 'stages:'], ['yunxiao', 'flow.yml', 'step: Command']]) {
    await target.getByLabel('目标平台').selectOption(value);
    const [download] = await Promise.all([page.waitForEvent('download'), target.getByRole('button', { name: '下载' }).click()]);
    assert.match(download.suggestedFilename(), name instanceof RegExp ? name : new RegExp(`^${name}$`));
    assert((await readFile(await download.path(), 'utf8')).includes(needle), `${value} download`);
    await fits(target, `export-${value}`);
  }
  await target.getByRole('button', { name: '关闭' }).last().click();
  await target.waitFor({ state: 'detached' });
  assert.deepEqual(errors, []);
  await context.close();
}
try {
  await check(1440, 900);
  await Promise.all([check(820, 1180), check(360, 740)]);
  console.log('PASS: pipeline import and export work at desktop, tablet and phone widths');
} finally { await browser.close(); await vite.close(); }
