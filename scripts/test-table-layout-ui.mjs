/** Real browser geometry: lists fill the viewport; only table data scrolls. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, open } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer as netServer } from 'node:net';
import { preview } from 'vite';
import { chromium } from 'playwright';
const work = await mkdtemp(join(tmpdir(), 'table-layout-'));
const listener = netServer();
await new Promise(r => listener.listen(0, '127.0.0.1', r));
const port = listener.address().port;
await new Promise(r => listener.close(r));
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
try {
  for (let i = 0; ; i++) {
    assert.equal(server.exitCode, null);
    try { if ((await fetch(`${backend}/api/status`)).ok) break; } catch {}
    assert(i < 200, 'server startup timed out');
    await new Promise(r => setTimeout(r, 100));
  }
  const frontend = netServer();
  await new Promise(r => frontend.listen(0, '127.0.0.1', r));
  const frontendPort = frontend.address().port;
  await new Promise(r => frontend.close(r));
  // Exercise the shipped UI without development dependency scanning/HMR.
  vite = await preview({ preview: { host: '127.0.0.1', port: frontendPort, strictPort: true, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
  const context = await browser.newContext({ locale: 'zh-CN', extraHTTPHeaders: { 'Accept-Language': 'zh-CN' }, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  let seedCookie = '';
  async function post(path, data) {
    // Seed through the backend directly; cookies remain shared with the UI on
    // 127.0.0.1. Layout assertions still exercise the real frontend/API proxy.
    const response = await fetch(`${backend}/api${path}`, { method: 'POST', headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN', 'Content-Type': 'application/json', Cookie: seedCookie }, body: JSON.stringify(data), signal: AbortSignal.timeout(30000) });
    const cookies = response.headers.getSetCookie();
    if (cookies.length) {
      seedCookie = cookies.map(cookie => cookie.split(';')[0]).join('; ');
      await context.addCookies(cookies.map(cookie => {
        const value = cookie.split(';')[0], at = value.indexOf('=');
        return { name: value.slice(0, at), value: value.slice(at + 1), url: backend };
      }));
    }
    assert(response.ok, `${path}: ${!response.ok ? await response.text() : response.status}`);
    return response.json();
  }
  await post('/setup', { name: 'Layout Admin', email: 'layout@example.invalid', password: 'temporary-layout-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace_layout = (await post('/workspaces', { name: 'Layout', slug: 'layout' })).id;
  // Phones (<768px) render lists as rows: no table, pagination or refresh control.
  async function openPhoneList(path) {
    await page.goto(origin + path);
    await page.locator('[data-phone-list] [data-phone-row]').first().waitFor();
    assert.equal(await page.locator('table').count(), 0, 'phones show a list, not a table');
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'phone list never scrolls sideways');
  }
  async function openList(path) {
    await page.goto(origin + path);
    await page.getByRole('navigation', { name: '分页', exact: true }).waitFor().catch(async error => {
      console.error('List did not load:', page.url(), await page.locator('body').innerText(), errors);
      throw error;
    });
    await page.getByRole('button', { name: '刷新', exact: true }).waitFor();
    await page.waitForFunction(() => !document.querySelector('button .animate-spin'));
    await page.evaluate(() => document.fonts.ready);
  }
  async function geometry() {
    return page.evaluate(() => {
      const table = document.querySelector('table');
      const scroll = table.parentElement;
      const footer = document.querySelector('nav[aria-label="分页"]').parentElement;
      const rect = e => { const r = (e || table).getBoundingClientRect(); return { top: r.top, bottom: r.bottom, left: r.left, right: r.right, height: r.height }; };
      const body = table.querySelector('tbody tr');
      const sequenceIndex = [...table.querySelectorAll('thead th')].findIndex(cell => cell.textContent.trim() === '序号');
      // Below md the shell docks a bottom navigation bar; the list then fills down to that bar.
      const dock = [...document.querySelectorAll('nav[aria-label="底部导航"]')].find(nav => nav.getClientRects().length);
      return { viewport: innerHeight, width: innerWidth, dock: dock ? rect(dock) : null, footer: rect(footer), scroll: rect(scroll), header: rect(table.querySelector('thead')), first: rect(body.firstElementChild), last: rect(body.lastElementChild), sequence: rect(body.children[sequenceIndex]), data: rect(body.children[sequenceIndex + 1]), scrollHeight: scroll.scrollHeight, clientHeight: scroll.clientHeight, scrollWidth: scroll.scrollWidth, clientWidth: scroll.clientWidth, pageHeight: document.documentElement.scrollHeight, pageWidth: document.documentElement.scrollWidth };
    });
  }
  function fills(g, label, padding = 0) {
    if (g.dock) assert(Math.abs(g.dock.bottom - g.viewport) < 2 && g.dock.height <= 96, `${label}: bottom navigation must be docked at viewport bottom: ${JSON.stringify(g)}`);
    assert(Math.abs(g.footer.bottom - ((g.dock ? g.dock.top : g.viewport) - padding)) < 2, `${label}: footer must stay at viewport bottom: ${JSON.stringify(g)}`);
    assert(g.scroll.height > 100, `${label}: data viewport collapsed`);
    assert(g.scroll.bottom <= g.footer.top, `${label}: footer overlaps data`);
    assert(g.pageHeight <= g.viewport + 1 && g.pageWidth <= g.width + 1, `${label}: outer page scrolls`);
  }
  await openList(`/workspaces/${workspace_layout}/credentials`);
  fills(await geometry(), 'empty list');
  console.log('PASS empty list fills available viewport');
  const seed = i => post(`/workspaces/${workspace_layout}/credentials`, { name: `Credential ${String(i).padStart(3, '0')}`, kind: 'token', username: 'user-' + 'x'.repeat(180), secret: 'fixture-only' });
  await seed(0);
  await openList(`/workspaces/${workspace_layout}/credentials`);
  fills(await geometry(), 'single row');
  // Credentials expose an edit action; row activation follows that configured action.
  await page.locator('tbody tr').first().locator('td').nth(1).click();
  assert.match(page.url(), /\/workspaces\/\d+\/credentials\/\d+\/edit$/);
  await page.getByText('Credential 000', { exact: true }).waitFor();
  await openList(`/workspaces/${workspace_layout}/credentials`);
  await page.locator('tbody tr').first().focus();
  await page.keyboard.press('Enter');
  assert.match(page.url(), /\/workspaces\/\d+\/credentials\/\d+\/edit$/);
  await openList(`/workspaces/${workspace_layout}/credentials`);
  await page.locator('tbody tr').first().getByRole('link', { name: '编辑' }).click();
  assert.match(page.url(), /\/workspaces\/\d+\/credentials\/\d+\/edit$/);
  await openList(`/workspaces/${workspace_layout}/credentials`);
  console.log('PASS single row keeps footer at bottom');
  for (let i = 1; i < 65; i++) await seed(i);
  for (const viewport of [{ width: 1280, height: 800 }, { width: 900, height: 600 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(viewport);
    if (viewport.width < 768) {
      await openPhoneList(`/workspaces/${workspace_layout}/credentials?page_size=100`);
      const rows = page.locator('[data-phone-row]');
      assert(await rows.count() >= 20, 'phone list shows the loaded rows');
      // Every row and its action menu stay inside the screen.
      assert(await rows.evaluateAll(items => items.every(item => { const r = item.getBoundingClientRect(); return r.left >= -1 && r.right <= innerWidth + 1; })), 'phone rows fit the screen');
      console.log(`PASS ${viewport.width}x${viewport.height}: rows listed without sideways scrolling`);
      continue;
    }
    await openList(`/workspaces/${workspace_layout}/credentials?page_size=100`);
    const before = await geometry();
    fills(before, `many rows ${viewport.width}`);
    assert(before.scrollHeight > before.clientHeight, 'vertical overflow is inside table');
    assert(before.scrollWidth > before.clientWidth, 'horizontal overflow is inside table');
    await page.locator('table').evaluate(table => { table.parentElement.scrollTop = 250; table.parentElement.scrollLeft = 350; });
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    const after = await geometry();
    fills(after, `scrolled ${viewport.width}`);
    // Sticky cells, not the thead box itself, establish the fixed header frame.
    const headerTop = await page.locator('thead th').first().evaluate(e => e.getBoundingClientRect().top);
    assert(Math.abs(headerTop - before.scroll.top - 1) < 2, 'header remains at data viewport top');
    assert(Math.abs(after.first.left - before.first.left) < 2, 'checkbox remains fixed');
    assert(Math.abs(after.sequence.left - before.sequence.left) < 2, `sequence remains fixed beside checkbox (${viewport.width}): ${JSON.stringify({before, after})}`);
    assert(Math.abs(after.last.right - before.last.right) < 2, 'action column remains fixed');
    assert(after.data.left < before.data.left - 100 && after.data.top < before.data.top - 100, 'middle data scrolls both axes');
    assert(Math.abs(after.footer.top - before.footer.top) < 2, 'footer never moves with table rows');
    if (viewport.width === 1280) {
      const row = page.locator('tbody tr').nth(7);
      await row.locator('td').last().hover();
      for (const dark of [false, true]) {
        await page.evaluate(value => document.documentElement.classList.toggle('dark', value), dark);
        const colors = await row.locator('td').evaluateAll(cells => cells.map(cell => getComputedStyle(cell).backgroundColor));
        for (const color of colors) {
          assert(!color.includes('rgba') && !color.includes('/'), `hover cell must be opaque: ${color}`);
          assert.notEqual(color, 'transparent');
        }
        assert.equal(new Set(colors).size, 1, 'sticky and scrolling cells use the same opaque hover surface');
      }
      await page.evaluate(() => document.documentElement.classList.remove('dark'));
      console.log('PASS opaque sticky hover cells in light and dark themes');
      const shadowStyles = [];
      for (const theme of ['modern', 'business', 'eyeCare', 'pinkKawaii', 'neoBrutalism', 'custom']) {
        for (const dark of [false, true]) {
          await page.evaluate(({ theme, dark }) => {
            document.documentElement.dataset.theme = theme;
            document.documentElement.classList.toggle('dark', dark);
          }, { theme, dark });
          const shadows = await page.locator('table').evaluate(table => {
            const style = element => getComputedStyle(element).boxShadow;
            const sequenceIndex = [...table.querySelectorAll('thead th')].findIndex(cell => cell.textContent.trim() === '序号');
            const cells = table.querySelector('tbody tr').children;
            return {
              header: style(table.querySelector('thead th')),
              left: style(cells[sequenceIndex]),
              right: style(table.querySelector('tbody tr td:last-child')),
              middle: style(cells[sequenceIndex + 1]),
              footer: style(table.closest('[data-auto-table-root]').querySelector('[data-auto-table-footer]')),
            };
          });
          for (const edge of ['header', 'left', 'right', 'footer']) {
            assert.notEqual(shadows[edge], 'none', `${theme}/${dark}: ${edge} boundary has a rendered shadow`);
            assert(shadows[edge].includes(dark ? 'rgba(0, 0, 0, 0.5)' : 'rgba(0, 0, 0, 0.18)'), `${theme}/${dark}: ${edge} needs a visible shadow, got ${shadows[edge]}`);
          }
          assert.equal(shadows.middle, 'none', 'scrolling data cells remain flat');
          shadowStyles.push(shadows.header);
          if (process.env.FERRY_SCREENSHOT_DIR) await page.screenshot({ animations: 'disabled', path: join(process.env.FERRY_SCREENSHOT_DIR, `table-boundaries-${theme}-${dark ? 'dark' : 'light'}.png`) });
        }
      }
      assert.notEqual(shadowStyles[0], shadowStyles[1], 'shadow contrast follows light/dark appearance');
      await page.evaluate(() => { document.documentElement.dataset.theme = 'modern'; document.documentElement.classList.remove('dark'); });
      console.log('PASS header, frozen columns and pagination boundary shadows in all six themes and both modes');

    }
    console.log(`PASS ${viewport.width}x${viewport.height}: data scrolls both axes; header/footer/edge columns fixed`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  await openList(`/workspaces/${workspace_layout}/members`);
  fills(await geometry(), 'members invitation');
  await page.getByRole('button', { name: '查看邀请码', exact: true }).click();
  await page.getByRole('button', { name: '复制邀请码', exact: true }).waitFor();
  fills(await geometry(), 'expanded invitation');
  // Use real registrations and invitation joins so member row sizing cannot
  // regress to the full intrinsic height of every row.
  const invitationResponse = await context.request.get(`${backend}/api/workspaces/${workspace_layout}/members/invitation`);
  assert(invitationResponse.ok(), 'real invitation code fetch');
  const invitation = await invitationResponse.json();
  for(let index=0;index<32;index++){
    const member=await browser.newContext();
    const registration=await member.request.post(`${backend}/api/users`,{headers:{'X-Ferry-Request':'1'},data:{email:`layout-member-${index}@example.invalid`,name:`Layout member ${index}`,password:'temporary-layout-member-password'}});
    assert(registration.ok(), await registration.text());
    const membership=await member.request.post(`${backend}/api/workspace-memberships`,{headers:{'X-Ferry-Request':'1'},data:{code:invitation.code}});
    assert(membership.ok(), await membership.text());
    await member.close();
  }
  await openList(`/workspaces/${workspace_layout}/members?page_size=100`);
  await page.getByRole('cell',{name:'layout-member-31@example.invalid',exact:true}).waitFor();
  const manyMembers=await geometry();
  fills(manyMembers,'many actual members');
  assert(manyMembers.scrollHeight>manyMembers.clientHeight+500,'many actual members scroll inside data viewport');
  await page.locator('table').evaluate(table=>table.parentElement.scrollTop=300);
  await page.waitForTimeout(80);
  const scrolledMembers=await geometry();
  fills(scrolledMembers,'many actual members scrolled');
  assert.equal(scrolledMembers.footer.top,manyMembers.footer.top,'member footer stays fixed while real rows scroll');
  assert(await page.locator('table').evaluate(table=>table.parentElement.scrollTop>=300),'actual member data scroll offset changes');
  console.log('PASS actual member rows scroll internally without moving or overlapping pagination');
  const invitationLabels = JSON.parse(await readFile(new URL('../src/shared/i18n/locales/common-domain.json', import.meta.url), 'utf8'))['zh-CN'];
  await page.setViewportSize({ width: 390, height: 844 });
  await openPhoneList(`/workspaces/${workspace_layout}/members?page_size=100`);
  await page.getByRole('button', { name: invitationLabels['invitation.email'], exact: true }).click();
  await page.getByRole('textbox', { name: invitationLabels['invitation.recipient'], exact: true }).fill('recipient@example.invalid');
  const owner = page.locator('[data-phone-row]').filter({ hasText: 'Layout Admin' }).first();
  await owner.scrollIntoViewIfNeeded();
  assert(await owner.evaluate(row => { const box = row.getBoundingClientRect(); return box.height > 0 && box.top >= 0 && box.bottom <= innerHeight; }), 'narrow expanded invitation keeps member rows reachable');
  assert(await owner.locator('span[aria-hidden="true"]').first().evaluate(avatar => {
    const box = avatar.getBoundingClientRect();
    return avatar.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }), 'narrow expanded invitation cannot cover the member avatar');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'narrow expanded invitation never scrolls sideways');
  console.log('PASS expanded narrow invitation keeps member rows and avatars reachable in the phone list');
  await page.setViewportSize({ width: 1280, height: 800 });
  await openList('/platform/users');
  fills(await geometry(), 'platform list', 20);
  // The heading renders before the settings request finishes, as on a busy CI runner.
  await page.route('**/api/platform/settings/1', async route => {
    await new Promise(done => setTimeout(done, 200));
    await route.continue();
  });
  await page.getByRole('link', { name: '平台设置', exact: true }).click();
  await page.getByRole('navigation', { name: '配置分类' }).waitFor();
  // Settings are grouped; the repository group is the long one.
  await page.getByRole('navigation', { name: '配置分类' }).getByRole('button', { name: '仓库关联', exact: true }).click();
  await page.getByLabel('当前回调地址', { exact: true }).waitFor();
  const formScroll = await page.locator('main').evaluate(main => {
    const el = [...main.querySelectorAll('*'), main].find(el => el.scrollHeight > el.clientHeight && ['auto','scroll'].includes(getComputedStyle(el).overflowY));
    if (!el) return false;
    el.scrollTop = el.scrollHeight;
    return el.scrollTop > 0;
  });
  assert(formScroll, 'long platform form keeps its own scrolling');
  assert.deepEqual(errors, []);
  console.log('PASS member invitation, platform list, and long form scrolling');
} catch(error) {
  console.error(`::error::${String(error.stack || error).replaceAll('\r','').replaceAll('\n','%0A')}`);
  throw error;
} finally {
  await browser?.close();
  if (vite) await new Promise(resolve => vite.httpServer.close(resolve));
  server.kill('SIGTERM');
  await new Promise(r => { if (server.exitCode !== null) r(); else server.once('exit', r); });
  await log.close();
  await rm(work, { recursive: true, force: true });
}
