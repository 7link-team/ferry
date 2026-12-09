/**
 * Tabs end to end: choices inside forms (a CLI model's source and host mode)
 * read as choices, not as read-only, and no tab row or small panel shows a
 * scrollbar on desktop or phone.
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
const work = await mkdtemp(join(tmpdir(), 'tabs-'));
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
  await post('/setup', { name: 'Tab Admin', email: 'tabs@example.invalid', password: 'temporary-tabs-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await post('/workspaces', { name: 'Tabs', slug: 'tabs' })).id;



  const shots = process.env.TABS_SHOTS;
  const shot = async (name, target = page) => { if (shots) await target.screenshot({ path: join(shots, `${name}.png`), fullPage: true }); };
  // Every element that would show a scrollbar with classic (space-taking)
  // scrollbars, as on Windows: it scrolls that way, its content overflows,
  // and its scrollbar is not hidden. Headless Chromium draws overlay
  // scrollbars, so their size cannot be measured.
  const scrollbars = target => target.evaluate(() => [...document.querySelectorAll('body *')].flatMap(el => {
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' || style.scrollbarWidth === 'none') return [];
    const scrolls = value => value === 'auto' || value === 'scroll';
    const sideways = scrolls(style.overflowX) && el.scrollWidth > el.clientWidth + 1;
    const upright = scrolls(style.overflowY) && el.scrollHeight > el.clientHeight + 1;
    return sideways || upright ? [`${el.tagName.toLowerCase()}[${el.getAttribute('role') ?? ''}] ${el.className.toString().slice(0, 80)} ${el.clientWidth}x${el.clientHeight}`] : [];
  }));
  // Small scroll areas are the stray ones; page and dialog bodies may scroll.
  const stray = async target => (await scrollbars(target)).filter(line => { const [w, h] = line.split(' ').pop().split('x').map(Number); return h < 120 || w < 120 || line.includes('[tablist]'); });

  for (const [name, viewport] of [['desktop', { width: 1280, height: 800 }], ['phone', { width: 390, height: 844 }]]) {
    await page.setViewportSize(viewport);
    await page.goto(`${origin}/zh-CN/workspaces/${workspace}/ai-models/new`);
    // The type is a select: native or a listbox, depending on the field.
    const native = page.locator('select[name="kind"]');
    await page.locator('select[name="kind"], [role="combobox"]').first().waitFor();
    if (await native.count()) await native.selectOption('cli');
    else {
      await page.getByRole('combobox').first().click();
      await page.getByRole('option', { name: 'CLI', exact: true }).click();
    }
    // The source tabs show once a CLI tool is picked.
    const tool = page.getByLabel('CLI 工具');
    if (await tool.evaluate(el => el.tagName === 'SELECT')) await tool.selectOption({ index: 1 });
    else { await tool.click(); await page.getByRole('option').first().click(); }
    await page.getByRole('switch', { name: '使用自定义 API 连接' }).click();
    const source = page.getByRole('tablist', { name: '连接来源' });
    await source.waitFor();
    const mode = page.getByRole('tablist', { name: '主机模式' });
    await mode.scrollIntoViewIfNeeded();
    // The host mode is a choice: outlined, the chosen option filled.
    assert.equal(await mode.getAttribute('data-variant'), 'choice');
    await mode.getByRole('tab', { name: '固定主机' }).click();
    const chosen = mode.getByRole('tab', { name: '固定主机' });
    assert.equal(await chosen.getAttribute('data-state'), 'active');
    // Colours animate in; read them once the transition has finished.
    await chosen.evaluate(el => Promise.all(el.getAnimations().map(a => a.finished)));
    const [fill, text] = await chosen.evaluate(el => [getComputedStyle(el).backgroundColor, getComputedStyle(el).color]);
    assert.notEqual(fill, 'rgba(0, 0, 0, 0)', 'the chosen option is filled');
    assert.notEqual(fill, text);
    await page.getByRole('combobox', { name: '执行主机' }).waitFor();
    assert.deepEqual(await stray(page), [], `${name}: no stray scrollbars after picking a fixed host`);
    for (const tab of await source.getByRole('tab').all()) {
      await tab.click();
      assert.deepEqual(await stray(page), [], `${name}: no stray scrollbars on ${await tab.textContent()}`);
    }
    await mode.scrollIntoViewIfNeeded();
    await shot(`model-tabs-${name}`);
  }
  console.log('form choices and tab rows verified without stray scrollbars');
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
}
