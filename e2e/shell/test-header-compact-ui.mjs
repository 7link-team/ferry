/** The top bar is one row at every width: names give way to icons, then entries move into "More", with stubbed answers. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const output = await evidence('header-compact');
const { origin, close } = await servePage();
const browser = await launchBrowser();
const envelope = { items: [], total: 0, page: 1, page_size: 20 };
const few = ['conversations.read', 'conversations.run', 'collaboration.read'];
const many = [...few, 'pipelines.read', 'workflows.read', 'deployments.read', 'applications.read', 'hosts.read', 'repositories.read', 'monitoring.read', 'dashboard.read', 'members.read', 'workspace.manage', 'credentials.read', 'variables.read', 'ai-agents.read', 'files.read'];
const more = { 'zh-CN': '更多', 'en-US': 'More', 'ms-MY': 'Lagi' };
const measure = page => page.evaluate(() => {
  // Below 768px the conversation page has a bar of its own.
  const header = [...document.querySelectorAll('[data-app-header], [data-header-bar]')].find(node => node.getBoundingClientRect().height), bar = header.getBoundingClientRect();
  const seen = node => { const box = node.getBoundingClientRect(); return box.height > 2 && box.width > 2; };
  const controls = [...header.querySelectorAll('a, button')].filter(seen);
  const boxes = controls.map(node => node.getBoundingClientRect());
  const middle = box => box.top + box.height / 2;
  return {
    controls: controls.length, compact: header.dataset.compact ?? 'names', height: Math.round(bar.height),
    inLine: boxes.every(box => Math.abs(middle(box) - middle(boxes[0])) <= 2),
    inside: boxes.every(box => box.left >= bar.left - 0.5 && box.right <= bar.right + 0.5),
    apart: boxes.every((box, index) => !index || box.left >= boxes[index - 1].right - 0.5),
    small: controls.filter(node => node.matches('button') && node.querySelector('svg, img') && (node.getBoundingClientRect().width < 44 || node.getBoundingClientRect().height < 44)).map(node => node.title || node.textContent),
    entries: [...header.querySelectorAll('[data-header-item]')].filter(seen).map(node => node.dataset.headerItem),
    moved: [...header.querySelectorAll('[data-header-item]')].filter(node => !seen(node)).map(node => node.dataset.headerItem),
    active: [...header.querySelectorAll('[data-header-item] a[aria-current=page]')].some(seen),
    more: [...header.querySelectorAll('[data-header-more]')].some(seen), scroll: document.documentElement.scrollWidth > innerWidth,
  };
});
try {
  const cases = [['few', few, false, ''], ['many', many, true, ''], ['platform', many, true, '/platform/workspaces']];
  for (const [name, permissions, admin, place] of cases) for (const locale of ['zh-CN', 'en-US', 'ms-MY']) {
    const page = await browser.newPage({ viewport: { width: 2100, height: 700 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (/ResizeObserver/.test(message.text())) errors.push(message.text()); });
    await page.route('**/api/**', route => {
      const path = new URL(route.request().url()).pathname;
      return route.fulfill({ json: path === '/api/me' ? { user: { id: '1', name: 'Alexandra Owner', email: 'owner@example.invalid', is_superadmin: admin }, workspaces: [{ id: '1', name: 'A workspace with quite a long name', slug: 'demo', role_name: 'Owner', permissions }] }
        : path === '/api/setup' ? { required: false } : path.endsWith('/preferences') ? { default_page_size: 20, dictionaries: {} }
          : path.endsWith('/inbox') ? { truncated: false, items: [{ kind: 'reminder', reminder_id: '5', title: 'Check', conversation_id: '2', conversation_title: 'Work', turn_id: '0', request_id: '' }] } : envelope });
    });
    // The last module is open: it must stay visible when others move away.
    await page.goto(`${origin}/${locale}${place || `/workspaces/1/${name === 'many' ? 'members' : 'conversations'}`}`);
    await page.locator('[data-header-item] a').first().waitFor({ timeout: 15000 });
    const seen = [];
    // Down and up again: the bar has to find its names back.
    for (const width of [2100, 1600, 1440, 1280, 1200, 1100, 1000, 900, 820, 768, 767, 700, 640, 390, 2100]) {
      await page.setViewportSize({ width, height: 700 });
      await page.waitForTimeout(150);
      const state = await measure(page), at = `${name} ${locale} ${width}: ${JSON.stringify(state)}`;
      seen.push(`${width}:${state.compact || 'icons'}${state.moved.length && width >= 768 ? `+${state.moved.length}` : ''}`);
      await page.screenshot({ path: join(output, `${name}-${locale}-${width}.png`), clip: { x: 0, y: 0, width, height: 120 } });
      assert(state.controls >= (width < 640 ? 2 : 4) && state.inLine && state.height <= 64, `more than one row. ${at}`);
      assert(state.inside && state.apart && !state.scroll, `something is cut off or overlaps. ${at}`);
      if (width < 1200) assert.deepEqual(state.small, [], at);
      if (width >= 768) {
        assert(state.active, `the open module is not visible. ${at}`);
        assert.equal(state.more, state.moved.length > 0, at);
        if (name === 'few') assert.deepEqual(state.moved, [], `a short menu needs no More. ${at}`);
      }
      if (width >= 768 && state.moved.length) {
        await page.getByRole('button', { name: more[locale], exact: true }).click();
        const links = page.getByRole('menuitem');
        assert.equal(await links.count(), state.moved.length, `More misses entries. ${at}`);
        for (const link of await links.all()) assert(await link.getAttribute('href'), at);
        if (width === 768) await page.screenshot({ path: join(output, `${name}-${locale}-more.png`) });
        await page.keyboard.press('Escape');
        await links.first().waitFor({ state: 'hidden' });
      }
    }
    assert(seen[0].endsWith(':names') && seen.at(-1) === seen[0], `names did not come back: ${seen}`);
    // Enlarged text still leaves one row with everything in reach.
    await page.addStyleTag({ content: 'html { font-size: 32px !important; }' });
    for (const width of [1440, 900, 768]) {
      await page.setViewportSize({ width, height: 700 });
      await page.waitForTimeout(150);
      const state = await measure(page);
      assert(state.inLine && state.inside && state.apart && !state.scroll, `200% text ${name} ${locale} ${width}: ${JSON.stringify(state)}`);
    }
    await page.screenshot({ path: join(output, `${name}-${locale}-large-text.png`), clip: { x: 0, y: 0, width: 768, height: 160 } });
    // An entry in More works.
    if (name === 'many') {
      await page.evaluate(() => document.head.lastElementChild.remove());
      await page.setViewportSize({ width: locale === 'zh-CN' ? 820 : 1000, height: 700 });
      await page.waitForTimeout(200);
      await page.getByRole('button', { name: more[locale], exact: true }).click();
      // A list page: the stub answers every request with an empty list.
      const link = page.getByRole('menuitem').filter({ hasNotText: /仪表盘|Dashboard|Papan pemuka/i }).last(), href = await link.getAttribute('href');
      await link.click();
      await page.waitForURL(url => url.pathname === new URL(href, origin).pathname, { timeout: 5000 });
      await page.waitForTimeout(500);
      assert((await measure(page)).active, 'the module opened from More is not visible');
    }
    assert.deepEqual(errors, []);
    console.log(`PASS ${name} ${locale}: ${seen.slice(0, -1).join(' ')}`);
    await page.close();
  }
} finally {
  await browser.close();
  await close();
}
