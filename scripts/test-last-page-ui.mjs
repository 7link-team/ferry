/** Real Chromium check: the site root reopens the last page. API answers are stubbed. */
import assert from 'node:assert/strict';
import { createServer } from 'vite';
import { chromium } from 'playwright';
const vite = await createServer({ server: { port: 0, host: '127.0.0.1' }, logLevel: 'error' });
await vite.listen();
const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
const browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
try {
  const context = await browser.newContext({ locale: 'zh-CN' });
  await context.route(url => url.pathname.startsWith('/api/'), route => {
    const path = new URL(route.request().url()).pathname;
    const body = path === '/api/setup' ? { required: false, has_users: true }
      : path === '/api/me' ? { user: { id: '1', name: 'Admin', email: 'a@example.invalid', is_superadmin: true }, workspaces: ['2', '3'].map(id => ({ id, name: `Space ${id}`, slug: `s${id}`, role_name: 'Owner', permissions: ['hosts.read', 'pipelines.read'] })) }
      : path.endsWith('/preferences') ? { default_page_size: 20, dictionaries: {} }
      : { items: [], total: 0, page: 1, page_size: 20 };
    return route.fulfill({ json: body });
  });
  const visit = async (path, expected) => {
    const page = await context.newPage();
    const seen = [];
    page.on('framenavigated', frame => { if (frame === page.mainFrame()) seen.push(new URL(frame.url()).pathname); });
    await page.goto(origin + path, { timeout: 60_000 });
    await page.waitForURL(url => url.pathname + url.search === expected, { timeout: 30_000 });
    await page.locator('[data-app-header]').waitFor();
    assert(expected.includes('/platform/') || !seen.some(path => path.includes('/platform/')), `passed through the platform page: ${seen}`);
    await page.close();
  };
  await visit('/', '/zh-CN/workspaces/2/nodes');
  await visit('/zh-CN/workspaces/3/pipelines?q=web', '/zh-CN/workspaces/3/pipelines?q=web');
  await visit('/', '/zh-CN/workspaces/3/pipelines?q=web');
  await visit('/zh-CN/platform/users', '/zh-CN/platform/users');
  await visit('/', '/zh-CN/platform/users');
  console.log('PASS: site root reopens the last page');
} finally { await browser.close(); await vite.close(); }
