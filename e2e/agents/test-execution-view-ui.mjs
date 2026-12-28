/** Browser acceptance with a stubbed API and real conversation UI.
 * Run with npm run e2e -- test-execution-view-ui -- --part V2|V3|V5|V7.
 * FERRY_UI_ORIGIN may point to an existing instance of the web interface.
 */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const key = process.argv.indexOf('--part');
const selected = key < 0 ? undefined : process.argv[key + 1];
const parts = ['V2', 'V3', 'V5', 'V7'];
if (key >= 0 && !parts.includes(selected)) throw new Error('--part must be V2, V3, V5 or V7');
const shots = await evidence('execution-view');
const site = await servePage(process.env.FERRY_UI_ORIGIN);
const now = Date.now();
const permissions = ['conversations.read', 'conversations.run'];
const questions = ['Which region?', 'Which tier?'].map(question => ({
  question, header: question, options: [{ label: 'First', description: 'First choice' }, { label: 'Second', description: 'Second choice' }],
}));
const pending = (tool, input) => ({ tool, input, decision: null, dispatching: false, sent: false });
const tool = (item_id, name, state, input, extra) => ({ type: 'tool', item_id, name, state, input, ...extra });
const command = (id, state = 'finished', extra) => tool(id, 'Bash', state, { command: 'echo ' + id, workdir: '/workspace' }, extra);
const reply = { id: '11', role: 'assistant', sender_name: 'Builder', turn_id: '10', prompt: 'Final answer', created_at: now };
const user = { id: '9', role: 'user', sender_name: 'Owner', prompt: 'Check the release', created_at: now - 1000 };
const run = { id: 'turn:10', kind: 'turn', parent: null, root_message_id: '9', turn_id: '10', agent_name: 'Builder',
  state: 'running', current: null, waiting: null, steps: 1, started_at: now, updated_at: now, steer: true };
const read = tool('read', 'Read', 'finished', { file_path: 'release.md' });
const task = tool('child', 'Agent', 'running', { subagent_type: 'explorer', prompt: 'Inspect the release' });
const nested = tool('nested', 'Agent', 'running', { subagent_type: 'reviewer', prompt: 'Review the notes' }, { parent_item_id: 'child' });
const approval = { type: 'approval', request_id: 'allow', tool: 'Write', input: { file_path: 'release.md' } };
const question = { type: 'approval', request_id: 'ask', tool: 'ferry_ask_user', input: { questions } };
const normal = [
  { type: 'text', item_id: 'before', text: 'Starting the checks' },
  read, tool('thought', 'thinking', 'finished', {}, { output: { text: 'Review plan\n\nCheck all inputs', truncated: false } }),
  tool('mcp', 'mcp__docs__read', 'running', { path: 'release.md' }),
  tool('dynamic', 'dynamic/docs/lookup', 'running', { query: 'Release notes' }),
  tool('web-search', 'WebSearch', 'running', { query: 'release notes' }),
  tool('plan', 'plan', 'finished', null, { output: { text: '1. Review the changes\n2. Run the checks', truncated: false } }),
  tool('edit', 'fileChange', 'finished', [{ path: 'release.md', kind: { type: 'update' } }], {
    output: { text: '', truncated: false, diff: '--- a/release.md\n+++ b/release.md\n@@ -1 +1 @@\n-Draft\n+Release notes' },
  }),
  command('older'), command('latest', 'finished', { duration_ms: 1500, output: { text: 'preview output', truncated: true, exit_code: 0 } }),
  approval, question, task, nested,
  tool('inside', 'Read', 'running', { file_path: 'nested.md' }, { parent_item_id: 'nested' }),
  tool('bg', 'Bash', 'finished', { command: 'echo background', run_in_background: true }),
];

async function fixture(browser, options, test) {
  const { width = 1440, locale = 'en-US', font = 100, kind = 'group', bodies = normal } = options;
  const context = await browser.newContext({ viewport: { width, height: 820 }, locale, hasTouch: width < 1200, reducedMotion: 'reduce' });
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(2500);
    await page.addInitScript(size => addEventListener('DOMContentLoaded', () => {
      document.documentElement.style.fontSize = size + '%';
    }), font);
    let state = 'running';
    let viewer = '1';
    let revision = 1;
    let fullReads = 0;
    let decisions = { allow: pending('Write', approval.input), ask: pending('ferry_ask_user', question.input) };
    const events = [];
    const append = entries => entries.forEach(event => events.push({
      sequence: events.length + 1, turn_id: '10', created_at: now + events.length, event,
    }));
    append(bodies);
    const room = () => ({
      id: '2', title: 'Release review', kind, state: 'active', viewer_id: viewer, owner_id: '1', can_manage: true,
      members: [{ id: '1', name: 'Owner' }, { id: '2', name: 'Reader' }],
      agents: [{ id: 'a1', name: 'Builder', runtime: 'claude', model: 'sonnet', state: 'active' }],
      // A private message and the turn it starts share their id.
      messages: [{ ...user, id: kind === 'private' ? '10' : user.id, attachments: [], mentions: [], targets: ['a1'] },
        ...(state === 'running' || state === 'stopping' ? [] : [{ ...reply, attachments: [], agent_id: 'a1', reply_to: '9' }])],
      turns: [{ id: '10', owner_id: '1', agent_id: 'a1', message_id: '9', state, prompt: user.prompt,
        attachments: [], decisions, created_at: now, updated_at: now, error: state === 'failed' ? 'Release check failed' : '',
        usage: state === 'running' ? null : { input_tokens: 12, output_tokens: 5 } }],
      version: revision, revision_id: String(revision), members_version: '1',
      config: { name: 'Builder', runtime: 'claude', model: '', cwd: '/workspace' }, binding: null,
    });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/**', async route => {
      const url = new URL(route.request().url());
      const { pathname: path } = url;
      let json = { items: [], total: 0, page: 1, page_size: 50 };
      if (path === '/api/me') json = { user: { id: viewer, name: 'Owner', is_superadmin: false },
        workspaces: [{ id: '1', name: 'Demo', slug: 'demo', role_name: 'Owner', permissions }] };
      else if (path === '/api/setup') json = { required: false };
      else if (path.endsWith('/preferences')) json = { default_page_size: 20, dictionaries: {} };
      else if (path.endsWith('/conversations/2')) json = room();
      else if (path.endsWith('/changes')) return route.fulfill({ contentType: 'text/event-stream', body: '' });
      else if (/\/conversations\/2\/(live|events)$/.test(path)) {
        const after = Number(url.searchParams.get('after'));
        json = { nodes: [{ ...run, state, root_message_id: kind === 'private' ? '10' : '9' }],
          items: events.filter(event => event.sequence > after), next: events.length, has_more: false, revision: String(revision) };
      } else if (path.endsWith('/runs')) json = { items: [{ ...run, state, root_message_id: kind === 'private' ? '10' : '9' }], next: null, has_more: false };
      else if (/\/events\/\d+$/.test(path)) {
        fullReads++;
        json = { event: { output: { text: 'full output', truncated: false, exit_code: 0 } } };
      } else if (path.endsWith('/decisions')) {
        decisions = { ...decisions, allow: { ...decisions.allow, decision: true, sent: true } };
        revision++;
        json = { ok: true };
      } else if (path.endsWith('/cancellations')) {
        state = 'stopping';
        revision++;
        json = { ok: true };
      }
      return route.fulfill({ json });
    });
    await page.goto(`${site.origin}/${locale}/workspaces/1/conversations/2`, { timeout: 8000 });
    const timeline = page.locator('.conversation-feed [data-node-timeline]').first();
    await timeline.waitFor();
    const refresh = () => page.evaluate(() => dispatchEvent(new PageTransitionEvent('pageshow')));
    const update = async (additional, next = state) => { append(additional); state = next; revision++; await refresh(); };
    await test({ page, timeline, update, fullReads: () => fullReads, switchUser: () => { viewer = '2'; revision++; } });
    assert.deepEqual(errors, []);
  } finally {
    await context.close();
  }
}

const visible = locator => locator.waitFor({ state: 'visible' });
const step = (root, id) => root.locator(`[data-execution-step="${id}"]`);
const group = root => root.locator('[data-execution-group] > button').first();
const panel = page => page.locator('[data-run-thread]');
const noHorizontalScroll = page => page.evaluate(() => document.scrollingElement.scrollWidth <= innerWidth + 1);
const screenshot = (page, label) => page.screenshot({ path: join(shots, label + '.png'), timeout: 3000 });

async function v2(browser) {
  for (const kind of ['private', 'group']) for (const width of [1440, 900, 390]) {
    await fixture(browser, { kind, width }, async ({ page, timeline, update, fullReads }) => {
      const latest = step(timeline, 't:latest');
      await visible(latest);
      await visible(timeline.getByText('Starting the checks'));
      await visible(page.locator('.conversation-feed [data-pending-decision]'));
      const ask = page.locator('.conversation-feed [data-user-question]');
      await visible(ask.getByText('Which region?', { exact: true }).first());
      await visible(ask.getByText('Which tier?', { exact: true }).first());
      assert.equal(await ask.locator('xpath=ancestor::*[@data-execution-group]').count(), 0);
      assert.equal(await latest.locator('[data-step-output]').isVisible(), width >= 768);
      assert.equal(fullReads(), 0);
      if (width < 768) await latest.locator('button[aria-expanded]').click();
      await visible(latest.getByText('preview output', { exact: true }));
      await visible(latest.locator('[data-step-duration]'));
      await latest.getByRole('button', { name: /all output/i }).click();
      await visible(latest.getByText('full output', { exact: true }));
      assert.equal(fullReads(), 1);
      // A step the reader opened keeps its group open.
      if (await group(timeline).getAttribute('aria-expanded') === 'false') await group(timeline).click();
      const readRow = step(timeline, 't:read');
      await visible(readRow.getByText('release.md', { exact: true }).first());
      await readRow.locator('button[aria-expanded]').click();
      await visible(readRow.locator('[data-step-input]'));
      assert.match(await readRow.locator('[data-step-input]').innerText(), /file_path/);
      const editRow = step(timeline, 't:edit');
      if (width < 768) await editRow.locator('button[aria-expanded]').click();
      const diff = editRow.locator('[data-step-diff]');
      await visible(diff);
      assert.match(await diff.innerText(), /--- a\/release\.md\n\+\+\+ b\/release\.md\n@@ -1 \+1 @@\n-Draft\n\+Release notes/);
      const thinking = step(timeline, 't:thought');
      await visible(thinking.getByText('Review plan'));
      await thinking.locator('button[aria-expanded]').click();
      await visible(thinking.getByText(/Check all inputs/));
      const mcp = step(timeline, 't:mcp');
      const mcpToggle = mcp.locator('button[aria-expanded]');
      await visible(mcp.getByText('docs/read', { exact: true }).first());
      const mcpGroup = mcp.locator('xpath=ancestor::section[@data-execution-group][1]');
      await visible(mcpGroup.getByRole('button', { name: /1 MCP call/ }));
      if (await mcpToggle.getAttribute('aria-expanded') === 'false') await mcpToggle.click();
      const plan = step(timeline, 't:plan');
      const planToggle = plan.getByRole('button', { name: /proposed plan/i });
      if (await planToggle.getAttribute('aria-expanded') === 'false') await planToggle.press('Enter');
      await visible(plan.getByText(/Run the checks/));
      const dynamic = step(timeline, 't:dynamic');
      const dynamicToggle = dynamic.getByRole('button', { name: /dynamic\/docs\/lookup/ });
      if (await dynamicToggle.getAttribute('aria-expanded') === 'false') await dynamicToggle.click();
      const search = step(timeline, 't:web-search');
      const searchToggle = search.getByRole('button', { name: /web search/i });
      if (await searchToggle.getAttribute('aria-expanded') === 'false') await searchToggle.press('Enter');
      await step(timeline, 't:child').getByRole('button', { name: 'View full process' }).click();
      await visible(panel(page).locator('[data-thread-node="sub:10:child"][aria-current="true"]'));
      await screenshot(page, `V2-${kind}-${width}-panel`);
      await panel(page).locator('header button').first().click();
      await update([
        { type: 'steer', steer_id: 's1', text: 'Also check headers', state: 'delivered' },
        { type: 'platform_result', request_id: 'p1', result: { status: 200 }, call: { method: 'GET', path: '/release' } },
        tool('child', 'Agent', 'finished'), tool('nested', 'Agent', 'finished', {}, { parent_item_id: 'child' }),
        tool('mcp', 'mcp__docs__read', 'finished', { path: 'release.md' }, { output: { text: 'MCP result for release notes', truncated: false } }),
        tool('dynamic', 'dynamic/docs/lookup', 'failed', { query: 'Release notes' }, { output: { text: 'Lookup unavailable', truncated: false } }),
        tool('web-search', 'WebSearch', 'finished', { url: 'https://example.test/releases', action: { type: 'openPage' } }),
        { type: 'finished' },
      ], 'completed');
      assert.equal(await mcp.count(), 1);
      assert.equal(await mcpToggle.getAttribute('aria-expanded'), 'true');
      await visible(mcp.getByText('MCP result for release notes', { exact: true }));
      assert.equal(await dynamic.count(), 1);
      assert.equal(await dynamic.getAttribute('data-state'), 'failed');
      assert.equal(await dynamicToggle.getAttribute('aria-expanded'), 'true');
      await visible(dynamic.getByText('Lookup unavailable', { exact: true }));
      assert.equal(await search.count(), 1);
      assert.equal(await search.getAttribute('data-state'), 'finished');
      assert.equal(await searchToggle.getAttribute('aria-expanded'), 'true');
      assert.match(await search.locator('[data-step-input]').innerText(), /openPage/);
      await mcpToggle.click();
      assert.equal(await mcpToggle.getAttribute('aria-expanded'), 'false');
      await visible(page.getByText('Final answer', { exact: true }));
      await visible(page.locator('.conversation-feed [data-run-done]').first());
      await page.locator('[data-execution-details]').last().click();
      const details = page.locator('[data-execution-panel]');
      await visible(details.locator('[data-platform-entry="ok"]'));
      await visible(details.getByText(/input tokens 12.*output tokens 5/i));
      await details.getByRole('button', { name: 'Raw', exact: true }).click();
      assert.match(await details.locator('[data-execution-timeline="raw"]').innerText(), /file_path/);
      await screenshot(page, `V2-${kind}-${width}-details`);
    });
  }
}

async function v3(browser) {
  await fixture(browser, {}, async ({ page, timeline, update }) => {
    const failures = Array.from({ length: 5 }, (_, id) => command('failure' + id, 'failed', {
      output: { text: 'command failed', truncated: false, exit_code: 2 },
    }));
    const running = Array.from({ length: 5 }, (_, id) => command('parallel' + id, 'running'));
    await update([...failures, ...running,
      { type: 'platform_result', request_id: 'platform-a', result: { status: 500, error: 'upstream failed' } },
      { type: 'platform_call', request_id: 'platform-b', tool: 'ferry_request', method: 'GET', path: '/second' },
      { type: 'platform_call', request_id: 'platform-a', tool: 'ferry_request', method: 'GET', path: '/first' },
      { type: 'platform_result', request_id: 'platform-b', result: { status: 500, error: 'second failed' } },
      tool('inside', 'Read', 'failed', { file_path: 'nested.md' }, { parent_item_id: 'nested' }),
    ]);
    await visible(step(timeline, 't:failure4'));
    await visible(step(timeline, 't:parallel4'));
    await visible(page.locator('.conversation-feed [data-pending-decision]'));
    await visible(page.locator('.conversation-feed [data-user-question]'));
    await page.locator('[data-execution-details]').last().click();
    const details = page.locator('[data-execution-panel]');
    await visible(details.locator('[data-platform-entry="failed"]').first());
    assert.equal(await details.locator('[data-platform-entry="failed"]').count(), 2);
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('[data-node-timeline] svg').evaluateAll(icons =>
      icons.some(icon => getComputedStyle(icon).animationName !== 'none')), false);
    await step(timeline, 't:child').getByRole('button', { name: 'View full process' }).click();
    await panel(page).locator('[data-thread-node="sub:10:nested"]').click();
    await visible(step(panel(page), 't:inside'));
    assert.equal(await step(panel(page), 't:inside').getAttribute('data-state'), 'failed');
    await panel(page).getByRole('button', { name: /stop/i }).click();
    await panel(page).locator('header button').first().click();
    await update([command('terminal', 'failed'), { type: 'finished' }], 'failed');
    await visible(page.getByText('Release check failed', { exact: true }).first());
    await visible(timeline.locator('[data-execution-failure]').first());
    assert.equal(await timeline.locator('[data-execution-failure]').count(), 3);
    await visible(timeline.getByRole('button', { name: /\d+ more failures/ }));
    await screenshot(page, 'V3-finished');
  });
  await fixture(browser, { bodies: [command('initial')] }, async ({ timeline, update }) => {
    await update([
      ...Array.from({ length: 5 }, (_, id) => command('failed' + id, 'failed')),
      { type: 'finished' },
    ], 'failed');
    await visible(timeline.getByRole('button', { name: '2 more failures' }));
    assert.equal(await timeline.locator('[data-execution-failure]').count(), 3);
  });
}

async function v5(browser) {
  const notes = section => Array.from({ length: 24 }, (_, id) => ({
    type: 'text', item_id: section + id, text: section + ' note ' + id,
  }));
  const bodies = [
    command('top-a'), command('top-b'), ...notes('Earlier'),
    command('middle-a'), command('middle-b'), ...notes('Later'), ...normal,
  ];
  await fixture(browser, { bodies }, async ({ page, timeline, update, switchUser }) => {
    const headings = timeline.locator('[data-execution-group] > button');
    const heading = group(timeline);
    const feed = page.locator('.conversation-feed');
    for (const index of [0, 1, 2]) {
      const button = headings.nth(index);
      await button.scrollIntoViewIfNeeded();
      const top = () => button.evaluate(el => el.getBoundingClientRect().top);
      const before = await top();
      await button.click();
      assert.ok(Math.abs(await top() - before) <= 2);
    }
    await update(Array.from({ length: 200 }, (_, id) => command('appended' + id)));
    await visible(step(timeline, 't:appended199'));
    assert.equal(await heading.getAttribute('aria-expanded'), 'true');
    const decision = page.locator('.conversation-feed [data-pending-decision]');
    await decision.getByRole('button', { name: 'Allow', exact: true }).click();
    await decision.waitFor({ state: 'hidden' });
    await page.reload();
    await visible(heading);
    assert.equal(await heading.getAttribute('aria-expanded'), 'true');
    const opener = step(timeline, 't:child').getByRole('button', { name: 'View full process' });
    await opener.scrollIntoViewIfNeeded();
    await opener.focus();
    const reading = await feed.evaluate(el => el.scrollTop);
    await opener.press('Enter');
    await panel(page).locator('[data-thread-node="sub:10:nested"]').click();
    await visible(panel(page).locator('[data-thread-node="sub:10:nested"][aria-current="true"]'));
    await page.keyboard.press('Escape');
    await panel(page).waitFor({ state: 'hidden' });
    assert.ok(Math.abs(await feed.evaluate(el => el.scrollTop) - reading) <= 8);
    assert.ok(await opener.evaluate(el => el === document.activeElement));

    const link = new URL(page.url());
    link.searchParams.set('run', '9');
    link.searchParams.set('node', 'sub:10:child');
    await page.goto(link.href);
    await visible(panel(page));
    await page.reload();
    const close = panel(page).getByRole('button', { name: 'Close execution view' });
    await visible(close);
    assert.ok(await close.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Escape');
    await panel(page).waitFor({ state: 'hidden' });
    assert.ok(await feed.evaluate(el => el === document.activeElement));

    await page.goto(link.href);
    await visible(close);
    await close.click();
    await panel(page).waitFor({ state: 'hidden' });
    assert.ok(await feed.evaluate(el => el === document.activeElement));
    switchUser();
    await page.reload();
    await visible(heading);
    assert.equal(await heading.getAttribute('aria-expanded'), 'false');
    await screenshot(page, 'V5-other-viewer');
  });
}

async function v7(browser) {
  const layouts = [
    [1440, 'en-US', 100], [900, 'zh-CN', 100], [390, 'zh-TW', 200],
    [320, 'ms-MY', 200], [390, 'ja-JP', 100], [320, 'ko-KR', 100],
  ];
  await Promise.all(layouts.map(([width, locale, font]) => fixture(browser, {
    width, locale, font, bodies: [read, command('first'), command('second'), task, nested],
  }, async ({ page, timeline }) => {
    const heading = group(timeline);
    await visible(heading);
    assert.ok(await noHorizontalScroll(page));
    assert.ok((await heading.boundingBox()).height >= 44);
    if (locale === 'en-US') {
      assert.match(await heading.innerText(), /\b2 commands\b/);
      assert.match(await heading.innerText(), /\b1 read\b/);
      assert.doesNotMatch(await heading.innerText(), /\b0\b/);
    }
    await heading.focus();
    await page.keyboard.press('Space');
    assert.equal(await heading.getAttribute('aria-expanded'), 'true');
    assert.ok(await page.locator('[id]').evaluateAll((elements, id) =>
      elements.some(el => el.id === id), await heading.getAttribute('aria-controls')));
    assert.doesNotMatch(await timeline.innerText(), /(?:conversations:)?exec[A-Z][a-zA-Z]+/);
    const open = step(timeline, 't:child').locator('button').nth(1);
    await open.focus();
    await page.keyboard.press('Enter');
    await visible(panel(page));
    assert.ok(await noHorizontalScroll(page));
    const close = panel(page).locator('header button').first();
    const box = await close.boundingBox();
    assert.ok(box.width >= 44 && box.height >= 44);
    assert.match(await panel(page).ariaSnapshot(), /button ".+"/);
    await screenshot(page, `V7-${locale}-${width}`);
    await page.keyboard.press('Escape');
    await panel(page).waitFor({ state: 'hidden' });
  })));
}

const checks = { V2: v2, V3: v3, V5: v5, V7: v7 };
try {
  const browser = await launchBrowser();
  try {
    for (const part of selected ? [selected] : parts) {
      await checks[part](browser);
      console.log(`execution view ${part} passed`);
    }
  } finally {
    await browser.close();
  }
} finally {
  await site.close();
}
