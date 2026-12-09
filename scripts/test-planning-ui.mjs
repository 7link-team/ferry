/**
 * Delivery planning end to end: a versioned milestone from the roadmap,
 * iterations toward it with suggested dates, the roadmap fishbone with
 * parallel rows, planning tasks from the pool, burndown, carrying unfinished
 * work over, scheduling a requirement, phone layout.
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
const work = await mkdtemp(join(tmpdir(), 'planning-'));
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
  await post('/setup', { name: 'Plan Admin', email: 'plan@example.invalid', password: 'temporary-plan-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await post('/workspaces', { name: 'Plans', slug: 'plans' })).id;



  const shots = process.env.PLANNING_SHOTS;
  const shot = async (name, target = page) => { if (shots) await target.screenshot({ path: join(shots, `${name}.png`) }); };
  const base = `/zh-CN/workspaces/${workspace}/work-items`;
  const root = `/workspaces/${workspace}`;
  const get = async path => (await fetch(`${backend}/api${path}`, { headers: { Cookie: cookie } })).json();
  const today = new Date().toISOString().slice(0, 10);
  const plus = days => new Date(Date.now() + days * 86_400_000).toISOString().slice(0, 10);

  // The roadmap starts empty and creates a versioned milestone.
  await page.goto(`${origin}${base}?view=roadmap`);
  await page.getByText('还没有计划').waitFor();
  // Milestones and iterations are tabs of the roadmap, not menu entries.
  const tabs = page.getByRole('navigation', { name: /路线图/ });
  assert.deepEqual(await tabs.getByRole('link').allTextContents(), ['路线图', '里程碑', '迭代']);
  await page.getByRole('button', { name: '新建里程碑' }).click();
  let dialog = page.locator('[data-plan-dialog="milestones"]');
  await dialog.getByLabel('名称').fill('v1.0 上线');
  await dialog.getByLabel('版本号').fill('1.0.0');
  await dialog.getByLabel('截止日期').fill(plus(40));
  await dialog.getByRole('button', { name: '创建' }).click();
  await dialog.waitFor({ state: 'detached' });
  await page.locator('[data-roadmap-milestone]').getByText('v1.0 上线 · 1.0.0').waitFor();
  await tabs.getByRole('link', { name: '里程碑' }).click();
  await page.locator('[data-resource-list]').getByText('1.0.0').waitFor();

  // Iterations: create the first one with suggested dates under the milestone.
  await page.goto(`${origin}${base}?view=iterations`);
  await page.getByText('还没有迭代').waitFor();
  await page.getByRole('button', { name: '新建迭代' }).click();
  dialog = page.locator('[data-plan-dialog="iterations"]');
  assert.equal(await dialog.getByLabel('开始日期').inputValue(), today);
  assert.match(await dialog.locator('#plan-milestone option:checked').textContent(), /v1\.0 上线/);
  await dialog.getByRole('button', { name: '创建' }).click();
  await dialog.waitFor({ state: 'detached' });
  // Iterations are a shared list like milestones.
  const list = page.locator('[data-resource-list]');
  await list.getByText('迭代 1').waitFor();
  // A second iteration follows the first.
  await page.getByRole('button', { name: '新建迭代' }).click();
  assert.equal(await dialog.getByLabel('开始日期').inputValue(), plus(14));
  await dialog.getByLabel('名称').fill('迭代 2');
  await dialog.getByRole('button', { name: '创建' }).click();
  await dialog.waitFor({ state: 'detached' });
  await list.getByText('迭代 2').waitFor();
  await shot('iterations');
  // A row opens that iteration; the back button returns to the list.
  await list.getByText('迭代 1').click();
  await page.locator('[data-iteration]').waitFor();
  const first = await page.locator('[data-iteration]').getAttribute('data-iteration');
  await page.getByRole('button', { name: '全部迭代' }).click();
  await list.getByText('迭代 2').waitFor();

  // Work to plan: a requirement for the milestone and tasks in the pool.
  const goal = await post(`${root}/work-items`, { kind: 'goal', title: '发布 1.0' });
  const requirement = await post(`${root}/work-items`, { kind: 'requirement', title: '登录改版', parent_id: goal.id });
  const a = await post(`${root}/work-items`, { kind: 'task', title: '登录页', parent_id: requirement.id, estimate_minutes: 120 });
  await post(`${root}/work-items`, { kind: 'defect', title: '验证码错位', severity: 'major' });

  await page.goto(`${origin}${base}?view=iterations&iteration=${first}`);
  const pool = page.locator('[data-pool]');
  await pool.getByText('登录页').waitFor();
  // Add both, one at a time: each add refreshes the pool.
  const adds = pool.getByRole('button', { name: /加入迭代 · #\d+/ });
  for (let left = await adds.count(); left > 0; left--) {
    await adds.first().click();
    await page.waitForFunction(([n]) => document.querySelectorAll('[data-pool] button[aria-label^="加入迭代"]').length < n, [left]);
  }
  await page.locator('[data-card]').filter({ hasText: '登录页' }).first().waitFor();
  await pool.getByText('所有未完成事项都已排期').waitFor();
  let detail = await get(`${root}/iterations/${first}`);
  assert.equal(detail.stats.total, 2);
  await page.locator('[data-burndown] svg').waitFor();
  await shot('iteration');

  // Finish one, then carry the other into the next iteration.
  for (const to of ['in_progress', 'review', 'done']) await post(`${root}/work-items/${a.id}/transition`, { to });
  await page.reload();
  await page.getByRole('button', { name: '结转未完成' }).click();
  await page.getByRole('button', { name: '确定' }).click();
  await page.getByText('已移动 1 项').waitFor();
  detail = await get(`${root}/iterations/${first}`);
  assert.deepEqual([detail.stats.total, detail.stats.done, detail.stats.progress], [1, 1, 100]);

  // The task drawer shows its iteration; a requirement gets a milestone in its drawer.
  await page.goto(`${origin}${base}?view=tasks&item=${a.id}`);
  // The options load beside the item; wait for both.
  await page.waitForFunction(id => document.querySelector('#wi-iteration')?.value === id, first);
  await page.goto(`${origin}${base}?view=requirements&item=${requirement.id}`);
  await page.locator('#wi-milestone option').filter({ hasText: 'v1.0 上线' }).waitFor({ state: 'attached' });
  await page.locator('#wi-milestone').selectOption({ label: (await page.locator('#wi-milestone option').filter({ hasText: 'v1.0 上线' }).textContent()).trim() });
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const milestone = (await get(`${root}/milestones`)).items[0].id;
  for (let tries = 0; (await get(`${root}/work-items/${requirement.id}`)).milestone_id !== milestone; tries++) {
    assert(tries < 50, 'requirement scheduled to the milestone');
    await new Promise(done => setTimeout(done, 200));
  }

  // Milestones list shows the milestone with its iterations counted.
  await page.goto(`${origin}${base}?view=milestones`);
  await page.locator('[data-resource-list]').getByText('v1.0 上线').waitFor();
  await shot('milestones');

  // Roadmap fishbone: the milestone with its iterations; "+" adds the next one after them.
  await page.goto(`${origin}${base}?view=roadmap`);
  const bars = page.locator('[data-roadmap-iteration]');
  await bars.nth(1).waitFor();
  assert.equal(await bars.count(), 2);
  await page.getByRole('button', { name: '为“v1.0 上线”新建迭代' }).click();
  dialog = page.locator('[data-plan-dialog="iterations"]');
  assert.equal(await dialog.getByLabel('开始日期').inputValue(), plus(28));
  assert.match(await dialog.locator('#plan-milestone option:checked').textContent(), /v1\.0 上线/);
  await dialog.getByLabel('版本号').fill('0.3');
  await dialog.getByRole('button', { name: '创建' }).click();
  await dialog.waitFor({ state: 'detached' });
  await bars.filter({ hasText: '0.3' }).waitFor();
  // A parallel iteration (overlapping the first) gets its own row.
  const parallel = await post(`${root}/iterations`, { name: '前端迭代', milestone_id: milestone, start_date: today, due_date: plus(14) });
  const frontPage = await post(`${root}/work-items`, { kind: 'task', title: '前端页面', iteration_id: parallel.id });
  // An iteration that ended with work left is overdue.
  const late = await post(`${root}/iterations`, { name: '上期迭代', milestone_id: milestone, start_date: plus(-20), due_date: plus(-6) });
  await post(`${root}/work-items`, { kind: 'task', title: '遗留任务', iteration_id: late.id });
  await page.reload();
  await bars.filter({ hasText: '前端迭代' }).waitFor();
  // Bars count done (incl. closed) over all tasks and defects and are coloured by health.
  const health = async name => bars.filter({ hasText: name }).getAttribute('data-health');
  assert.equal(await health('迭代 1'), 'done');
  assert.match(await bars.filter({ hasText: '迭代 1' }).textContent(), /1\/1 · 100%/);
  assert.equal(await health('上期迭代'), 'overdue');
  assert.equal(await health('迭代 2'), 'upcoming');
  assert.equal(await health('前端迭代'), 'on_track');
  // An iteration with nothing in it says so instead of 0/0.
  assert.match(await bars.filter({ hasText: '迭代 3' }).textContent(), /暂无工作项/);
  // The milestone sums its iterations: 1 of 4 done.
  await page.locator('[data-roadmap-milestone]').getByText(/完成 1\/4 · 25%/).waitFor();
  await page.locator('[data-roadmap-legend]').getByText('落后', { exact: true }).waitFor();
  const tops = await bars.evaluateAll(nodes => nodes.map(node => [node.textContent, node.getBoundingClientRect().top]));
  const top = name => tops.find(([text]) => text.includes(name))[1];
  assert(top('前端迭代') > top('迭代 1'), 'parallel iteration in a second row');
  assert.equal(top('迭代 2'), top('迭代 1'), 'sequential iterations share a row');

  // Links: the front-end page blocks the captcha defect, added from the drawer by searching.
  await page.goto(`${origin}${base}?view=tasks&item=${frontPage.id}`);
  const links = page.locator('[data-links]');
  await links.getByRole('button', { name: '添加关联' }).click();
  assert.equal(await links.getByLabel('关联类型').inputValue(), 'blocks');
  await links.getByLabel('搜索编号（#12）或标题').fill('验证码');
  await links.locator('[data-link-results] [data-linked-item]').filter({ hasText: '验证码错位' }).click();
  await links.locator('[data-relation="blocks"]').getByText('验证码错位').waitFor();
  await page.locator('section[aria-label="操作记录"]').getByText(/添加了关联.*验证码错位/).waitFor();
  // The link search also takes a #number.
  assert.deepEqual((await get(`${root}/work-items?number=${frontPage.number}`)).items.map(i => i.title), ['前端页面']);
  // The roadmap draws it; the defect's iteration starts before the blocker's ends: a conflict.
  await page.goto(`${origin}${base}?view=roadmap`);
  await page.locator('[data-dependency-line][data-conflict="true"]').waitFor({ state: 'attached' });
  await page.locator('[data-roadmap-dependencies] [data-conflict="true"]').getByText(/计划冲突：迭代 2 在 前端迭代 结束前就开始了/).waitFor();
  await shot('roadmap');

  // Possible duplicates: typing a new defect's title suggests the existing one…
  await page.goto(`${origin}${base}?view=defects&item=new:defect`);
  await page.locator('#wi-title').fill('验证码错位问题');
  await page.locator('[data-duplicate-hint]').getByText('验证码错位').waitFor();
  // …and an existing look-alike can be marked as its duplicate in one click.
  const twin = await post(`${root}/work-items`, { kind: 'defect', title: '验证码错位问题', severity: 'minor' });
  await page.goto(`${origin}${base}?view=defects&item=${twin.id}`);
  await links.locator('[data-similar]').getByText('验证码错位', { exact: true }).waitFor();
  await links.locator('[data-similar]').getByRole('button', { name: '标记为重复' }).click();
  await links.locator('[data-relation="duplicates"]').getByText('验证码错位', { exact: true }).waitFor();
  assert.equal(await links.locator('[data-similar]').count(), 0, 'a linked item is no longer suggested');
  await shot('links');
  await page.goto(`${origin}${base}?view=roadmap`);
  await bars.nth(1).waitFor();
  // A bar opens its iteration.
  await bars.filter({ hasText: '迭代 2' }).click();
  await page.locator('[data-iteration]').waitFor();

  // Phone: milestones and iteration fit.
  const phone = await browser.newContext({ locale: 'zh-CN', viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  await phone.addCookies(await context.cookies());
  const small = await phone.newPage();
  for (const view of ['roadmap', 'milestones', 'iterations']) {
    await small.goto(`${origin}${base}?view=${view}`);
    await small.waitForLoadState('networkidle').catch(() => {});
    assert(await small.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), `${view} fits a phone`);
    await shot(`phone-${view}`, small);
  }
  await phone.close();
  console.log('roadmap, milestones, iterations, pool, burndown and carry-over verified');
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
}
