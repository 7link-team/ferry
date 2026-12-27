/** The badge of everything that waits for a person: its count, its list and the jump to each item, with stubbed answers. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const output = await evidence('conversation-inbox');
const { origin, close } = await servePage();
const browser = await launchBrowser();
const permissions = ['conversations.read', 'conversations.run', 'conversations.create', 'conversations.update', 'collaboration.read'];
const envelope = items => ({ items, total: items.length, page: 1, page_size: 20 });
const now = Date.now();
const room = {
  id: '2', kind: 'private', viewer_id: '1', owner_id: '1', can_manage: true, title: 'Release work', state: 'active', members: [], agents: [],
  config: { name: 'Writer', runtime: 'codex', model: 'stand-in', cwd: '' }, agent_id: '4', version: 1, members_version: '1', revision_id: '1', binding: null, has_earlier: false,
  messages: [...Array(12)].map((_, n) => ({ id: String(100 + n), role: 'user', owner_id: '1', sender_name: 'Owner', prompt: `Message ${n}\n\n${'Some more text. '.repeat(20)}`, attachments: [], targets: [], mentions: [], created_at: now - 90000 + n * 1000, version: 1, turn_id: null })),
  turns: [], action_cards: [], reminders: [{ id: '5', title: 'Check the release notes', state: 'due', due_at: now, triggered_at: now, version: 1 }],
};
const inbox = { truncated: false, items: [
  { kind: 'reminder', reminder_id: '5', title: 'Check the release notes', conversation_id: '2', conversation_title: 'Release work', turn_id: '0', request_id: '' },
  { kind: 'question', input: { question: 'Which version should I publish?' }, conversation_id: '3', conversation_title: 'A conversation with a rather long title that has to wrap', turn_id: '9', request_id: 'q' },
] };
try {
  for (const width of [1440, 900, 390]) for (const locale of ['en-US', 'ms-MY']) {
    const page = await browser.newPage({ viewport: { width, height: 800 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/**', async route => {
      const path = new URL(route.request().url()).pathname;
      let value = envelope([]);
      if (path === '/api/me') value = { user: { id: '1', name: 'Owner', email: 'owner@example.invalid', is_superadmin: false }, workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions }] };
      else if (path === '/api/setup') value = { required: false };
      else if (path.endsWith('/preferences')) value = { default_page_size: 20, dictionaries: {} };
      else if (path === '/api/workspaces/1/inbox') value = inbox;
      else if (path === '/api/workspaces/1/conversations') value = envelope([room]);
      else if (path.endsWith('/conversations/2')) value = room;
      else if (path.endsWith('/live')) value = { items: [], next: 0, has_more: false, nodes: [], revision: '1' };
      else if (path.endsWith('/events')) value = { items: [], next: 0, has_more: false };
      else if (path.endsWith('/queue')) value = { enabled: true, limit: 20, paused: false, reason: null, pause_version: 1, items: [] };
      if (path.endsWith('/changes')) return route.fulfill({ contentType: 'text/event-stream', body: 'event: changed\ndata: 1\n\n' });
      await route.fulfill({ json: value });
    });
    await page.goto(`${origin}/${locale}/workspaces/1/conversations`);
    const badge = page.locator('[data-inbox-badge]').locator('visible=true').first();
    await badge.waitFor({ timeout: 15000 });
    assert.equal(await badge.innerText(), '2');
    const box = await badge.locator('..').boundingBox();
    assert(box.width >= 44 && box.height >= 44, `badge target is ${box.width} × ${box.height}`);
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'horizontal page scroll');
    // The words of the menu stay in line with the badge, on a pointer's low entries and on 44 px touch ones.
    const middles = await page.locator('nav[data-header-menu] a, nav[data-header-menu] [data-inbox-badge]').evaluateAll(nodes => nodes.filter(node => node.getClientRects().length).map(node => {
      const range = document.createRange(); range.selectNodeContents(node);
      const box = range.getBoundingClientRect(); return box.top + box.height / 2;
    }));
    for (const middle of middles) assert(Math.abs(middle - middles[0]) <= 1.5, `menu entries are not in line: ${middles}`);
    await page.screenshot({ path: join(output, `${width}-${locale}-badge.png`) });
    await badge.click();
    const items = page.locator('[data-inbox-item]');
    assert.equal(await items.count(), 2);
    await page.screenshot({ path: join(output, `${width}-${locale}-list.png`) });
    await items.first().click();
    const target = page.locator('[data-inbox-target="reminder:5"]');
    await target.waitFor({ timeout: 10000 });
    await page.waitForFunction(() => document.activeElement?.matches('[data-inbox-target="reminder:5"]'), undefined, { timeout: 10000 });
    await page.waitForFunction(() => !new URL(location.href).searchParams.has('inbox'), undefined, { timeout: 5000 });
    await page.screenshot({ path: join(output, `${width}-${locale}-target.png`) });
    assert.deepEqual(errors, []);
    await page.close();
    console.log(`PASS ${width}px ${locale}`);
  }
} finally {
  await browser.close();
  await close();
}
