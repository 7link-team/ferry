import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { preview } from 'vite';
import { launchBrowser } from '../lib/env.mjs';

const output = resolve(process.env.LOCALAPPDATA || tmpdir(), 'ferry-verification', 'collaboration-ui-finish');
await mkdir(output, { recursive: true });
const server = process.env.FERRY_PREVIEW_ORIGIN ? null : await preview({
  ...(process.env.FERRY_WEB_DIST ? { build: { outDir: resolve(process.env.FERRY_WEB_DIST) } } : {}),
  preview: { host: '127.0.0.1', port: 0 },
});
const origin = process.env.FERRY_PREVIEW_ORIGIN || `http://127.0.0.1:${server.httpServer.address().port}`;
const browser = await launchBrowser();
const base = `${origin}/zh-CN/workspaces/1`;
const envelope = items => ({ items, total: items.length, page: 1, page_size: 20 });
const perms = ['collaboration.read', 'collaboration.create', 'collaboration.update', 'conversations.run', 'okr.read', 'okr.write', 'okr.manage'];
const stats = { count: 2, median_hours: 24, p85_hours: 48, average_hours: 36, buckets: [1, 1] };
const cycle = { count: 2, lead: stats, cycle: stats };
const report = {
  from: '2026-12-01', to: '2026-12-30', kind: '', today: '2026-12-30', summary: '完成 5 项工作，仍有 4 项未完成。',
  totals: { finished: 5, created: 6, open_after: 4, open_before: 3, wip: 2, defects_found: 2, logged_minutes: 120, previous: { finished: 2, defects_found: 1 } },
  velocity: [{ id: '7', name: '迭代 S1', committed: 4, added: 1, completed: 3, carried_over: 2 }],
  flow: [{ day: '2026-12-29', todo: 3, in_progress: 1, review: 0, done: 2, closed: 0 }, { day: '2026-12-30', todo: 2, in_progress: 1, review: 1, done: 3, closed: 1 }],
  cycle_time: { bucket_days: [1], all: cycle, task: cycle, defect: cycle },
};
const rule = { id: '42', name: '规则验收样本', enabled: true, trigger: { type: 'children_done' }, conditions: { kind: 'requirement' }, actions: [{ type: 'set_status', status: 'review' }], source_text: '子任务完成后转待验收', runs_as: '1', runs_as_name: '测试负责人', updated_at: 1 };
const fixture = async (page, permissions, calls) => {
  await page.route('**/api/**', async route => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    const method = route.request().method();
    if (path === "/api/monitor/pageview" && method === "POST") { await route.fulfill({ status: 204 }); return; }
    calls.push({ url, method });
    let json = envelope([]);
    let status = 200;
    if (method !== 'GET') { await route.fulfill({ status: 405, json: { message: 'fixture is read only' } }); return; }
    if (path === '/api/setup') json = { required: false, has_users: true };
    else if (path === '/api/me') json = { user: { id: '1', name: '测试负责人', email: 'fixture@example.invalid', is_superadmin: false }, workspaces: [{ id: '1', name: '验收工作区', slug: 'fixture', timezone: 'Asia/Shanghai', role_name: '测试角色', permissions }] };
    else if (path.endsWith('/preferences')) json = { default_page_size: 20, dictionaries: {} };
    else if (path.endsWith('/work-items-assignees')) json = envelope([{ kind: 'agent', id: '5', name: '写作助手' }]);
    else if (path.endsWith('/work-item-schemes')) json = { items: [], can_manage: permissions.includes('collaboration.update') };
    else if (path.endsWith('/work-items-reports')) json = report;
    else if (path.endsWith('/work-item-rules')) json = envelope([rule]);
    else if (path.endsWith('/work-item-rule-runs')) { status = 500; json = { message: 'Log unavailable in fixture' }; }
    else if (path.endsWith('/okr-teams')) json = envelope([{ id: '16', name: '产品团队', state: 'active', version: 1 }]);
    else if (path.endsWith('/okr-teams/16/members')) json = { items: [{ user_id: '1', team_role: 'manager' }], version: 1 };
    await route.fulfill({ status, json });
  });
};
async function fits(page, scope) {
  const sizes = await page.locator(scope).evaluate(el => ({ box: el.clientWidth, content: el.scrollWidth, page: document.documentElement.scrollWidth, view: innerWidth }));
  assert(sizes.box > 0 && sizes.content <= sizes.box + 2 && sizes.page <= sizes.view + 2, `${scope}: ${JSON.stringify(sizes)}`);
}
try {
  for (const width of [1440, 900, 390, 320]) {
    const context = await browser.newContext({ viewport: { width, height: 950 }, locale: 'zh-CN' });
    try {
      const page = await context.newPage();
      const calls = [];
      const errors = [];
      page.on('pageerror', error => errors.push(error.message));
      await fixture(page, perms, calls);
      await page.goto(`${base}/work-items?view=reports`, { waitUntil: 'domcontentloaded' });
      await page.locator('[data-key-metrics]').waitFor();
      await fits(page, '[data-reports]');
      assert.match(await page.locator('[data-key-metrics]').innerText(), /完成\s+5/);
      await page.screenshot({ path: resolve(output, `reports-${width}.png`), fullPage: true });
      const interpret = page.getByRole('button', { name: '让智能体解读', exact: true });
      await interpret.focus();
      await page.keyboard.press('Enter');
      await page.locator('#report-agent').selectOption('agent:5');
      await page.keyboard.press('Escape');
      await page.locator('#report-agent').waitFor({ state: 'hidden' });
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === '让智能体解读', { timeout: 3000 });

      await page.goto(`${base}/work-items?view=automation`, { waitUntil: 'domcontentloaded' });
      const ruleLink = page.locator('[data-rule="42"] a');
      await ruleLink.waitFor();
      await fits(page, '[data-automation]');
      const positionBeforeDraft = await ruleLink.evaluate(link => link.getBoundingClientRect().top + window.scrollY);
      await page.locator('[data-open-rule-draft]').click();
      const composer = page.getByRole('dialog', { name: '用一句话描述规则', exact: true });
      await composer.locator('#rule-sentence').fill('子任务完成后转待验收');
      assert.equal(await page.locator('[data-automation] #rule-sentence').count(), 0);
      const positionAfterDraft = await ruleLink.evaluate(link => link.getBoundingClientRect().top + window.scrollY);
      assert(Math.abs(positionAfterDraft - positionBeforeDraft) < 2, 'opening the floating composer must not move the list');
      await page.getByRole('button', { name: '交给 Agent 编写规则', exact: true }).click();
      const agentPanel = page.getByRole('dialog', { name: '交给 Agent 编写规则', exact: true });
      const agentPicker = agentPanel.locator('#rule-agent');
      await agentPicker.waitFor();
      assert.equal(await composer.locator('#rule-agent').count(), 0);
      assert.equal(await page.locator('[data-automation] #rule-agent').count(), 0);
      await agentPicker.click({ trial: true });
      await agentPicker.selectOption('agent:5');
      await page.waitForFunction(() => {
        const panel = document.querySelector('[role=dialog][aria-label="交给 Agent 编写规则"]');
        const action = panel?.querySelector('button');
        return action instanceof HTMLButtonElement && !action.disabled;
      }, null, { timeout: 3000 });
      await page.screenshot({ path: resolve(output, `automation-agent-${width}.png`) });
      await page.keyboard.press('Escape');
      await agentPanel.waitFor({ state: 'hidden' });
      assert.equal(await composer.locator('#rule-sentence').inputValue(), '子任务完成后转待验收');
      await page.keyboard.press('Escape');
      await composer.waitFor({ state: 'hidden' });
      await page.locator('[data-open-rule-draft]').click();
      assert.equal(await composer.locator('#rule-sentence').inputValue(), '子任务完成后转待验收');
      await page.keyboard.press('Escape');
      await composer.waitFor({ state: 'hidden' });
      await ruleLink.click();
      await page.waitForURL('**/*rule=42');
      await page.locator('[data-rule-detail]').getByText('设置状态: 待验收', { exact: true }).waitFor();
      assert.equal(await page.locator('[data-rule-log]').count(), 0);
      assert(!calls.some(call => call.url.pathname.endsWith('/work-item-rule-runs')), 'inactive logs tab must not fetch');
      await page.getByRole('tab', { name: '执行记录', exact: true }).click();
      await page.waitForURL(url => url.searchParams.get('automation_tab') === 'logs');
      await page.locator('[data-rule-log] [role="alert"]').waitFor();
      assert.equal(await page.locator('[data-rule-log] select').inputValue(), '42');
      await fits(page, '[data-automation]');
      await page.screenshot({ path: resolve(output, `automation-history-${width}.png`), fullPage: true });
      await page.getByRole('tab', { name: '规则', exact: true }).click();
      await page.locator('[data-rule-detail]').waitFor();
      assert(calls.some(call => call.url.searchParams.get('rule_id') === '42'));
      await page.screenshot({ path: resolve(output, `automation-rule-${width}.png`), fullPage: true });
      await page.locator('[data-rule-back]').click();
      await ruleLink.waitFor();

      await page.goto(`${base}/work-items?view=customize`, { waitUntil: 'domcontentloaded' });
      for (const id of ['draft-fields', 'draft-workflow']) {
        const launcher = page.locator(`[data-open-draft="${id}"]`);
        await launcher.click();
        const panel = page.getByRole('dialog').filter({ has: page.locator(`#${id}`) });
        await panel.locator(`#${id}`).fill('保留这段草稿');
        assert.equal(await page.locator(`[data-schemes] #${id}`).count(), 0);
        await fits(page, `[role=dialog]:has(#${id})`);
        await page.keyboard.press('Escape');
        await panel.waitFor({ state: 'hidden' });
        await launcher.click();
        assert.equal(await panel.locator(`#${id}`).inputValue(), '保留这段草稿');
        await page.screenshot({ path: resolve(output, `scheme-${id}-${width}.png`) });
        await page.keyboard.press('Escape');
        await panel.waitFor({ state: 'hidden' });
      }

      await page.goto(`${base}/okr-objectives?goals_view=teams`, { waitUntil: 'domcontentloaded' });
      await page.waitForURL('**/okr-teams');
      await page.getByRole('button', { name: /产品团队/ }).waitFor();
      await page.screenshot({ path: resolve(output, `teams-${width}.png`), fullPage: true });
      await page.goto(`${base}/okr-objectives`, { waitUntil: 'domcontentloaded' });
      await page.getByRole('button', { name: '新建目标', exact: true }).click();
      await page.getByRole('dialog', { name: '新建目标' }).waitFor();
      assert.equal(await page.getByRole('button', { name: '团队设置', exact: true }).count(), 0);
      assert.deepEqual(calls.filter(call => ['POST', 'PUT', 'PATCH', 'DELETE'].includes(call.method)), []);
      assert.deepEqual(errors, []);
      console.log(`PASS ${width}px: reports, rule and log separation, Agent popover, team move, manual OKR create`);
    } finally { await context.close(); }
  }
  const reader = await browser.newPage({ viewport: { width: 900, height: 950 } });
  const calls = [];
  await fixture(reader, ['collaboration.read', 'okr.read'], calls);
  await reader.goto(`${base}/okr-objectives?goals_view=teams`, { waitUntil: 'domcontentloaded' });
  await reader.getByRole('button', { name: '列表', exact: true }).waitFor();
  await reader.waitForURL('**/okr-objectives');
  assert.equal(await reader.getByRole('button', { name: '新建目标', exact: true }).count(), 0);
  await reader.goto(`${base}/okr-teams`, { waitUntil: 'domcontentloaded' });
  await reader.getByRole('alert').filter({ hasText: '无权' }).waitFor();
  assert(!calls.some(call => call.url.pathname.endsWith('/members')));
  await reader.close();
  console.log('PASS reader cannot enter team settings or create an OKR');
  console.log(`Screenshots: ${output}`);
} finally {
  await browser.close();
  if (server) await new Promise(resolveClose => server.httpServer.close(resolveClose));
}
