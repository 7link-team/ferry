/**
 * Real-server browser acceptance for Collaboration work items (T38): four views at
 * 1366/900/390 px, key-number drill-down, board moves and the item drawer.
 * No Runner or model CLI is started, so an Agent run is attempted only to record
 * what the page reports; it is not an execution check.
 */
import { launchBrowser } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, mkdir, open, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer } from 'node:net';

const work = await mkdtemp(join(tmpdir(), 'work-items-'));
const output = resolve(process.env.LOCALAPPDATA || tmpdir(), 'ferry-verification', 't38');
await mkdir(output, { recursive: true });
const report = { work, checks: [], notes: [] };
const pass = name => { report.checks.push(name); console.log('PASS', name); };
const listener = createServer();
await new Promise(r => listener.listen(0, '127.0.0.1', r));
const bind = `127.0.0.1:${listener.address().port}`, origin = `http://${bind}`;
await new Promise(r => listener.close(r));
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
if (process.env.FERRY_TEST_DATABASE_URL) env.FERRY_DATABASE_URL = process.env.FERRY_TEST_DATABASE_URL;
const suffix = process.platform === 'win32' ? '.exe' : '';
const target = process.env.CARGO_TARGET_DIR || 'target';
const log = await open(join(work, 'server.log'), 'a');
let server, browser, current;
async function wait(fn, tries = 200) {
  for (let i = 0; i < tries; i++) { if (await fn()) return; await new Promise(r => setTimeout(r, 150)); }
  throw Error('Acceptance condition timed out');
}
const day = offset => { const d = new Date(); d.setUTCDate(d.getUTCDate() + offset); return d.toISOString().slice(0, 10); };

try {
  server = spawn(resolve(process.env.FERRY_BINARY || `${target}/debug/ferry-server${suffix}`), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
  await wait(async () => { assert.equal(server.exitCode, null); try { return (await fetch(origin + '/api/status')).ok; } catch { return false; } });
  browser = await launchBrowser();
  const owner = await browser.newContext({ viewport: { width: 1366, height: 900 }, locale: 'zh-CN' });
  const admin = async (path, data, method = data ? 'POST' : 'GET', status) => {
    const response = await owner.request.fetch(origin + '/api' + path, { method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN' }, ...(data ? { data } : {}) });
    const text = await response.text();
    if (status !== undefined) assert.equal(response.status(), status, `${method} ${path}: ${text}`);
    else assert(response.ok(), `${method} ${path}: ${response.status()} ${text}`);
    return { status: response.status(), body: text ? JSON.parse(text) : null };
  };
  const call = async (...args) => (await admin(...args)).body;
  await call('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-work-items-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const ws = await call('/workspaces', { name: 'Collaboration acceptance', slug: 'collab' });
  const root = `/workspaces/${ws.id}`;
  const me = await call('/me');
  const host = await call(root + '/nodes', { name: 'Agent Runner', connection: 'runner', runner_auto_update: 'off' });
  let agent = null;
  try {
    const profile = await call(root + '/ai-models', { name: 'Acceptance CLI', kind: 'cli', runtime: 'codex', models: ['acceptance-model'], default_model: '', state: 'enabled' });
    agent = await call(root + '/ai-agents', { name: 'Builder', runtime: 'codex', model_profile_id: profile.id, model: 'acceptance-model', host_id: host.id, owner_id: me.user.id, visibility: 'workspace', state: 'enabled', permission: 'on_request', cwd: '' });
    pass('an Agent can be created for assignment');
  } catch (error) { report.notes.push(`Agent creation failed: ${error.message}`); }

  const item = body => call(root + '/work-items', body);
  const g1 = await item({ kind: 'goal', title: '上线协作模块', start_date: day(-3), due_date: day(10) });
  const g2 = await item({ kind: 'goal', title: '整理发布说明' });
  const t1 = await item({ kind: 'task', title: '设计数据表与迁移', parent_id: g1.id, assignee_kind: 'user', assignee_id: me.user.id, start_date: day(-3), due_date: day(-1), estimate_minutes: 600 });
  const t2 = await item({ kind: 'task', title: '实现看板拖拽与排序', parent_id: g1.id, assignee_kind: 'user', assignee_id: me.user.id, start_date: day(0), due_date: day(2), estimate_minutes: 960 });
  const t3 = await item({ kind: 'defect', title: '手机端日历溢出', severity: 'major', parent_id: g1.id, due_date: day(1), blocked_reason: '等待设计确认' });
  const t4 = agent ? await item({ kind: 'task', title: '补充接口文档', parent_id: g2.id, assignee_kind: 'agent', assignee_id: agent.id, due_date: day(3) }) : null;
  const t5 = await item({ kind: 'task', title: '没有日期的整理工作', parent_id: g2.id, estimate_minutes: 60 });
  await admin(root + `/work-items/${t2.id}`, { title: 'Rejected edit', transition_to: 'done' }, 'PATCH', 409);
  const rejected = await call(root + `/work-items/${t2.id}`);
  assert.equal(rejected.title, t2.title);
  assert.equal(rejected.status, 'todo');
  pass('invalid status prevents the entire edit from being saved');
  await call(root + `/work-items/${t1.id}/transition`, { to: 'in_progress' });
  pass('goal, tasks and a defect created through the real API');

  const errors = [];
  const shot = async (page, name) => page.screenshot({ path: join(output, `${name}.png`), fullPage: true });
  const noPageScroll = async (page, name) => {
    const [scroll, width] = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
    assert(scroll <= width, `${name}: page scrolls horizontally (${scroll} > ${width})`);
  };
  const view = (name, query = '') => `${origin}/zh-CN/workspaces/${ws.id}/work-items?view=${name}${query}`;
  for (const width of [1366, 900, 390]) {
    const page = current = await owner.newPage();
    await page.setViewportSize({ width, height: 900 });
    page.on('pageerror', error => errors.push(`${width}: ${error.message}`));
    await page.goto(view('overview'));
    await page.locator('[data-stat="blocked"]').waitFor();
    if (width >= 768) await page.getByText('设计数据表与迁移').first().waitFor();
    else await page.locator('[data-goal-card]').first().waitFor();
    await noPageScroll(page, `overview ${width}`); await shot(page, `overview-${width}`);
    await page.goto(view('board'));
    await page.locator('[data-card]').first().waitFor();
    await noPageScroll(page, `board ${width}`); await shot(page, `board-${width}`);
    // The default week can begin in the previous month. Open the fixture's month.
    await page.goto(view('calendar', `&range=custom&from=${t2.due_date}&to=${t2.due_date}`));
    await page.locator(`[data-item="${t2.id}"]`).waitFor();
    await noPageScroll(page, `calendar ${width}`); await shot(page, `calendar-${width}`);
    await page.goto(view('list'));
    await page.getByText('实现看板拖拽与排序').first().waitFor();
    await noPageScroll(page, `list ${width}`); await shot(page, `list-${width}`);
    pass(`four views render without page-level horizontal scroll at ${width}px`);
    await page.close();
  }

  // Key number → list narrowed to what it counted.
  const page = current = await owner.newPage();
  page.on('pageerror', error => errors.push(`interactions: ${error.message}`));
  await page.goto(view('overview'));
  const blockedTile = page.locator('[data-stat="blocked"]');
  await blockedTile.waitFor();
  // Each key number splits by type; the defect part opens the defect list.
  const blockedPart = blockedTile.locator('[data-stat-kind="defect"]');
  const blockedCount = Number((await blockedPart.locator('span').textContent()).trim());
  await blockedPart.click();
  await page.waitForURL(/focus=blocked/);
  await page.getByText('手机端日历溢出').first().waitFor();
  assert.equal(await page.getByText('实现看板拖拽与排序').count(), 0);
  assert(blockedCount >= 1);
  await shot(page, 'list-focus-blocked-1366');
  pass('the blocked key number opens the list of blocked items only');

  // Board: legal drag changes status; illegal target is refused.
  await page.goto(view('board'));
  await page.locator(`[data-card="${t2.id}"]`).waitFor();
  await page.locator(`[data-card="${t2.id}"]`).dragTo(page.locator('[data-column="done"]'));
  await page.waitForTimeout(500);
  assert.equal((await call(root + `/work-items/${t2.id}`)).status, 'todo');
  await page.locator(`[data-card="${t2.id}"]`).dragTo(page.locator('[data-column="in_progress"]'));
  await wait(async () => (await call(root + `/work-items/${t2.id}`)).status === 'in_progress', 40);
  pass('board drag moves todo → in progress and refuses todo → done');
  for (const to of ['review', 'done']) {
    await call(root + `/work-items/${t2.id}/transition`, { to });
  }
  await page.reload();
  await page.locator(`[data-column="done"] [data-card="${t2.id}"] button`).first().click();
  const status = page.locator('[data-work-item-drawer]').getByRole('combobox', { name: '状态', exact: true });
  assert.equal(await status.inputValue(), 'done');
  await status.selectOption('in_progress');
  const drawer = page.locator('[data-work-item-drawer]');
  const priority = drawer.getByRole('combobox', { name: '优先级', exact: true });
  await priority.selectOption('high');
  const readItem = () => call(root + `/work-items/${t2.id}`);
  assert.equal((await readItem()).status, 'done');
  assert.notEqual((await readItem()).priority, 'high');
  await drawer.getByRole('button', { name: '保存', exact: true }).click();
  await wait(async () => (await call(root + `/work-items/${t2.id}`)).status === 'in_progress', 40);
  assert.equal((await readItem()).priority, 'high');
  assert.equal(await status.inputValue(), 'in_progress');
  await page.keyboard.press('Escape');
  await page.locator('[data-work-item-drawer]').waitFor({ state: 'hidden' });
  const inProgress = page.locator(`[data-column="in_progress"] [data-card="${t2.id}"]`);
  const closed = page.locator('[data-column="closed"]');
  await inProgress.dragTo(closed);
  await wait(async () => (await call(root + `/work-items/${t2.id}`)).status === 'closed', 40);
  pass('drawer reopens done → in progress, then board drag closes the item');
  for (const to of ['todo', 'in_progress']) {
    await call(root + `/work-items/${t2.id}/transition`, { to });
  }
  await page.setViewportSize({ width: 900, height: 800 });
  await page.goto(view('board'));
  await inProgress.waitFor();
  // Keep the pointer at the board edge until native drag scrolling reveals the column.
  const boardRight = await closed.evaluate(el => {
    const scroller = el.parentElement.parentElement;
    return scroller.getBoundingClientRect().right;
  });
  const cardBox = await inProgress.boundingBox();
  await page.mouse.move(cardBox.x + 25, cardBox.y + 20);
  await page.mouse.down();
  await page.mouse.move(boardRight - 6, cardBox.y + 20, { steps: 16 });
  await wait(async () => (await closed.evaluate(el => el.getBoundingClientRect().left)) < boardRight - 25, 30);
  const closedBox = await closed.boundingBox();
  await page.mouse.move(closedBox.x + 20, closedBox.y + 60, { steps: 8 });
  await page.mouse.up();
  await wait(async () => (await call(root + `/work-items/${t2.id}`)).status === 'closed', 40);
  pass('board drag closes an in-progress item on a 900px viewport');
  for (const to of ['todo', 'in_progress']) {
    await call(root + `/work-items/${t2.id}/transition`, { to });
  }
  await page.setViewportSize({ width: 1366, height: 900 });

  // Drawer: open, see allowed transitions, Agent hand-off result as reported by the server.
  await page.locator(`[data-card="${t1.id}"] button`).first().click();
  await page.locator('[data-work-item-drawer]').waitFor();
  await shot(page, 'drawer-1366');
  await page.keyboard.press('Escape');

  // Breaking a task down: a sub-task from its drawer, with a collaborator.
  await page.goto(view('board', `&item=${t1.id}`));
  const subs = page.locator('[data-work-item-drawer] [data-sub-items]');
  await subs.getByText('还没有拆解子项').waitFor();
  await subs.getByRole('button', { name: '任务', exact: true }).click();
  await page.locator('[data-work-item-drawer] h2, [data-work-item-drawer] [role="heading"]').filter({ hasText: '新建任务' }).first().waitFor();
  // The drawer can mount before the selected parent's option has been fetched.
  await wait(async () => (await page.locator('#wi-parent').inputValue()) === t1.id, 40);
  await page.locator('#wi-title').fill('拆出的子任务');
  await page.locator('#wi-collaborators').selectOption({ index: 1 });
  await page.locator('[data-collaborators] li').first().waitFor();
  await page.locator('[data-work-item-drawer]').getByRole('button', { name: '保存' }).click();
  let child;
  await wait(async () => { child = (await call(root + `/work-items?parent_id=${t1.id}`)).items[0]; return !!child; }, 40);
  assert.equal(child.title, '拆出的子任务');
  assert.equal(child.collaborators.length, 1);
  await page.goto(view('board', `&item=${t1.id}`));
  await page.locator(`[data-sub-item="${child.id}"]`).click();
  await page.locator('[data-parent-link]').click();
  await page.locator(`[data-work-item-drawer] [data-sub-item="${child.id}"]`).waitFor();
  await shot(page, 'drawer-breakdown-1366');
  await page.keyboard.press('Escape');
  pass('a task is broken down into a sub-task with a collaborator, and parent and child link to each other');
  if (t4) {
    await page.goto(view('board', `&item=${t4.id}`));
    await page.locator('[data-work-item-drawer]').waitFor();
    const run = page.locator('[data-work-item-drawer] button', { hasText: '交给 Agent 执行' });
    await run.first().waitFor({ timeout: 10000 }).catch(() => {});
    if (await run.count()) {
      await run.first().click();
      await page.waitForTimeout(1500);
      const alert = await page.locator('[data-work-item-drawer] [role="alert"]').allTextContents();
      const after = await call(root + `/work-items/${t4.id}`);
      report.notes.push(`Agent hand-off without a Runner: status=${after.status}, conversation=${after.conversation_id}, alert=${JSON.stringify(alert)}`);
      await shot(page, 'drawer-agent-1366');
    } else report.notes.push('Agent hand-off button not shown for the Agent task');
  }

  // A request for a person: on the overview with quick actions and on the
  // item itself; claiming it answers it everywhere.
  await call(root + `/work-items/${t5.id}`, { attention: 'human', attention_note: '请确认发布窗口' }, 'PATCH');
  await page.goto(view('overview'));
  const waiting = page.locator(`[data-waiting] [data-attention="${t5.id}"]`);
  await waiting.getByText('请确认发布窗口').waitFor();
  await shot(page, 'attention-overview-1366');
  await page.goto(view('board', `&item=${t5.id}`));
  await page.locator(`[data-work-item-drawer] [data-attention="${t5.id}"]`).getByText('请确认发布窗口').waitFor();
  await page.locator(`[data-card="${t5.id}"] [data-attention-badge]`).waitFor({ state: 'attached' });
  await shot(page, 'attention-drawer-1366');
  await page.keyboard.press('Escape');
  await page.goto(view('overview'));
  await waiting.getByRole('button', { name: '认领' }).click();
  await waiting.waitFor({ state: 'detached' });
  const claimed = await call(root + `/work-items/${t5.id}`);
  assert.equal(claimed.attention, '');
  assert.equal(claimed.assignee_id, me.user.id);
  pass('a request for a person shows on the overview and the item, and claiming it answers it');
  await call(root + `/work-items/${t2.id}`, { attention: 'human', attention_note: '需要产品确认交互细节，这段说明比较长，用来检查手机宽度下卡片不会撑出页面' }, 'PATCH');

  // Phone: status tabs and the move menu.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(view('board'));
  await page.getByRole('tab').first().waitFor();
  const move = page.locator(`[data-card="${t5.id}"] select`);
  await move.selectOption('in_progress');
  await wait(async () => (await call(root + `/work-items/${t5.id}`)).status === 'in_progress', 40);
  await page.locator(`[data-card="${t3.id}"] button`).first().click();
  await page.locator('[data-work-item-drawer]').waitFor();
  await noPageScroll(page, 'drawer 390');
  await shot(page, 'drawer-390');
  pass('phone board moves a card with the move menu and opens a full-screen drawer');
  await page.keyboard.press('Escape');
  await page.goto(view('overview'));
  await page.locator(`[data-waiting] [data-attention="${t2.id}"]`).waitFor();
  await noPageScroll(page, 'attention 390');
  await shot(page, 'attention-overview-390');
  pass('a request for a person fits a phone');

  assert.deepEqual(errors, []);
  pass('no page errors');
  report.result = 'PASS';
} catch (error) {
  report.result = 'FAIL';
  report.error = String(error?.stack || error);
  process.exitCode = 1;
  console.error(error);
  await current?.screenshot({ path: join(output, 'failure.png'), fullPage: true }).catch(() => {});
} finally {
  await browser?.close();
  if (server && server.exitCode === null) { const ended = once(server, 'exit'); server.kill('SIGTERM'); await ended; }
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2));
}
