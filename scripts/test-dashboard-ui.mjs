/** Real Chromium check: dashboard charts at phone, pad and desktop widths, light and dark. API answers are stubbed. */
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { createServer } from 'vite';
import { chromium } from 'playwright';
const shots = process.env.DASHBOARD_SHOTS;
if (shots) await mkdir(shots, { recursive: true });
const series = (days, scale, failing = 9) => {
  const at = Array.from({ length: days }, (_, i) => i);
  const succeeded = at.map(i => Math.round((3 + Math.sin(i / 2) * 2 + (i % 7 < 5 ? 3 : 0)) * scale));
  const failed = at.map(i => i % failing === 0 ? 2 : 0), other = at.map(i => i % 13 === 0 ? 1 : 0);
  return { succeeded, failed, other, duration_ms: at.map(i => i % 6 === 5 ? null : 60_000 * scale + i * 1500), duration_total: { count: days, ms: days * 90_000 }, previous: { succeeded: 60, failed: 6, other: 1 } };
};
const statistics = days => ({
  timezone: 'Asia/Shanghai', as_of: Date.now(),
  dates: Array.from({ length: days }, (_, i) => new Date(Date.UTC(2026, 10, 25 + i)).toISOString().slice(0, 10)),
  series: { 'pipeline-runs': series(days, 2), 'deployment-revisions': series(days, 0.5), 'workflow-executions': series(days, 1), 'cron-runs': series(days, 4, 5) },
  heatmap: Array.from({ length: 7 }, (_, d) => Array.from({ length: 24 }, (_, h) => d < 5 && h > 8 && h < 20 ? (h * (d + 1)) % 17 : 0)),
  alerts: Array.from({ length: days }, (_, i) => i % 8 === 0 ? 3 : 0),
  work_items: { todo: 8, in_progress: 5, review: 2, done: 21, closed: 3 },
  failing_pipelines: [{ id: '1', name: 'release-a-very-long-pipeline-name-that-has-to-truncate-on-a-phone', total: 40, failed: 9 }, { id: '2', name: 'web', total: 22, failed: 3 }],
});
const vite = await createServer({ server: { port: 0, host: '127.0.0.1' }, logLevel: 'error' });
await vite.listen();
const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
const browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
try {
  const context = await browser.newContext({ locale: 'zh-CN' });
  await context.route(url => url.pathname.startsWith('/api/'), route => {
    const url = new URL(route.request().url()), path = url.pathname;
    const body = path === '/api/setup' ? { required: false, has_users: true }
      : path === '/api/me' ? { user: { id: '1', name: 'Admin', email: 'a@example.invalid', is_superadmin: true }, workspaces: [{ id: '2', name: 'Space', slug: 's', role_name: 'Owner', permissions: ['workspace.read', 'dashboard.read', 'hosts.read', 'pipelines.read'] }] }
      : path.endsWith('/dashboard/statistics') ? statistics(Number(url.searchParams.get('days')))
      : path.endsWith('/dashboard') ? { counts: { hosts: 6, pipelines: 12 }, states: { hosts: { online: 4, offline: 1, unknown: 1 } }, failures_24h: { 'pipeline-runs': 2 }, runners: null, recent: null, as_of: Date.now() }
      : path.endsWith('/preferences') ? { default_page_size: 20, dictionaries: {} }
      : { items: [], total: 0, page: 1, page_size: 20 };
    return route.fulfill({ json: body });
  });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  for (const [width, height, dark] of [[1440, 900, false], [1440, 900, true], [820, 1180, false], [390, 844, true], [320, 640, false]]) {
    await page.setViewportSize({ width, height });
    await page.addInitScript(value => { try { localStorage.setItem('ui.theme', value); localStorage.setItem('theme', value); } catch { /* unavailable */ } }, dark ? 'dark' : 'light');
    await page.goto(`${origin}/zh-CN/workspaces/2/dashboard`, { timeout: 60_000 });
    const section = page.locator('[data-dashboard-statistics]');
    await section.locator('svg').first().waitFor({ timeout: 20_000 }).catch(async error => { throw new Error(`${error.message}\n${errors}\n${page.url()}\n${(await page.locator('body').innerText()).slice(0, 800)}`); });
    await page.evaluate(value => document.documentElement.classList.toggle('dark', value), dark);
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `whole page scrolls sideways at ${width}`);
    const spill = await section.evaluate(root => [...root.querySelectorAll('svg, h2, h3, li')].filter(node => node.getBoundingClientRect().right > innerWidth + 1 && !node.closest('.overflow-x-auto')).length);
    assert.equal(spill, 0, `content is cut off at ${width}`);
    if (width < 1024) for (const button of await section.getByRole('group').first().getByRole('button').all()) assert((await button.boundingBox()).height >= 44 || width >= 640, `range button too small at ${width}`);
    // The page scrolls inside the shell, so a picture of the whole section needs a tall window.
    if (shots) await page.setViewportSize({ width, height: 3600 });
    if (shots) await section.screenshot({ path: join(shots, `${width}-${dark ? 'dark' : 'light'}.png`) });
  }
  await page.locator('[data-dashboard-statistics]').getByRole('group').first().getByRole('button').nth(2).click();
  await page.waitForURL(url => url.searchParams.get('days') === '90');
  assert.deepEqual(errors, []);
  console.log('PASS: dashboard charts fit every width and the range is kept in the address');
} finally { await browser.close(); await vite.close(); }
