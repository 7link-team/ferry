/** The built conversation list displays persisted work separately from approvals and unread messages. */
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const listPath = '/api/workspaces/1/conversations';
const webPath = '/en-US/workspaces/1/conversations';
const update = Date.parse('2025-04-10T09:30:00Z');
const items = [
  { id: '1', title: 'Open discussion', kind: 'private', state: 'active', updated_at: update + 90_000 },
  { id: '2', title: 'Review the build', kind: 'group', state: 'active', updated_at: update + 60_000,
    last_message: { text: 'Build logs are ready', sender_name: 'Owner', role: 'user', created_at: update },
    work_status: 'running', unread: 3, pending: 2 },
  { id: '3', title: 'Update fixtures', kind: 'private', state: 'active', updated_at: update, work_status: 'queued' },
  { id: '4', title: 'Reconnect the Runner', kind: 'private', state: 'active', updated_at: update, work_status: 'waiting' },
  { id: '5', title: 'Stop the check', kind: 'private', state: 'active', updated_at: update, work_status: 'stopping' },
  { id: '6', title: 'Earlier check', kind: 'private', state: 'archived', updated_at: update, unread: 1 },
  { id: '7', title: 'Continue the relay', kind: 'group', state: 'active', updated_at: update, work_status: 'held' },
];
const sample = { items, total: items.length, page: 1, page_size: 50 };
const detail = {
  ...items[0], viewer_id: '1', owner_id: '1', can_manage: true, version: 1, revision_id: '1',
  members_version: '1', members: [{ id: '1', name: 'Owner' }], agents: [], messages: [], turns: [],
  config: { name: 'Build assistant', runtime: 'codex', model: '', cwd: '.' },
  binding: { execution_user: 'user', canonical_directory: '.' },
};
const output = await evidence('conversation-list-status-ui');
await writeFile(join(output, 'list-response.json'), JSON.stringify(sample, null, 2));
const web = await servePage(process.env.FERRY_UI_ORIGIN);
let browser;
try {
  browser = await launchBrowser();
  for (const width of [1440, 900, 390, 320]) {
    const context = await browser.newContext({
      locale: 'en-US', viewport: { width, height: 900 }, isMobile: width < 768, hasTouch: width < 768,
    });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    try {
      page.setDefaultTimeout(10_000);
      let settled = false;
      await page.route('**/api/**', async route => {
        const { pathname } = new URL(route.request().url());
        if (route.request().headers().accept === 'text/event-stream') {
          return route.fulfill({ status: 204 });
        }
        let body = { items: [], total: 0, page: 1, page_size: 50 };
        if (pathname === '/api/me') {
          body = {
            user: { id: '1', name: 'Owner', email: 'owner@example.invalid', is_superadmin: false },
            workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions: ['conversations.read'] }],
          };
        } else if (pathname === '/api/setup') {
          body = { required: false };
        } else if (pathname === listPath) {
          body = structuredClone(sample);
          if (settled) {
            delete body.items[1].work_status;
            body.items[2].work_status = 'running';
          }
        } else if (pathname === listPath + '/1') {
          body = detail;
        } else if (pathname.endsWith('/events')) {
          body = { items: [], next: 0, has_more: false };
        } else if (pathname.endsWith('/preferences')) {
          body = { default_page_size: 20, dictionaries: {} };
        }
        await route.fulfill({ json: body });
      });
      await page.goto(web.origin + webPath);
      if (width < 768) await page.locator('[data-mobile-conversation-list]').waitFor();
      const expectedRoute = web.origin + webPath + (width < 768 ? '' : '/1');
      await page.waitForURL(expectedRoute);
      const list = page.getByRole('navigation', { name: 'Conversation list' });
      const room = title => list.getByRole('link', { name: new RegExp(title) });
      const status = title => room(title).locator('[data-conversation-work-status]');
      const group = room('Review the build');
      await status('Review the build').waitFor();
      assert.equal(await status('Review the build').textContent(), 'Running');
      assert.equal(await status('Update fixtures').textContent(), 'Queued');
      assert.equal(await status('Reconnect the Runner').textContent(), 'Waiting');
      assert.equal(await status('Stop the check').textContent(), 'Stopping');
      assert.equal(await status('Continue the relay').textContent(), 'Waiting to continue');
      assert.equal(await status('Open discussion').count(), 0, 'Older list responses may omit work status');
      assert.equal(await status('Earlier check').count(), 0, 'Archive state is separate from work');
      assert.equal(await group.locator('[data-pending-badge]').textContent(), '2');
      assert.equal(await group.locator('[aria-label="Unread 3"]').textContent(), '3');
      assert.equal(await group.getByText('Owner: Build logs are ready').count(), 1);
      assert.equal(await group.locator('time').getAttribute('datetime'), new Date(update).toISOString());
      assert.equal(await room('Update fixtures').locator('time').getAttribute('datetime'), new Date(update).toISOString());
      assert.equal(page.url(), expectedRoute);
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'no page overflow');
      await page.screenshot({ path: join(output, width + '-working.png'), fullPage: true });
      settled = true;
      await status('Review the build').waitFor({ state: 'detached' });
      await room('Update fixtures').locator('[data-conversation-work-status="running"]').waitFor();
      assert.equal(await group.locator('[data-pending-badge]').textContent(), '2', 'Completed execution can still need approval');
      assert.equal(await group.locator('[aria-label="Unread 3"]').textContent(), '3');
      assert.equal(page.url(), expectedRoute);
      assert.deepEqual(errors, []);
      await page.screenshot({ path: join(output, width + '-updated.png'), fullPage: true });
      console.log('PASS ' + width + 'px: work states, update via list poll, approvals, unread, timestamps, and layout');
    } catch (error) {
      if (errors.length) console.error(errors.join('\n'));
      await page.screenshot({ path: join(output, width + '-failure.png'), fullPage: true });
      throw error;
    } finally {
      await context.close();
    }
  }
} finally {
  await browser?.close();
  await web.close();
}
