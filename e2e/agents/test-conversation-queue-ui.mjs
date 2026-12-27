import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const parts = ['Q7', 'Q14', 'Q16', 'Q18', 'Q20'];
const flag = process.argv.indexOf('--part');
const selected = flag < 0 ? parts : [process.argv[flag + 1]];
assert(selected.every(part => parts.includes(part)), '--part accepts ' + parts.join(', '));

const shots = await evidence('conversation-queue');
const site = await servePage(process.env.FERRY_UI_ORIGIN);
const now = Date.now();
const roomPath = '/workspaces/1/conversations/2';
const permissions = ['conversations.read', 'conversations.run', 'conversations.update'];
const card = (id, extra = {}) => ({
  id, client_id: id, state: 'queued', reason: '', position: +id, version: 1,
  editing: false, approval_mode: 'assisted', options_changed: false,
  prompt: 'Queued message ' + id, attachments: [], reply_to: '0', ...extra,
});

async function fixture(browser, options, verify) {
  const { width = 1440, locale = 'en-US', touch = width < 1200 } = options;
  const context = await browser.newContext({ viewport: { width, height: 820 }, locale, hasTouch: touch });
  const queue = {
    enabled: true, limit: 20, paused: false, reason: null, pause_version: 1,
    items: [card('21'), card('22'), card('23')], ...options.queue,
  };
  let state = options.state ?? 'running';
  let rejectDirect = Boolean(options.rejectDirect);
  let refuseSave = Boolean(options.refuseSave);
  let staleResume = options.staleResume;
  let reads = 0;
  const requests = [];
  const claims = new Map();
  const errors = [];
  const turns = () => [{
    id: '10', agent_id: '20', message_id: '10', owner_id: '1', state,
    prompt: 'Original message', attachments: [], decisions: {}, created_at: now, updated_at: now,
  }];
  const node = () => ({
    id: 'turn:10', kind: 'turn', parent: null, root_message_id: '10', turn_id: '10', agent_name: 'Builder',
    state, current: null, waiting: null, steps: 1, started_at: now, updated_at: now, steer: state === 'running',
  });
  const room = () => ({
    id: '2', kind: 'private', title: 'Private queue test', state: 'active', viewer_id: '1', owner_id: '1',
    can_manage: true, version: queue.pause_version, revision_id: '1', members_version: '1', members: [],
    agents: [{ id: '20', name: 'Builder', runtime: 'claude', model: 'sonnet', state: 'active' }],
    config: { name: 'Builder', runtime: 'claude', model: '', cwd: '/workspace' }, binding: null, turns: turns(),
    messages: [{ id: '10', turn_id: '10', sender_name: 'Owner', role: 'user', prompt: 'Original message',
      created_at: now, targets: [], mentions: [], attachments: [] }],
  });
  await context.route('**/api/**', async route => {
    const path = new URL(route.request().url()).pathname;
    const method = route.request().method();
    let json = { items: [], total: 0, page: 1, page_size: 50 };
    if (path === '/api/me') json = { user: { id: '1', name: 'Owner', is_superadmin: false },
      workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions }] };
    else if (path === '/api/setup') json = { required: false };
    else if (path.endsWith('/preferences')) json = { default_page_size: 20, dictionaries: {} };
    else if (path.endsWith(roomPath)) json = room();
    else if (path.endsWith(roomPath + '/changes')) return route.fulfill({
      contentType: 'text/event-stream', body: 'event: changed\ndata: ' + queue.pause_version + '\n\n',
    });
    else if (/\/conversations\/2\/(live|events)$/.test(path)) {
      json = { nodes: [node()], items: [], next: 0, has_more: false, revision: String(queue.pause_version) };
    } else if (path.endsWith(roomPath + '/runs')) json = { items: [node()], next: null, has_more: false };
    else if (path.endsWith(roomPath + '/turns') && method === 'POST') {
      const body = route.request().postDataJSON();
      requests.push({ path: '/turns', method, body });
      if (rejectDirect) {
        rejectDirect = false;
        state = 'running';
        return route.fulfill({ status: 409, headers: { 'x-error-code': 'conversation_busy' }, json: { error: 'Busy' } });
      }
      json = { id: '90' };
    } else if (path.includes(roomPath + '/queue')) {
      const action = path.slice(path.indexOf('/queue') + '/queue'.length);
      if (method === 'GET') { reads++; return route.fulfill({ json: queue }); }
      const body = route.request().postDataJSON();
      requests.push({ path: action, method, body });
      const row = queue.items.find(item => '/' + item.id === action || '/' + item.id + '/editing' === action);
      let extra = {};
      if (action === '/resume') {
        if (staleResume !== undefined) {
          queue.pause_version++;
          queue.paused = staleResume;
          queue.reason = staleResume ? 'stopped' : null;
          staleResume = undefined;
        }
        if (body.pause_version !== queue.pause_version) return route.fulfill({
          status: 409, json: { error: 'The pause version changed.' },
        });
        queue.paused = false;
        queue.reason = null;
        queue.items.shift();
      } else if (action === '/order') {
        assert.deepEqual(body.was, queue.items.map(item => item.id));
        queue.items = body.order.map(id => queue.items.find(item => item.id === id));
      } else if (action === '/merge') {
        assert.deepEqual(body.ids, queue.items.map(item => item.id));
        queue.items = [card(queue.items[0].id, { prompt: queue.items.map(item => item.prompt).join('\n\n') })];
      } else if (action.endsWith('/editing')) {
        assert(row);
        if (row.editing && claims.get(row.id) !== body.token && !body.takeover) {
          return route.fulfill({ status: 409, json: { error: 'Being edited on another device' } });
        }
        row.editing = method !== 'DELETE';
        if (row.editing) {
          claims.set(row.id, body.token);
          extra = { editing: { id: row.id, version: row.version,
            prompt: row.prompt, reply_to: row.reply_to, attachments: [] } };
        } else claims.delete(row.id);
      } else if (method === 'PATCH') {
        assert(row);
        if (body.use_current_options) {
          row.approval_mode = 'yolo';
          // The real server leaves the prior pause reason after adopting current settings.
          row.options_changed = true;
        } else if (refuseSave) {
          refuseSave = false;
          row.editing = true;
          claims.set(row.id, 'other-device');
          queue.pause_version++;
          return route.fulfill({ status: 409, json: { error: 'The editing claim ended.' } });
        } else row.prompt = body.prompt;
        row.version++;
      } else if (method === 'DELETE') {
        queue.items = queue.items.filter(item => item !== row);
      } else if (!action && method === 'POST') {
        const next = card(String(40 + requests.length), body);
        queue.items.push(next);
        extra = { result: { id: next.id, state: 'queued', turn_id: '0' } };
      }
      queue.pause_version++;
      json = { ...queue, ...extra };
    }
    return route.fulfill({ json });
  });
  const open = async () => {
    const page = await context.newPage();
    page.setDefaultTimeout(6000);
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(site.origin + '/' + locale + roomPath, { timeout: 15000 });
    return page;
  };
  try {
    await verify({ page: await open(), open, queue, requests, reads: () => reads });
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
}

const panel = page => page.locator('[data-conversation-queue]');
const rows = page => panel(page).locator('[data-queue-item]');
const input = page => page.locator('textarea').last();
const menu = (page, index = 0) => rows(page).nth(index).getByRole('button').first();
const choose = (page, name) => page.getByRole('menuitem', { name, exact: true }).click();
const paused = { paused: true, reason: 'stopped', items: [card('21', { state: 'paused', reason: 'stopped' }), card('22')] };

async function Q7(browser) {
  await fixture(browser, { queue: { items: [] } }, async ({ page, open, reads }) => {
    await input(page).waitFor();
    for (const prompt of ['Persist one', 'Persist two', 'Persist three']) {
      await input(page).fill(prompt);
      await input(page).press('Enter');
      await panel(page).getByText(prompt, { exact: true }).waitFor();
    }
    const before = reads();
    await page.close();
    const reopened = await open();
    await panel(reopened).getByText('Persist three', { exact: true }).waitFor();
    assert.deepEqual(await rows(reopened).locator('p').evaluateAll(nodes =>
      nodes.filter(node => node.classList.contains('line-clamp-2')).map(node => node.textContent)),
    ['Persist one', 'Persist two', 'Persist three']);
    assert(reads() > before);
  });
}

async function Q14(browser) {
  const locales = ['en-US', 'zh-CN', 'zh-TW', 'ja-JP', 'ko-KR', 'ms-MY'];
  for (const locale of locales) for (const width of [1440, 900, 390, 320]) {
    await fixture(browser, { locale, width, queue: { items: [
      card('21', { prompt: 'A'.repeat(450) }), card('22'), card('23'), card('24'), card('25'), card('26'),
    ] } }, async ({ page }) => {
      await rows(page).first().waitFor();
      if (width < 768) {
        assert.equal(await rows(page).count(), 1);
        await panel(page).locator('header button[aria-expanded="false"]').tap();
      }
      assert.equal(await rows(page).count(), 6);
      const dimensions = await panel(page).evaluate(element => {
        const scroller = element.querySelector('[data-queue-scroll]');
        const target = element.querySelector('[data-queue-item] button');
        return { page: document.documentElement.scrollWidth, viewport: innerWidth,
          scrollWidth: scroller.scrollWidth, width: scroller.clientWidth, height: element.getBoundingClientRect().height,
          target: target.getBoundingClientRect().height, targetWidth: target.getBoundingClientRect().width };
      });
      assert(dimensions.page <= dimensions.viewport);
      assert(dimensions.scrollWidth <= dimensions.width);
      assert(dimensions.height <= 212);
      assert(dimensions.target >= 44 && dimensions.targetWidth >= 44);
      await page.screenshot({ path: join(shots, 'Q14-' + locale + '-' + width + '.png') });
    });
  }
  await fixture(browser, { refuseSave: true }, async ({ page, requests }) => {
    await menu(page, 1).press('Enter');
    await page.getByRole('menuitem', { name: 'Move to first', exact: true }).press('Enter');
    await panel(page).getByRole('status').filter({ hasText: 'Moved to position 1 of 3' }).waitFor();
    assert.equal(await rows(page).first().getAttribute('data-queue-item'), '22');
    await menu(page).press('Enter');
    await page.getByRole('menuitem', { name: 'Edit', exact: true }).press('Enter');
    const editor = panel(page).locator('textarea');
    await editor.fill('Unsaved text on this device');
    await panel(page).getByRole('button', { name: 'Save', exact: true }).click();
    await panel(page).getByRole('alert').filter({ hasText: 'The editing claim ended.' }).waitFor();
    assert.equal(await editor.inputValue(), 'Unsaved text on this device');
    await page.reload();
    await menu(page).click();
    await choose(page, 'Take over');
    assert.equal(await editor.inputValue(), 'Unsaved text on this device');
    assert(requests.some(request => request.path.endsWith('/editing') && request.body.takeover));
    const release = page.waitForResponse(response => response.request().method() === 'DELETE' && response.url().endsWith('/editing'));
    await panel(page).getByRole('button', { name: 'Close editor' }).click();
    await release;
    assert(requests.some(request => request.method === 'DELETE' && request.path.endsWith('/editing')));
  });
  await fixture(browser, {}, async ({ page }) => {
    await rows(page).first().locator('[draggable="true"]').dragTo(rows(page).nth(2));
    await panel(page).getByRole('status').filter({ hasText: 'Moved to position 3 of 3' }).waitFor();
    assert.equal(await rows(page).last().getAttribute('data-queue-item'), '21');
    await panel(page).getByRole('button', { name: 'Send all', exact: true }).click();
    await rows(page).first().getByText(/Queued message 22.*Queued message 23.*Queued message 21/s).waitFor();
    assert.equal(await rows(page).count(), 1);
    await menu(page).click();
    await choose(page, 'Delete');
    await rows(page).first().waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Undo', exact: true }).click();
    assert.match(await input(page).inputValue(), /Queued message 22.*Queued message 23.*Queued message 21/s);
  });
  await fixture(browser, { width: 390 }, async ({ page, requests }) => {
    await rows(page).first().waitFor();
    await input(page).fill('Touch selection');
    const send = page.getByRole('button', { name: 'Queue', exact: true });
    await send.dispatchEvent('pointerdown', { pointerType: 'touch', clientX: 20, clientY: 20 });
    await page.getByRole('menuitem', { name: 'Queue', exact: true }).waitFor();
    assert.equal(requests.length, 0);
    await choose(page, 'Queue');
    await panel(page).locator('header button[aria-expanded="false"]').tap();
    await panel(page).getByText('Touch selection').waitFor();
  });
}

async function Q16(browser) {
  const mismatched = card('21', { state: 'paused', options_changed: true, reason: 'conversations.optionsChanged' });
  await fixture(browser, { state: 'completed', queue: { ...paused, reason: mismatched.reason,
    items: [mismatched, card('22')] } }, async ({ page, requests }) => {
    await panel(page).getByRole('button', { name: 'Resume' }).waitFor();
    assert(await panel(page).getByRole('button', { name: 'Resume' }).isDisabled());
    assert(await panel(page).getByRole('button', { name: 'Send all' }).isDisabled());
    await menu(page).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Steer' }).getAttribute('aria-disabled'), 'true');
    await choose(page, 'Use current settings');
    await rows(page).first().getByText('YOLO (unsafe)', { exact: false }).waitFor();
    await panel(page).getByRole('button', { name: 'Resume' }).click();
    assert.deepEqual(requests.map(request => request.path), ['/21', '/resume']);
    assert.equal(requests[0].body.use_current_options, true);
    assert.equal(requests[1].body.pause_version, 2);
  });
}

async function Q18(browser) {
  const scenarios = [
    { queue: paused, endpoint: '/turns' },
    { queue: { paused: true, reason: 'conversations.queueLastTurnFailed' }, endpoint: '/turns' },
    { queue: { items: [card('21', { state: 'paused' })], paused: true }, endpoint: '/turns' },
    { queue: { items: [card('21', { editing: true })] }, alert: 'Being edited on another device' },
    { queue: { reason: 'conversations.queueWorktreeBusy' }, alert: 'Sends when the worktree operation finishes' },
    { queue: { items: [card('21', { state: 'steering' })] }, alert: 'Delivering a steer' },
    { queue: { items: [] }, rejectDirect: true, endpoint: '' },
  ];
  for (const scenario of scenarios) await fixture(browser, { ...scenario, state: 'completed' },
    async ({ page, requests }) => {
      await input(page).fill('New human message');
      if (scenario.alert) {
        await input(page).press('Enter');
        await page.getByRole('alert').filter({ hasText: scenario.alert }).waitFor();
        assert.equal(requests.length, 0);
        assert.equal(await input(page).inputValue(), 'New human message');
      } else {
        const sent = page.waitForResponse(response => response.request().method() === 'POST' &&
          response.url().endsWith(scenario.rejectDirect ? '/queue' : '/turns') && response.ok());
        await input(page).press('Enter');
        await sent;
        assert.equal(requests.at(-1).path, scenario.endpoint);
        if (scenario.rejectDirect) assert.equal(requests[0].body.client_id, requests[1].body.client_id);
      }
    });
}

async function Q20(browser) {
  for (const stillPaused of [true, false]) await fixture(browser, { queue: paused, staleResume: stillPaused }, async ({ page, queue, requests, reads }) => {
    const resume = panel(page).getByRole('button', { name: 'Resume' });
    await resume.waitFor();
    const old = queue.pause_version;
    const before = reads();
    const reread = page.waitForResponse(response => response.url().endsWith('/queue') && response.request().method() === 'GET');
    await resume.click();
    await reread;
    assert.equal(requests[0].body.pause_version, old);
    assert(reads() > before);
    if (stillPaused) await panel(page).getByRole('alert').filter({ hasText: 'The pause version changed.' }).waitFor();
    else {
      await resume.waitFor({ state: 'hidden' });
      assert.equal(await panel(page).getByRole('alert').count(), 0);
    }
  });
}

let browser;
try {
  browser = await launchBrowser();
  const tests = { Q7, Q14, Q16, Q18, Q20 };
  for (const part of selected) {
    await tests[part](browser);
    console.log(part + ' passed');
  }
} finally {
  await browser?.close();
  await site.close();
}
