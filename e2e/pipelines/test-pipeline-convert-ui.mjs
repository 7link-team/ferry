/** Real Chromium check of pipeline import and export. API answers are stubbed. */
import { launchBrowser } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer, preview } from 'vite';
import { resolve } from 'node:path';
if (!process.env.FERRY_PREVIEW_ORIGIN && process.env.FERRY_WEB_DIST) {
  await readFile(resolve(process.env.FERRY_WEB_DIST, 'index.html'));
}
const vite = process.env.FERRY_PREVIEW_ORIGIN ? null : process.env.FERRY_WEB_DIST
  ? await preview({ build: { outDir: resolve(process.env.FERRY_WEB_DIST) }, preview: { port: 0, host: '127.0.0.1' } })
  : await createServer({ server: { port: 0, host: '127.0.0.1' }, logLevel: 'error' });
if (vite?.listen) await vite.listen();
const origin = process.env.FERRY_PREVIEW_ORIGIN || `http://127.0.0.1:${vite.httpServer.address().port}`;
const browser = await launchBrowser();
const jenkinsfile = (await readFile(new URL('../../src/features/pipelines/convert/fixtures/declarative.jenkinsfile', import.meta.url), 'utf8'))
  .replace(/^( *)archiveArtifacts/m, "$1sshPublisher 'web'\n$1archiveArtifacts");
const shots = process.env.SCREENSHOT_DIR;
async function check(width, height, wizardOnly = false) {
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width, height }, acceptDownloads: true, hasTouch: width < 1024 });
  let savedDefinition;
  await context.route(url => url.pathname.startsWith('/api/'), route => {
    const path = new URL(route.request().url()).pathname;
    if (route.request().method() === 'POST' && path.endsWith('/pipelines')) {
      savedDefinition = route.request().postDataJSON().definition;
      return route.fulfill({ json: { id: '70' }, status: 201 });
    }
    const body = path.endsWith('/pipeline-templates/12') ? { id: '12', name: 'Linked template', version: 1, parameters: '[]' } : path.endsWith('/pipelines/70') ? { id: '70', name: 'Saved pipeline', definition: savedDefinition, executor_bindings: [], version: 1 } : path === '/api/setup' ? { required: false, has_users: true }
      : path === '/api/me' ? { user: { id: '1', name: 'Admin', email: 'a@example.invalid', is_superadmin: true }, workspaces: [{ id: '2', name: 'Space', slug: 's', role_name: 'Owner', permissions: ['pipelines.read', 'pipelines.create', 'pipelines.update', 'hosts.read', 'pipeline-templates.read', 'workflows.read', 'workflows.create'] }] }
      : path.endsWith('/workflow-node-catalog') ? { nodes: [], packages: [] }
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
  if (width === 1440) {
    await page.goto(`${origin}/zh-CN/workspaces/2/pipelines/new?template=12`);
    const linked = page.getByRole('dialog', { name: '创建 · 流水线' });
    await linked.getByRole('heading', { name: /Linked template/ }).waitFor({ timeout: 10000 });
    assert.equal(await page.locator('.react-flow').count(), 0);
    await linked.getByRole('button', { name: '上一步', exact: true }).click();
    await linked.locator('[data-workflow-source-step]').waitFor();
    await linked.getByRole('button', { name: '从模板导入', exact: true }).click();
    await linked.getByRole('button', { name: '下一步', exact: true }).click();
    await linked.getByRole('heading', { name: '从模板导入', exact: true }).waitFor();
    assert.equal(await linked.getByRole('heading', { name: /Linked template/ }).count(), 0);
    await linked.getByRole('button', { name: '上一步', exact: true }).click();
    await page.keyboard.press('Escape');
    await page.waitForURL(url => url.pathname.endsWith('/pipelines'));
    await page.goto(`${origin}/zh-CN/workspaces/2/pipelines/new`);
    const initialWizard = page.getByRole('dialog', { name: '创建 · 流水线' });
    await initialWizard.getByRole('button', { name: '编排类型', exact: true }).click();
    await initialWizard.getByRole('button', { name: '工作流', exact: true }).click();
    assert(await initialWizard.getByRole('button', { name: '选择创建方式', exact: true }).isDisabled());
    await initialWizard.getByRole('button', { name: '下一步', exact: true }).click();
    await page.waitForURL(url => url.pathname.endsWith('/workflows/new'));
    const workflowWizard = page.getByRole('dialog', { name: '创建 · 工作流' });
    await workflowWizard.locator('[data-workflow-source-step]').waitFor();
    assert.equal(await page.locator('.react-flow').count(), 0);
    await workflowWizard.getByRole('button', { name: '关闭', exact: true }).click();
    await page.waitForURL(url => url.pathname.endsWith('/workflows'));
  }
  await page.goto(`${origin}/zh-CN/workspaces/2/pipelines/new`);
  const wizard = page.getByRole('dialog', { name: '创建 · 流水线' });
  const source = wizard.locator('[data-workflow-source-step]');
  await source.waitFor();
  const anchor = await wizard.elementHandle();
  const initialBounds = await wizard.boundingBox();
  const footerBounds = await wizard.locator('footer').boundingBox();
  const stepNext = wizard.getByRole('button', { name: '下一步', exact: true });
  const stepBack = wizard.getByRole('button', { name: '上一步', exact: true });
  const importStep = wizard.getByRole('button', { name: '导入配置', exact: true });
  const sameShell = async () => {
    assert.equal(await page.locator('[role="dialog"]').count(), 1);
    assert(await wizard.evaluate((element, original) => element === original, anchor));
    assert(await wizard.getByRole('button', { name: '关闭', exact: true }).isVisible());
    assert(await wizard.getByRole('button', { name: '编排类型', exact: true }).isVisible());
    assert.deepEqual(await wizard.boundingBox(), initialBounds, 'wizard must not resize');
    assert.deepEqual(await wizard.locator('footer').boundingBox(), footerBounds, 'footer must stay in place');
  };
  assert.equal(await wizard.locator('[aria-current="step"]').getAttribute('aria-label'), '选择创建方式');
  assert.equal(await page.locator('.react-flow').count(), 0);
  await wizard.getByRole('button', { name: '编排类型', exact: true }).click();
  const kind = wizard.locator('[data-workflow-kind-step]');
  assert.equal(await kind.locator('[aria-pressed="true"]').count(), 1);
  await sameShell();
  await stepNext.click();
  await source.waitFor();
  await fits(wizard, 'creation-dialog');
  const importOptions = source.locator('[data-workflow-import-options]');
  const templateButton = importOptions.getByRole('button', { name: '从模板导入', exact: true });
  const platformButton = importOptions.getByRole('button', { name: '从其他平台导入', exact: true });
  const [templateBox, platformBox] = await Promise.all([templateButton.boundingBox(), platformButton.boundingBox()]);
  assert(templateBox && platformBox && Math.abs(templateBox.y - platformBox.y) < 2 && platformBox.x + platformBox.width <= width, 'both import actions must stay next to each other');
  await source.getByRole('button', { name: '从模板导入', exact: true }).click();
  await source.waitFor();
  assert.equal(await templateButton.getAttribute('aria-pressed'), 'true');
  await stepNext.click();
  const templates = wizard.locator('[data-template-import-panel]');
  await templates.getByRole('heading', { name: '从模板导入', exact: true }).waitFor();
  await sameShell();
  await fits(wizard, 'template-import');
  await stepBack.click();
  await source.waitFor();
  assert.equal(await page.locator('.react-flow').count(), 0);
  if (shots) await page.screenshot({ path: `${shots}/pipeline-source-${width}.png` });
  if (width === 1440 || wizardOnly) {
    await platformButton.click();
    await stepNext.click();
    const pendingImport = wizard.locator('[data-platform-import-panel]');
    await pendingImport.waitFor();
    await sameShell();
    await fits(wizard, 'platform-import');
    await stepBack.click();
    await pendingImport.waitFor({ state: 'hidden' });
    await source.waitFor();
    assert.equal(await page.locator('.react-flow').count(), 0);
  }
  if (wizardOnly) {
    await source.getByRole('button', { name: '空白创建', exact: true }).click();
    assert(await importStep.isDisabled());
    await stepNext.click();
    await sameShell();
    const enter = wizard.getByRole('button', { name: '进入画布' });
    assert(await enter.isDisabled());
    await stepBack.click();
    await source.waitFor();
    await stepNext.click();
    await wizard.locator('[data-workflow-name-step] input').fill('Blank pipeline');
    await enter.click();
    await page.locator('.react-flow').waitFor();
    assert.equal(await page.locator('[data-workflow-kind-step], [data-actions-toolbar]').count(), 0);
    if (shots) await page.screenshot({ path: `${shots}/pipeline-editor-${width}.png` });
    assert.deepEqual(errors, []); await context.close(); return;
  }
  await page.getByRole('button', { name: '从其他平台导入' }).click();
  await stepNext.click();
  const dialog = wizard.locator('[data-platform-import-panel]');
  await dialog.getByLabel('源文件内容').fill(jenkinsfile);
  await dialog.getByText('已识别：Jenkins 流水线（Jenkinsfile）').waitFor();
  await dialog.locator('.monaco-editor .view-line').first().waitFor();
  assert(!(await dialog.innerText()).includes('hunter2'), 'a password default is shown in the result');
  await dialog.locator('li').getByText('ADMIN_PASSWORD', { exact: true }).scrollIntoViewIfNeeded();
  await sameShell();
  await fits(wizard, 'import');
  const open = dialog.locator('[data-note-choice=open]');
  await dialog.getByRole('button', { name: /^确认其余 \d+ 个提示项$/ }).click();
  await dialog.getByRole('button', { name: '下一个待处理项' }).click();
  assert(await open.first().evaluate(node => node === document.activeElement), 'the next open item is focused');
  await open.filter({ has: page.locator('option[value=script]') }).first().selectOption('script');
  assert.match(await dialog.getByRole('region', { name: /^转换说明/ }).locator('textarea').first().inputValue(), /scp -r/, 'a known step comes with a suggestion');
  await dialog.getByRole('region', { name: /^转换说明/ }).locator('textarea').first().fill('echo handled-by-guide');
  await dialog.getByText(/^已处理 \d+ \/ \d+$/).waitFor();
  await fits(wizard, 'guide');
  for (const control of await dialog.locator('[data-note-choice]').all()) assert((await control.boundingBox()).height >= 44, 'small choice');
  await stepNext.click();
  const naming = wizard.locator('[data-workflow-name-step]');
  await naming.waitFor();
  await sameShell();
  await fits(wizard, 'conversion-name');
  assert.equal(await page.locator('.react-flow').count(), 0);
  assert(!savedDefinition, 'import and naming must not persist the draft');
  await naming.getByRole('textbox').fill('Converted pipeline');
  await stepBack.click();
  await dialog.getByText(/^已处理 \d+ \/ \d+$/).waitFor();
  await stepNext.click();
  assert.equal(await naming.getByRole('textbox').inputValue(), 'Converted pipeline');
  await wizard.getByRole('button', { name: '进入画布', exact: true }).click();
  await wizard.waitFor({ state: 'detached' });
  await page.getByText('Checks / Lint').first().waitFor();

  assert.equal(await page.locator('[data-actions-toolbar], [data-workflow-kind-step]').count(), 0);
  assert.equal(await page.getByRole('button', { name: '从其他平台导入', exact: true }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '导出到其他平台', exact: true }).count(), 0);
  // The YAML validation links take users directly to each unresolved binding.
  const unbound = await page.locator('.react-flow__node').count();
  assert(unbound > 0);
  for (let i = 0; i < unbound; i++) {
    await page.getByRole('tab', { name: '高级 YAML', exact: true }).click();
    const missing = page.getByRole('alert').filter({ has: page.getByRole('button') });
    const first = missing.getByRole('button').first();
    if (!(await first.count())) break;
    await first.click();
    await page.getByRole('combobox', { name: '执行目标类型', exact: true }).selectOption('pool');
  }
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForURL(url => url.pathname.endsWith('/pipelines'));
  assert(savedDefinition, 'converted draft must actually pass save gating');
  await page.goto(`${origin}/zh-CN/workspaces/2/pipelines/70`);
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
  await Promise.all([check(820, 1180), check(360, 740), check(320, 740, true)]);
  console.log('PASS: pipeline import and export work at desktop, tablet and phone widths');
} finally { await browser.close(); await vite?.close(); }
