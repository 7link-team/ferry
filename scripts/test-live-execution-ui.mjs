/** Chromium acceptance for live execution: run tree, status bar, thread panel, phone and App layouts. */
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { chromium } from 'playwright';
import { preview } from 'vite';

const shots = '.tmp/e2e/live-execution';
await mkdir(shots, { recursive: true });
const server = process.env.FERRY_UI_ORIGIN ? undefined : await preview({ preview: { host: '127.0.0.1', port: 0 } });
const origin = process.env.FERRY_UI_ORIGIN || `http://127.0.0.1:${server.httpServer.address().port}`;
const browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });

const now = Date.now();
const decision = { tool: 'Write', input: { file_path: 'docs/orders.md' }, decision: null, dispatching: false, sent: false };
const turn = (id, agent, decisions = {}) => ({ id, owner_id: '1', agent_id: agent, state: 'running', prompt: 'Build the orders API', attachments: [], error: '', usage: null, decisions, created_at: now - 50_000, updated_at: now });
const row = () => ({
  id: '2', title: 'Release squad', kind: 'group', state: 'active', viewer_id: '1', owner_id: '1', can_manage: true,
  members: [{ id: '1', name: 'Owner' }],
  agents: [{ id: 'a1', name: 'Builder', runtime: 'claude', model: 'sonnet' }, { id: 'a2', name: 'Reviewer', runtime: 'codex', model: 'gpt-5' }],
  messages: [{ id: '9', role: 'user', reply_to: null, turn_id: null, agent_id: null, sender_name: 'Owner', owner_id: '1', prompt: 'Build the orders API and get it reviewed', attachments: [], targets: ['a1'], mentions: [], created_at: now - 60_000 }],
  turns: [turn('10', 'a1'), turn('11', 'a2', { r1: decision })], version: 1, revision_id: '1', members_version: '1',
  config: { name: 'Release squad', runtime: 'claude', model: '', cwd: '/tmp' }, binding: null,
});
const base = { root_message_id: '9', started_at: now - 50_000, updated_at: now, waiting: null, current: null, steer: false };
const nodes = [
  { ...base, id: 'turn:10', kind: 'turn', parent: null, turn_id: '10', agent_name: 'Builder', state: 'running', current: { tool: 'Bash', summary: 'npm test -- --run orders' }, steps: 4, steer: true },
  { ...base, id: 'sub:10:task', kind: 'subagent', parent: 'turn:10', turn_id: '10', agent_name: 'explorer', state: 'running', current: { tool: 'Read', summary: 'src/orders/api.rs' }, steps: 2 },
  { ...base, id: 'turn:11', kind: 'turn', parent: 'turn:10', turn_id: '11', agent_name: 'Reviewer', state: 'running', waiting: 'approval', steps: 1 },
];
const longLine = `error[E0308]: mismatched types ${'expected `OrderId`, found `u64` '.repeat(120)}`;
const events = [
  { turn_id: '10', event: { type: 'text', item_id: 'a', text: 'Reading the orders module first.' } },
  { turn_id: '10', event: { type: 'tool', item_id: 'b1', name: 'Bash', state: 'running', input: { command: 'cargo check' } } },
  { turn_id: '10', event: { type: 'tool', item_id: 'b1', name: 'Bash', state: 'failed', duration_ms: 4200, output: { text: longLine, truncated: true, exit_code: 101 } } },
  { turn_id: '10', event: { type: 'tool', item_id: 'task', name: 'Agent', state: 'running', input: { subagent_type: 'explorer', prompt: 'map the order types' } } },
  { turn_id: '10', event: { type: 'tool', item_id: 's1', name: 'Read', state: 'running', input: { file_path: 'src/orders/api.rs' }, parent_item_id: 'task' } },
  { turn_id: '10', event: { type: 'tool', item_id: 'b2', name: 'Bash', state: 'running', input: { command: 'npm test -- --run orders' } } },
  { turn_id: '11', event: { type: 'text', item_id: 'r', text: 'Reviewing the diff.' } },
  { turn_id: '11', event: { type: 'approval', request_id: 'r1', tool: 'Write', input: { file_path: 'docs/orders.md' } } },
].map((item, index) => ({ sequence: index + 1, ...item }));

const runs = [
  { name: 'desktop-en', width: 1440, height: 900, locale: 'en-US' },
  { name: 'desktop-zh-dark', width: 1440, height: 900, locale: 'zh-CN', dark: true },
  { name: 'pad-en', width: 900, height: 900, locale: 'en-US' },
  { name: 'phone-en', width: 390, height: 844, locale: 'en-US' },
  { name: 'phone-zh-app', width: 390, height: 844, locale: 'zh-CN', native: true },
  { name: 'phone-ms-font200', width: 390, height: 844, locale: 'ms-MY', font: true },
  { name: 'phone-en-dark-font200', width: 390, height: 844, locale: 'en-US', dark: true, font: true },
  { name: 'narrow-ms', width: 320, height: 700, locale: 'ms-MY' },
  { name: 'keyboard-zh', width: 390, height: 360, locale: 'zh-CN' },
];
const failures = [];
try {
  for (const run of runs) {
    const phone = run.width < 768;
    const context = await browser.newContext({ viewport: { width: run.width, height: run.height }, hasTouch: run.width < 1200, isMobile: phone, colorScheme: run.dark ? 'dark' : 'light', locale: run.locale });
    const page = await context.newPage();
    await page.clock.install();
    await page.addInitScript(({ native, font, dark }) => {
      // The App shell marks <html> before the page's scripts run.
      const mark = () => { if (native) document.documentElement.dataset.nativeClient = 'mobile'; };
      if (document.documentElement) mark();
      else new MutationObserver((_, observer) => { if (document.documentElement) { mark(); observer.disconnect(); } }).observe(document, { childList: true });
      addEventListener('DOMContentLoaded', () => {
        if (font) document.documentElement.style.fontSize = '200%';
        if (dark) document.documentElement.classList.add('dark');
      });
    }, run);
    const errors = [], liveReads = [], steers = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/**', async route => {
      const url = new URL(route.request().url()), path = url.pathname, method = route.request().method();
      let data = { items: [], total: 0, page: 1, page_size: 50 };
      if (path === '/api/me') data = { user: { id: '1', name: 'Owner', email: 'owner@example.invalid', is_superadmin: false }, workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions: ['conversations.read', 'conversations.run'] }] };
      else if (path === '/api/setup') data = { required: false };
      else if (path === '/api/profile/1') data = { id: '1', name: 'Owner', email: 'owner@example.invalid', email_verified: false, version: 1 };
      else if (path.endsWith('/preferences')) data = { default_page_size: 20, dictionaries: {} };
      else if (path.endsWith('/workflow-node-catalog')) data = { nodes: [] };
      else if (path.endsWith('/conversations')) data = { items: [{ id: '2', title: 'Release squad', agent_name: 'Builder', kind: 'group', state: 'active', pending: 1 }], total: 1, page: 1, page_size: 50 };
      else if (path.endsWith('/conversations/2')) data = row();
      else if (path.endsWith('/conversations/2/live')) {
        liveReads.push(Date.now());
        const after = Number(url.searchParams.get('after') || 0);
        const items = events.filter(item => item.sequence > after);
        data = { nodes, truncated: false, revision: 'r1', items, next: events.length, has_more: false };
      } else if (path.endsWith('/conversations/2/events')) data = { items: [], next: events.length, has_more: false };
      else if (path.endsWith('/conversations/2/runs')) data = { items: nodes, next: null, has_more: false };
      else if (/\/events\/\d+$/.test(path)) data = { sequence: 3, turn_id: '10', event: { ...events[2].event, output: { text: `${longLine}\n(full output)`, truncated: false, exit_code: 101 } } };
      else if (path.endsWith('/turns/10/steers') && method === 'POST') { steers.push(route.request().postDataJSON()); return route.fulfill({ status: 202, json: { id: '77', state: 'pending' } }); }
      else if (method !== 'GET') data = { ok: true };
      await route.fulfill({ json: data });
    });
    const check = async (condition, message) => { try { assert.ok(await condition(), message); } catch (error) { failures.push(`${run.name}: ${error.message}`); } };
    const noPageScroll = () => page.evaluate(() => document.scrollingElement.scrollWidth <= innerWidth + 1);
    const box = async locator => (await locator.boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    try {
      await page.goto(`${origin}/${run.locale}/workspaces/1/conversations/2`);
      await page.locator('[data-run-status]').waitFor({ timeout: 15000 });
      await page.locator('[data-run-tree]').waitFor();
      await check(noPageScroll, 'no horizontal page scroll in the feed');
      await check(() => page.locator('.conversation-feed').evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'long step output does not widen the feed');
      await check(async () => (await page.locator('[data-run-tree] [data-run-node]').count()) === 3, 'run tree shows its three nodes under the message');
      if (phone) {
        const pill = page.locator('[data-run-pill]');
        await check(async () => (await box(pill)).height >= 44, 'status pill is at least 44px tall');
      } else {
        await page.locator('[data-run-pill]').click();
        await check(async () => (await page.locator('[data-run-chip]').first().getAttribute('data-waiting')) !== null, 'waiting node leads the status bar');
      }
      await page.screenshot({ path: `${shots}/${run.name}-feed.png`, fullPage: false });
      // Running: at most four requests per second, and at least one.
      const start = Date.now(), before = liveReads.length;
      await page.clock.runFor(1000);
      await page.waitForTimeout(200);
      const perSecond = liveReads.length - before;
      await check(() => perSecond >= 1 && perSecond <= 4, `live polls in 1s: ${perSecond}`);
      void start;
      // Open the Builder's thread.
      if (phone) {
        await page.locator('[data-run-pill]').tap();
        await page.locator('[role=dialog] [data-run-chip="turn:10"]').tap();
      } else {
        await page.locator('[data-run-status] [data-run-chip="turn:10"]').click();
      }
      const panel = page.locator('[data-run-thread]');
      await panel.waitFor();
      await check(async () => { const q = new URL(page.url()).searchParams; return q.get('run') === '9' && q.get('node') === 'turn:10'; }, 'thread is in the address');
      const panelBox = await box(panel);
      if (phone) await check(() => panelBox.width >= run.width - 1 && panelBox.height >= run.height - 1, 'phone thread is a full page');
      else await check(() => panelBox.width <= run.width * 0.8 + 1, 'thread drawer is at most 80% wide');
      await check(noPageScroll, 'no horizontal page scroll with the thread open');
      const close = panel.locator('header button').first();
      await check(async () => { const b = await box(close); return b.width >= 44 && b.height >= 44; }, 'close is at least 44px');
      const area = panel.locator('textarea');
      await check(async () => (await box(area)).height >= 44, 'thread input is at least 44px tall');
      await check(async () => { const b = await box(area); return b.y >= 0 && b.y + b.height <= run.height + 1; }, 'thread input is within the viewport');
      await area.fill('also run lint');
      const steerButton = panel.locator('[data-thread-composer] button');
      await check(() => steerButton.isEnabled(), 'steer button is enabled once text is typed');
      await page.waitForTimeout(400);
      const look = await steerButton.evaluate(el => ({ opacity: getComputedStyle(el).opacity, background: getComputedStyle(el).backgroundColor, transition: getComputedStyle(el).transitionProperty, classes: el.className }));
      await check(() => look.opacity === '1', `steer button does not look disabled (${JSON.stringify(look)})`);
      await page.screenshot({ path: `${shots}/${run.name}-thread.png`, fullPage: false });
      // Hidden for ten minutes: no polling; coming back refreshes at once and keeps the draft.
      await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }); document.dispatchEvent(new Event('visibilitychange')); });
      const hiddenFrom = liveReads.length;
      await page.clock.fastForward('10:00');
      await page.waitForTimeout(200);
      await check(() => liveReads.length === hiddenFrom, `no polls while hidden (${liveReads.length - hiddenFrom})`);
      await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => false }); dispatchEvent(new PageTransitionEvent('pageshow')); });
      await page.waitForTimeout(400);
      await check(() => liveReads.length > hiddenFrom, 'pageshow refreshes at once');
      await check(async () => (await area.inputValue()) === 'also run lint', 'steer draft survives the hidden period');
      await check(async () => (await page.locator('[data-run-thread] [data-node-timeline]').count()) === 1, 'no blank thread after resume');
      // Steer.
      await panel.getByRole('button', { name: run.locale === 'zh-CN' ? '插话' : run.locale === 'ms-MY' ? 'Celah' : 'Interject', exact: true }).click();
      await page.waitForTimeout(200);
      await check(() => steers.length === 1 && steers[0].text === 'also run lint', 'steer was posted');
      // Back closes the thread (App back key does the same).
      await page.goBack();
      await page.waitForTimeout(300);
      await check(async () => (await panel.count()) === 0, 'back closes the thread');
      await check(() => !new URL(page.url()).searchParams.has('run'), 'back removes the thread from the address');
      await check(() => !errors.length, `page errors: ${errors.join(' | ')}`);
    } catch (error) {
      failures.push(`${run.name}: ${error.message.split('\n')[0]}`);
      await page.screenshot({ path: `${shots}/${run.name}-error.png` }).catch(() => {});
    }
    await context.close();
  }
} finally {
  await browser.close();
  await server?.httpServer.close();
}
if (failures.length) {
  console.error(failures.join('\n'));
  process.exit(1);
}
console.log(`live execution UI: ${runs.length} layouts passed; screenshots in ${shots}`);
