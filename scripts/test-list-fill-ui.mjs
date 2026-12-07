/**
 * Every list reachable from a menu fills the page: the pagination footer sits
 * at the bottom of the viewport, the data area keeps its height and the outer
 * page never scrolls. Pages are discovered from the menus themselves
 * (`[data-menu]`), so a new menu entry is checked without listing it here.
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
const work = await mkdtemp(join(tmpdir(), 'list-fill-'));
const port = await freePort();
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
const failures = [];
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
  await post('/setup', { name: 'List Admin', email: 'lists@example.invalid', password: 'temporary-list-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await post('/workspaces', { name: 'Lists', slug: 'lists' })).id;

  // Breadth-first over every menu link, starting from the workspace and the platform.
  const seen = new Set();
  const queue = [`/zh-CN/workspaces/${workspace}`, '/zh-CN/platform/workspaces'];
  const key = url => { const u = new URL(url, origin); u.searchParams.sort(); return u.pathname + u.search; };
  const lists = [];
  while (queue.length) {
    const path = queue.shift();
    if (seen.has(key(path))) continue;
    seen.add(key(path));
    await page.goto(origin + path);
    await page.waitForLoadState('networkidle').catch(() => {});
    for (const link of await page.locator('[data-menu] a[href]').evaluateAll(links => links.map(a => a.getAttribute('href')))) {
      const target = new URL(link, origin);
      if (target.origin === origin && !seen.has(key(target.href))) queue.push(target.pathname + target.search);
    }
    // Only the shared resource list counts; small tables inside dashboards do not.
    if (await page.locator('[data-resource-list] nav[aria-label="分页"]').count()) lists.push(path);
  }
  assert(lists.length >= 20, `expected the menus to reach many lists, found ${lists.length}: ${[...seen].join(', ')}`);

  for (const viewport of [{ width: 1280, height: 800 }, { width: 900, height: 600 }]) {
    await page.setViewportSize(viewport);
    for (const path of lists) {
      await page.goto(origin + path);
      await page.locator('[data-resource-list] nav[aria-label="分页"]').first().waitFor();
      await page.waitForFunction(() => !document.querySelector('button .animate-spin')).catch(() => {});
      await page.evaluate(() => document.fonts.ready);
      const g = await page.evaluate(() => {
        const list = document.querySelector('[data-resource-list]');
        const footer = list.querySelector('nav[aria-label="分页"]').parentElement;
        const table = list.querySelector('table');
        const scroll = table?.parentElement;
        const r = e => { const b = e.getBoundingClientRect(); return { top: b.top, bottom: b.bottom, height: b.height }; };
        const main = document.querySelector('main') ?? document.body;
        const style = getComputedStyle(main);
        return { viewport: innerHeight, width: innerWidth, footer: r(footer), scroll: scroll ? r(scroll) : null, main: r(main), mainPadding: parseFloat(style.paddingBottom) || 0,
          mainScrolls: main.scrollHeight > main.clientHeight + 1, contentBottom: main.getBoundingClientRect().top + main.scrollHeight - main.scrollTop, pageHeight: document.documentElement.scrollHeight, pageWidth: document.documentElement.scrollWidth };
      });
      const label = `${viewport.width}x${viewport.height} ${path}`;
      if (process.env.LIST_FILL_DEBUG && path.includes(process.env.LIST_FILL_DEBUG)) console.log(label, JSON.stringify(g));
      const problems = [];
      // The footer ends where the content area ends (the shell's padding aside).
      // Desktop: only the list data scrolls and the footer sits at the bottom.
      // A short window may scroll the content area to keep the data usable,
      // but the list still ends exactly where the content ends: no gap below.
      const roomy = viewport.height >= 700;
      if (roomy && g.mainScrolls) problems.push('the content area scrolls instead of the list data');
      // Whether scrolled content includes the bottom padding varies by layout, so accept either end.
      const end = g.mainScrolls ? g.contentBottom : g.main.bottom - g.mainPadding;
      if (Math.abs(g.footer.bottom - end) > 2 && !(g.mainScrolls && Math.abs(g.footer.bottom - (end - g.mainPadding)) <= 2)) problems.push(`footer ends at ${Math.round(g.footer.bottom)}, the content at ${Math.round(end)}`);
      if (g.scroll && g.scroll.height < 100) problems.push(`data area collapsed to ${Math.round(g.scroll.height)}px`);
      if (g.scroll && g.scroll.bottom > g.footer.top + 1) problems.push('footer overlaps data');
      if (g.pageHeight > g.viewport + 1 || g.pageWidth > g.width + 1) problems.push(`outer page scrolls (${g.pageWidth}x${g.pageHeight})`);
      if (problems.length) failures.push(`${label}: ${problems.join('; ')}`);
      else console.log(`PASS ${label}`);
    }
  }
  assert.deepEqual(failures, [], `lists that do not fill the page:\n${failures.join('\n')}`);
  console.log(`PASS ${lists.length} lists fill the page at two sizes`);
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
}
