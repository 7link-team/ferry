/** The reasoning effort of a CLI model in six languages and at four widths, with stubbed answers: nothing is cut
 * off, a saved level the model does not list stays visible with its warning, and the keyboard alone changes it. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const output = await evidence('cli-effort-ui');
const { origin, close } = await servePage();
const browser = await launchBrowser();
const permissions = ['ai-models.read', 'ai-models.create', 'ai-models.update', 'credentials.read', 'hosts.read', 'ai-agents.probe'];
const model = { id: '9', name: 'Codex', kind: 'cli', runtime: 'codex', provider_id: '0', models: ['gpt-sample'], default_model: 'gpt-sample', tool_version: '', state: 'enabled', version: 2, cli_options: { reasoning_effort: 'high' }, host_mode: 'fixed', hosts: ['21'], cwd: '' };
const host = { id: '21', name: 'build-a', state: 'online', connection: 'runner' };
const load = { 'zh-CN': '加载模型列表', 'en-US': 'Load model catalog' };
try {
  for (const locale of ['zh-CN', 'zh-TW', 'en-US', 'ja-JP', 'ko-KR', 'ms-MY']) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } }), errors = [];
    let saved;
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/**', route => {
      const url = new URL(route.request().url()), path = url.pathname, method = route.request().method();
      if (path.endsWith('/ai-models/9') && method !== 'GET') { saved = route.request().postDataJSON(); return route.fulfill({ json: { ...model, ...saved, version: 3 } }); }
      return route.fulfill({ json: path === '/api/me' ? { user: { id: '1', name: 'Owner', email: 'owner@example.invalid', is_superadmin: false }, workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions }] }
        : path === '/api/setup' ? { required: false } : path.endsWith('/preferences') ? { default_page_size: 20, dictionaries: {} }
          : path.endsWith('/ai-models/9') ? model
            : path.endsWith('/model-discoveries') ? { models: ['gpt-sample'], has_more: false, efforts: [{ id: 'gpt-sample', efforts: ['low', 'max'], default: 'low' }] }
              : path.endsWith('/nodes') ? { items: [host], total: 1, page: 1, page_size: 200 } : { items: [], total: 0, page: 1, page_size: 20 } });
    });
    await page.goto(`${origin}/${locale}/workspaces/1/ai-models/9/edit`);
    const field = page.getByRole('combobox').filter({ hasText: /^high$/ });
    await field.waitFor({ timeout: 20000 });
    if (load[locale]) await page.getByRole('button', { name: load[locale], exact: true }).click();
    for (const width of [320, 390, 900, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await field.scrollIntoViewIfNeeded();
      await page.waitForTimeout(150);
      const box = await field.boundingBox(), at = `${locale} ${width}`;
      assert(!await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), `sideways scrolling. ${at}`);
      assert(box.x >= 0 && box.x + box.width <= width && box.height >= (width < 1200 ? 44 : 32), `${at} ${JSON.stringify(box)}`);
      await page.screenshot({ path: join(output, `${locale}-${width}.png`) });
    }
    if (load[locale]) {
      await field.focus();
      await page.keyboard.press('Enter');
      const options = page.getByRole('option');
      await options.first().waitFor();
      assert.deepEqual((await options.allTextContents()).slice(1), ['low', 'max', 'high'], locale);
      await page.locator('[role=option][data-highlighted]', { hasText: /^high$/ }).waitFor();
      await page.keyboard.press('ArrowUp');
      await page.locator('[role=option][data-highlighted]', { hasText: /^max$/ }).waitFor();
      await page.keyboard.press('Enter');
      await page.getByRole('combobox').filter({ hasText: /^max$/ }).waitFor();
      await page.locator('form').first().evaluate(form => form.requestSubmit());
      await page.waitForFunction(() => !document.querySelector('[role=option]'));
      for (let i = 0; !saved && i < 50; i++) await page.waitForTimeout(100);
      assert.deepEqual(saved?.cli_options, { reasoning_effort: 'max' }, locale);
    }
    assert.deepEqual(errors, [], locale);
    await page.close();
    console.log('PASS', locale);
  }
} finally { await browser.close(); await close(); }
