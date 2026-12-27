import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';
import { wait } from '../lib/conversation-stream.mjs';

const locale = JSON.parse(await readFile(new URL('../../src/shared/i18n/locales/conversations.json', import.meta.url), 'utf8'));
const label = key => locale[key][0];
const permissions = ['conversations.read', 'conversations.create', 'conversations.run', 'hosts.terminal', 'ai-agents.read', 'ai-agents.use'];
const list = '/workspaces/1/conversations';
const direct = `${list}/terminal/2`;
const resource = '/workspaces/1/terminal-conversations';
const title = 'Terminal layout fixture';

async function fixture(browser, origin, width, options, test) {
  const context = await browser.newContext({ viewport: { width, height: 820 }, locale: 'en-US', hasTouch: width < 1200 });
  let detail = { id: '2', generation: 1, title, agent_id: '20', agent_name: 'Fixture Agent',
    cwd: `C:/fixture/${'long-path'.repeat(50)}`, phase: 'running', record_state: 'reading', ...options.detail };
  const requests = [];
  const created = [];
  const stopped = [];
  let socketCount = 0;
  let writer = null;
  let occupied = options.occupied;
  const page = await context.newPage();
  try {
    await context.route('**/api/**', async route => {
      const url = new URL(route.request().url());
      const path = url.pathname.slice('/api'.length);
      const method = route.request().method();
      const envelope = items => ({ items, total: items.length, page: 1, page_size: 50 });
      let json = envelope([]);
      if (path === '/me') json = { user: { id: '1', name: 'Owner', is_superadmin: false },
        workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions }] };
      else if (path === '/setup') json = { required: false };
      else if (path.endsWith('/preferences')) json = { default_page_size: 20, dictionaries: {} };
      else if (path === `${resource}/capability`) json = { terminal_v1: !options.disabled,
        ...(url.searchParams.has('agent_id') ? { host: { id: '40', name: 'Fixture host' } } : {}) };
      else if (path === list && url.searchParams.get('terminal_v') === '1') json = envelope([
        { id: '2', kind: 'terminal', title, state: 'active', updated_at: Date.now(), unread: 0, pending: 0 },
      ]);
      else if (path === `${resource}/2`) {
        if (options.offline) return route.fulfill({ status: 503, json: { error: 'Offline' } });
        json = detail;
      } else if (path === `${resource}/2/messages`) json = envelope(detail.record_state === 'waiting' ? [] :
        Array.from({ length: 65 }, (_, index) => ({ role: index % 2 ? 'assistant' : 'user',
          body: `Record line ${index + 1}`, line_offset: index, block_no: 0, created_at: Date.UTC(2026, 11, 27, 9, index) })));
      else if (path === `${resource}/2/stops` && method === 'POST') {
        stopped.push(route.request().postDataJSON());
        detail = { ...detail, phase: 'ended', record_state: 'complete' };
        return route.fulfill({ status: 202, json: {} });
      } else if (path === resource && method === 'POST') {
        created.push(route.request().postDataJSON());
        return route.fulfill({ status: 202, json: { id: '2' } });
      } else if (path.endsWith('/ai-agents')) json = envelope([
        { id: '20', name: 'Fixture Agent', runtime: 'claude', revision_id: '9007199254740993' },
        { id: '21', name: 'Other Agent', runtime: 'claude', revision_id: '11' },
      ]);
      await route.fulfill({ json });
    });
    await context.routeWebSocket('**/api/workspaces/1/terminal-conversations/2/stream*', ws => {
      socketCount++;
      const send = (type, fields = {}) => ws.send(JSON.stringify({ type, generation: 1, ...fields }));
      ws.onMessage(text => {
        const frame = JSON.parse(text.toString());
        requests.push(frame);
        if (frame.type === 'subscribe' && detail.phase === 'running') {
          send('writer_state', { epoch: null, occupied: !!occupied });
          send('snapshot', { seq: 1, part: 0, parts: 2, bytes: [120, 0, 30, 0] });
          send('snapshot', { seq: 1, part: 1, parts: 2, bytes: [...Buffer.from('Terminal fixture')] });
        }
        if (frame.type === 'acquire') { writer = occupied ? null : 1; send('writer_state', { epoch: writer, occupied: !!occupied }); }
        if (frame.type === 'release') { writer = null; send('writer_state', { epoch: writer }); }
        if (frame.type === 'input' || frame.type === 'resize') send('input_result', { epoch: writer, seq: frame.seq, status: 'applied' });
      });
      send('state', { phase: detail.phase });
    });
    await test({ page, requests, stopped, created, socketCount: () => socketCount, releaseOccupant: () => { occupied = false; } });
  } finally {
    await context.close();
  }
}

const button = (scope, key) => scope.getByRole('button', { name: label(key), exact: true });
const room = page => page.locator('[data-terminal-conversation]');
async function noOverflow(page) {
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'whole page scrolls sideways');
}

const shots = await evidence('terminal-conversation');
const site = await servePage(process.env.FERRY_UI_ORIGIN);
const browser = await launchBrowser();
try {
  for (const width of [1440, 900, 390, 320]) {
    await fixture(browser, site.origin, width, { occupied: true }, async ({ page, requests, socketCount, stopped, releaseOccupant }) => {
      await page.goto(`${site.origin}/en-US${direct}`);
      const view = room(page);
      await view.getByRole('heading', { name: title }).waitFor();
      const toggle = view.getByRole('group', { name: label('terminalSwitch') });
      const chat = button(toggle, 'terminalChat');
      const terminal = button(toggle, 'terminalView');
      assert.equal(await (width >= 1200 ? terminal : chat).getAttribute('aria-pressed'), 'true');
      await chat.click();
      await view.getByText('Record line 65', { exact: true }).waitFor({ state: 'attached' });
      await view.locator('.conversation-feed').evaluate(node => { node.scrollTop = 450; });
      const place = await view.locator('.conversation-feed').evaluate(node => node.scrollTop);
      assert(place > 0);
      const more = button(view, 'conversationActions');
      const menuItem = key => page.getByRole('menuitem', { name: new RegExp('^' + label(key)) });
      await more.click();
      await page.getByText(label('terminalDirectory'), { exact: true }).waitFor();
      await noOverflow(page);
      await page.keyboard.press('Escape');
      await page.screenshot({ path: join(shots, `chat-${width}.png`) });
      await terminal.click();
      await view.getByText(label('terminalAnotherWindow'), { exact: true }).waitFor();
      assert.equal(requests.filter(frame => frame.type === 'acquire').length, 0);
      if (width < 768) assert((await view.getByRole('region', { name: new RegExp('^' + label('terminalScroll')) }).boundingBox()).y <= 110);
      const take = button(view, 'terminalTake');
      await take.click();
      await view.getByText(label('terminalAnotherWindow'), { exact: true }).waitFor();
      releaseOccupant();
      await take.click();
      await more.click();
      await menuItem('terminalRelease').waitFor();
      await page.keyboard.press('Escape');
      await chat.click();
      assert.equal(await view.locator('.conversation-feed').evaluate(node => node.scrollTop), place);
      await terminal.click();
      assert.equal(socketCount(), 1);
      assert.equal(requests.filter(frame => frame.type === 'acquire').length, 2);
      for (const target of [chat, terminal, more]) {
        const bounds = await target.boundingBox();
        assert(bounds && bounds.width >= 44 && bounds.height >= 44, 'touch target is below 44 px');
      }
      if (width < 768) assert((await view.getByRole('region', { name: new RegExp('^' + label('terminalScroll')) }).boundingBox()).y <= 110);
      await more.click();
      await menuItem('terminalFocus').click();
      await page.waitForFunction(() => document.activeElement?.classList.contains('xterm-helper-textarea'));
      await page.keyboard.press('Shift+Escape');
      assert(await more.evaluate(node => node === document.activeElement && node.matches(':focus-visible')));
      await noOverflow(page);
      await page.screenshot({ path: join(shots, `terminal-${width}.png`) });
      await more.click();
      await menuItem('terminalRelease').click();
      await more.click();
      await menuItem('terminalEnd').click();
      const confirmation = page.getByRole('alertdialog');
      await confirmation.getByText(label('terminalEndConfirm')).waitFor();
      await button(confirmation, 'terminalEnd').click();
      await view.getByText(label('terminalEnded'), { exact: true }).waitFor();
      assert.deepEqual(stopped, [{ generation: 1, confirmed: true }]);
    });
  }
  for (const [key, options] of [
    ['terminalLoading', { detail: { phase: 'starting' } }],
    ['terminalWaiting', { detail: { record_state: 'waiting' } }],
    ['terminalUnknown', { detail: { phase: 'unknown' } }],
    ['terminalBlocked', { detail: { record_state: 'blocked' } }],
    ['terminalOffline', { offline: true }],
  ]) {
    await fixture(browser, site.origin, 320, options, async ({ page }) => {
      await page.goto(`${site.origin}/en-US${direct}`);
      await room(page).getByText(label(key), { exact: true }).first().waitFor();
      await noOverflow(page);
      await page.screenshot({ path: join(shots, `${key}-320.png`) });
    });
  }
  await fixture(browser, site.origin, 390, {}, async ({ page, created, requests }) => {
    await page.goto(`${site.origin}/en-US${list}`);
    await page.locator('[data-mobile-conversation-list]').getByRole('link', { name: new RegExp(title) }).waitFor();
    await page.screenshot({ path: join(shots, 'list-390.png') });
    await button(page, 'newConversation').click();
    const dialog = page.getByRole('dialog');
    await button(dialog, 'terminalView').click();
    const choose = async (field, name) => {
      await dialog.getByRole('combobox', { name: label(field) }).fill(name);
    };
    await choose('terminalAgent', 'Fixture Agent');
    await choose('terminalHost', 'Fixture host');
    await dialog.getByLabel(label('terminalDirectory')).fill('C:/first');
    await choose('terminalAgent', '21');
    assert.equal(await dialog.getByLabel(label('terminalDirectory')).inputValue(), '');
    assert.equal(await dialog.getByLabel(label('terminalDirectory')).isDisabled(), true);
    await dialog.getByRole('combobox', { name: label('terminalHost') }).fill('not a host');
    assert.equal(await dialog.getByLabel(label('terminalDirectory')).isDisabled(), true);
    await choose('terminalHost', 'Fixture host');
    await dialog.getByLabel(label('terminalDirectory')).fill('C:/next');
    await dialog.getByLabel(label('terminalTitle')).fill(title);
    await button(dialog, 'terminalCreate').click();
    await page.waitForURL(`**${direct}`);
    assert.equal(created.length, 1);
    assert.deepEqual({ ...created[0], request_id: undefined }, { request_id: undefined,
      host_id: '40', agent_id: '21', revision_id: '11', cwd: 'C:/next', title });
    const view = room(page);
    await button(view, 'terminalView').click();
    await wait('fresh terminal snapshot ACK', () => requests.some(frame => frame.type === 'ack'));
    await view.locator('.xterm').click();
    await page.keyboard.type('k');
    await wait('first key after touch acquisition', () => requests.some(frame => frame.type === 'input' && frame.text === 'k'));
  });
  await fixture(browser, site.origin, 390, { disabled: true }, async ({ page, socketCount }) => {
    await page.goto(`${site.origin}/en-US${direct}`);
    await page.getByText(label('terminalUnavailable'), { exact: true }).waitFor();
    assert.equal(await room(page).count(), 0);
    assert.equal(socketCount(), 0);
  });
  console.log('Terminal conversation widths, states, creation and writer controls passed');
} finally {
  await browser.close();
  await site.close();
}
