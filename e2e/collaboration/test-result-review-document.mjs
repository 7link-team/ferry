/** Review a real knowledge document in Chromium through two rounds with a model-free Runner Agent. */
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const widths = [1440, 900, 320];
const output = await evidence('result-review-document');
const targets = [
  { line: 11, quote: 'Shipment takes three days.', body: 'Use two business days for the delivery estimate.',
    position: 'changed', current: 'Shipment takes two business days.', note: 'Changed delivery to two business days.' },
  { line: 21, quote: 'Pickup details follow.', body: 'Add a short overview above the pickup section.',
    position: 'moved', current: 'Pickup details follow.', note: 'Added the requested overview above the pickup section.' },
  { line: 31, quote: 'Weekend pickup requires a reservation.', body: 'State the Saturday pickup cutoff.',
    position: 'moved', current: 'Weekend pickup requires a reservation.', note: 'What is the Saturday closing time?' },
];
// A change within three paragraphs of a comment makes its position lost by design, so they stand apart.
const original = [
  '# Shipment notes', 'Delivery terms apply to confirmed orders.', 'Orders ship from the central warehouse.',
  'Large items ship on a pallet.', 'Every parcel is insured.', targets[0].quote,
  'Orders are confirmed by email.', 'Bring the confirmation number.', 'The number has eight digits.',
  'Keep it until the order arrives.', targets[1].quote,
  'The pickup desk is near the front door.', 'Ring the bell if nobody is there.', 'Parking is free for one hour.',
  'A separate policy covers the weekend.', targets[2].quote,
  'Bring identification when collecting the order.', 'Another person may collect it with a signed note.',
].join('\n\n');
const clarification = 'Saturday pickup closes at noon.';
const finalParagraph = 'Saturday pickup closes at noon and requires a reservation.';
const roundTwoNote = 'Added the Saturday noon cutoff.';
const terminal = new Set(['completed', 'failed', 'interrupted', 'cancelled', 'timed_out']);

const visible = locator => locator.waitFor({ state: 'visible' });
const hidden = locator => locator.waitFor({ state: 'hidden' });
const button = (scope, name) => scope.getByRole('button', { name, exact: true });
const text = (scope, value) => scope.getByText(value, { exact: true });
const blockText = (content, value, selector = '[data-source-start]') => content.locator(selector).and(text(content, value));

function browserErrors(page, errors) {
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
}

async function capture(page, width, step, layout) {
  await page.screenshot({ path: join(output, `${width}-${step}.png`), animations: 'disabled', timeout: 10000 });
  const problems = await page.evaluate(width => {
    const defects = [];
    const viewport = document.documentElement.clientWidth;
    if (Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) > viewport) {
      defects.push(`horizontal page scroll at viewport ${viewport}`);
    }
    const review = document.querySelector('[data-result-review]');
    if (!review) return defects;
    const bar = review.querySelector('[data-review-bar]');
    const grid = review.querySelector(':scope > .grid');
    if (bar && grid && bar.getBoundingClientRect().top < grid.getBoundingClientRect().bottom - 1) {
      defects.push('bottom action bar overlaps the review content');
    }
    if (width >= 1200) return defects;
    const dialog = document.querySelector('[role="dialog"][data-state="open"]');
    const controls = (dialog ?? review).querySelectorAll('button, a[href], select, textarea, [role="tab"]');
    for (const control of controls) {
      const { width, height } = control.getBoundingClientRect();
      if (!width || !height || getComputedStyle(control).visibility === 'hidden') continue;
      // These checkboxes are inside a clickable label, which is their touch target.
      const target = control.matches('[role="checkbox"]') ? control.closest('label') ?? control : control;
      const rect = target.getBoundingClientRect();
      if (rect.width < 44 || rect.height < 44) {
        const name = control.getAttribute('aria-label') || control.textContent.trim() || control.tagName;
        defects.push(`${name} is ${rect.width.toFixed(1)} × ${rect.height.toFixed(1)} px (minimum 44 × 44)`);
      }
    }
    return defects;
  }, width);
  layout.push(...problems.map(problem => `${width}px ${step}: ${problem}`));
}

async function keyboardComment(page, block, value) {
  // Enter the roving block focus with Tab. Use ArrowDown from there to reach the target.
  const focused = () => page.evaluate(() => ({
    inContent: !!document.activeElement?.closest('[data-review-content]'),
    line: document.activeElement?.getAttribute('data-source-start'),
  }));
  let position = await focused();
  for (let tabs = 0; tabs < 100 && !position.line; tabs++) {
    await page.keyboard.press('Tab');
    position = await focused();
  }
  assert(position.inContent && position.line, 'Tab never reached the source blocks');
  const wanted = await block.getAttribute('data-source-start');
  for (let moves = 0; moves < 20 && position.line !== wanted; moves++) {
    await page.keyboard.press(Number(position.line) < Number(wanted) ? 'ArrowDown' : 'ArrowUp');
    position = await focused();
  }
  assert.equal(position.line, wanted, 'Arrow keys did not reach the paragraph');
  await page.keyboard.press('Enter');
  const editor = page.getByRole('textbox', { name: 'New comment', exact: true });
  await visible(editor);
  await page.waitForFunction(() => document.activeElement?.matches('[data-review-composer] textarea'),
    undefined, { timeout: 10000 });
  await page.keyboard.type(value);
  await page.keyboard.press('Control+Enter');
  await hidden(editor);
}

/** Answer only the pending Ferry operation this turn is expected to request. */
async function finishTurn({ api, origin }, page, room, turnId, operation, beforeApprove) {
  const answered = new Set();
  const turn = async () => (await api(room)).turns.find(row => row.id === turnId);
  const ready = await wait(`turn ${turnId} to finish or request ${operation.method} ${operation.path}`, async () => {
    const row = await turn();
    if (!row) return;
    if (terminal.has(row.state)) return { row };
    const pending = Object.entries(row.decisions ?? {}).filter(([id, decision]) =>
      decision.decision === null && !decision.resolved && !answered.has(id));
    if (pending.length) return { pending };
  }, 30000);
  if (ready.pending) {
    assert.equal(ready.pending.length, 1, 'Unexpected parallel approval requests');
    const [[id, decision]] = ready.pending;
    assert.equal(decision.tool, 'ferry_request');
    assert.equal(decision.input.method, operation.method);
    assert.equal(decision.input.path, operation.path);
    answered.add(id);
    await page.goto(`${origin}/en-US${room}`);
    const card = page.locator(`[data-pending-decision=${JSON.stringify(id)}]`);
    await visible(card);
    await beforeApprove?.();
    await button(card, 'Allow this request').click();
  }
  const done = ready.row ?? await wait(`turn ${turnId} to finish after approval`, async () => {
    const row = await turn();
    if (row && terminal.has(row.state)) return row;
    assert(!Object.entries(row?.decisions ?? {}).some(([id, decision]) =>
      decision.decision === null && !decision.resolved && !answered.has(id)), 'Unexpected second approval in this turn');
  }, 30000);
  if (done.state !== 'completed') {
    const { items } = await api(`${room}/events?after=0`);
    const events = items.filter(item => item.turn_id === turnId).map(({ event }) => event);
    assert.fail(`Agent turn ${turnId} ended as ${done.state}: ${JSON.stringify(events)}`);
  }
}

async function checkLocales(page, origin, reviewPath, width, layout) {
  for (const [locale, title, state, accept] of [
    ['zh-CN', '审查成果', '审查中', '接受第 3 版'],
    ['ms-MY', 'Semak hasil', 'Dalam semakan', 'Terima versi 3'],
  ]) {
    await page.goto(`${origin}/${locale}${reviewPath}`);
    const review = page.locator('[data-result-review]');
    await visible(text(review, title));
    await visible(text(review, state));
    await visible(button(review, accept));
    await visible(text(page.locator('[data-review-content]'), finalParagraph));
    const copy = await review.evaluate(root => [root.innerText,
      ...Array.from(root.querySelectorAll('[aria-label], [title]'), node =>
        `${node.getAttribute('aria-label') ?? ''} ${node.getAttribute('title') ?? ''}`)].join('\n'));
    assert.doesNotMatch(copy, /\b(?:resultReview|common|collaboration|conversations)\.[\w.]+|\{\{[^}]+\}\}/,
      `${locale} rendered a translation key or placeholder`);
    await capture(page, width, `15-${locale}`, layout);
  }
}

async function reviewDocument(harness, width, memberCookie, layout) {
  const { api, root, origin, room, pageFor } = harness;
  const page = await pageFor({ width, multiPage: true });
  const context = page.context();
  const errors = [];
  context.setDefaultTimeout(10000);
  context.setDefaultNavigationTimeout(15000);
  context.on('page', opened => browserErrors(opened, errors));
  browserErrors(page, errors);
  const shot = (step, where = page) => capture(where, width, step, layout);
  const review = page.locator('[data-result-review]');
  const content = page.locator('[data-review-content]');
  const panel = page.locator('[data-review-panel]');
  const card = number => panel.getByRole('article', { name: `Comment ${number}`, exact: true });
  const selectComments = async count => {
    const name = `Comments (${count})`;
    if (width === 320) await page.getByRole('tab', { name, exact: true }).click();
    else if (width === 900 && !await panel.isVisible()) await button(review, name).click();
    await visible(panel);
  };
  const selectContent = async () => {
    if (width === 320) await page.getByRole('tab', { name: 'Content', exact: true }).click();
    else if (width === 900 && await panel.isVisible()) { await page.keyboard.press('Escape'); await hidden(panel); }
    await visible(content);
  };

  try {
    const conversationPage = await context.newPage();
    const doc = await api(`${root}/knowledge-docs`, { title: `Shipment notes ${width}`, body: original, access: 'members', members: [] });
    const docPath = `${root}/knowledge-docs/${doc.id}`;
    const conversation = await room();
    const conversationId = conversation.split('/').at(-1);
    assert.equal((await api(conversation)).kind, 'private');
    const setup = await api(`${conversation}/turns`, {
      prompt: `review-fixture-setup ${conversationId} ${doc.id} ${width}`, attachments: [], client_id: randomUUID(),
    });
    await finishTurn(harness, conversationPage, conversation, setup.id, { method: 'POST', path: '/result-reviews' });
    const item = await wait('Agent work item to enter review', async () => {
      const { items } = await api(`${root}/work-items?origin_conversation_id=${conversationId}`);
      return items.find(item => item.status === 'review');
    }, 15000);
    assert.equal(item.conversation_id, conversationId);
    const itemPath = `${root}/work-items/${item.id}`;

    await page.bringToFront();
    await page.goto(`${origin}/en-US${root}/work-items?view=knowledge&doc=${doc.id}`);
    const open = button(page.locator('[data-doc-dialog]'), 'Review result');
    await visible(open);
    await shot('01-document');
    await open.click();
    await visible(content);
    const reviewPath = new URL(page.url()).pathname.replace(/^\/en-US/, '');
    assert.match(reviewPath, new RegExp(`^${root}/result-reviews/\\d+$`));
    const view = () => api(reviewPath);
    const initial = await view();
    assert.equal(initial.subject_id, doc.id);
    // The document entry creates the review. Link the fixture item using the public review API.
    await api(reviewPath, { version: initial.version, work_item_id: item.id }, 'PATCH');
    await page.reload();
    await visible(review.getByRole('link', { name: `#${item.number} ${item.title}`, exact: true }));
    await visible(content);
    if (width < 1200) await visible(review.locator('[data-review-bar]'));
    await shot('02-open');

    if (width === 1440) {
      for (const path of [docPath, reviewPath, `${reviewPath}/revisions/1`]) {
        const response = await fetch(`${origin}/api${path}`, {
          headers: memberCookie, signal: AbortSignal.timeout(10000),
        });
        await response.body?.cancel();
        assert.equal(response.status, 404, `Member without document access: GET ${path}`);
      }
    }

    for (const [index, target] of targets.entries()) {
      const block = blockText(content, target.quote);
      await visible(block);
      if (index === 0) await keyboardComment(page, block, target.body);
      else {
        await block.click();
        await review.locator('[data-review-add]').click();
        const editor = page.getByRole('textbox', { name: 'New comment', exact: true });
        await editor.fill(target.body);
        if (index === 2) await shot('03-comment-composer');
        await button(page.locator('[data-review-composer]'), 'Save comment').click();
        await hidden(editor);
      }
      await selectComments(index + 1);
      await visible(text(card(index + 1), target.body));
      await selectContent();
    }
    await page.reload();
    await visible(content);
    await selectComments(3);
    for (const [index, target] of targets.entries()) {
      await visible(text(card(index + 1), target.body));
      assert.equal(await card(index + 1).getAttribute('data-state'), 'open', `Comment ${index + 1} after reload`);
    }
    await shot('04-unsent-after-reload');
    await selectContent();

    async function send(number, comments) {
      await review.locator('[data-review-open-send]').click();
      const dialog = page.locator('[data-review-send-dialog]');
      await dialog.getByRole('combobox', { name: 'Conversation', exact: true }).selectOption(conversationId);
      const preview = dialog.locator('[data-review-message]');
      await visible(preview);
      const message = await preview.innerText();
      assert.match(message, new RegExp(`GET /knowledge-docs/${doc.id}\\b`));
      assert(message.includes(`POST /conversations/${conversationId}/review-replies`));
      assert.deepEqual([...message.matchAll(/^### Comment (\d+) · /gm)].map(match => Number(match[1])), comments.map(comment => comment.number));
      for (const { number, body, quote } of comments) {
        assert(message.includes(body) && message.includes(quote), `Preview is missing comment ${number} or its quote`);
        assert.equal(await dialog.getByRole('checkbox', { name: `Comment ${number}`, exact: true }).getAttribute('aria-checked'), 'true');
      }
      await visible(text(dialog, 'Conversation members will see the quoted text'));
      await preview.scrollIntoViewIfNeeded();
      await shot(number === 1 ? '05-first-preview' : '09-second-preview');
      await dialog.locator('[data-review-send]').click();
      await hidden(dialog);
      const round = (await view()).rounds.find(round => round.number === number);
      assert(round?.turn_id, `Round ${number} did not start a conversation turn`);
      await finishTurn(harness, conversationPage, conversation, round.turn_id,
        { method: 'PATCH', path: `/knowledge-docs/${doc.id}` },
        () => shot(number === 1 ? '06-first-save-approval' : '10-second-save-approval', conversationPage));
      await wait(`work item to return to review after round ${number}`, async () => (await api(itemPath)).status === 'review');
      await page.bringToFront();
      // The page loads a revision on turn completion, or offers the load action when it detects a stale snapshot.
      const load = button(review, 'New version available. Load');
      const revised = blockText(content, number === 1 ? targets[0].current : finalParagraph);
      await wait(`round ${number} new version or load action`, async () =>
        await revised.isVisible() || (await load.isVisible() && await load.isEnabled()), 20000);
      if (!await revised.isVisible() && await load.isVisible()) await load.click();
      await visible(revised);
      const next = await view();
      assert.equal(next.revisions.at(-1).number, number + 1);
      assert.equal(next.source_changed, false);
      const completed = next.rounds.find(round => round.number === number);
      const idFor = index => next.comments.find(comment => comment.number === index)?.id;
      assert.deepEqual(completed.items.map(item => item.comment_id), comments.map(comment => idFor(comment.number)));
      assert.deepEqual(completed.items.map(item => item.outcome), number === 1 ? ['fixed', 'fixed', 'question'] : ['fixed']);
      return next;
    }

    const first = await send(1, targets.map((target, index) => ({ ...target, number: index + 1 })));
    for (const [index, target] of targets.entries()) {
      const comment = first.comments.find(comment => comment.number === index + 1);
      assert.equal(comment.anchor.start, target.line, `Original line for comment ${comment.number}`);
      assert.equal(comment.anchor.quote, target.quote);
      assert.equal(comment.position_state, target.position);
      assert.equal(comment.position.start, target.line + 2);
      assert.equal(comment.position.end, target.line + 2);
      assert.equal(comment.position.quote, target.current);
      assert.equal(comment.position_revision_id, first.revisions.at(-1).id);
      await visible(blockText(content, target.current, `[data-source-start="${target.line + 2}"][data-review-commented]`));
    }
    await shot('07-first-positions');
    await selectComments(3);
    for (const [index, target] of targets.entries()) {
      const reply = card(index + 1).locator('[data-review-reply="1"]');
      await visible(text(reply, target.note));
      await visible(text(reply, index === 2 ? 'Needs clarification' : 'Agent says fixed'));
      await visible(text(card(index + 1), index === 0 ? 'Original text changed' : 'Moved'));
    }
    await shot('07-first-replies');
    for (const number of [1, 2]) await button(card(number), 'Resolve').click();
    await visible(button(panel, 'Resolved (2)'));
    await button(card(3), 'Reopen').click();
    await card(3).getByRole('textbox', { name: 'What still needs to change', exact: true }).fill(clarification);
    await button(card(3), 'Reopen').click();
    await visible(card(3).and(page.locator('[data-state="open"]')));
    await visible(text(card(3), clarification));
    await shot('08-resolved-and-reopened-comment');
    await selectContent();

    await send(2, [{ number: 3, body: clarification, quote: targets[2].quote }]);
    await selectComments(3);
    await visible(text(card(3).locator('[data-review-reply="2"]'), roundTwoNote));
    await visible(text(card(3).locator('[data-review-reply="1"]'), targets[2].note));
    await visible(text(card(3), finalParagraph));
    await shot('11-second-reply');
    await button(card(3), 'Resolve').click();
    await visible(button(panel, 'Resolved (3)'));
    await selectContent();
    await review.locator('[data-review-open-accept]').click();
    const accept = page.locator('[data-review-accept-dialog]');
    const complete = accept.getByRole('checkbox', { name: `Also complete work item #${item.number} ${item.title}`, exact: true });
    await complete.click();
    assert.equal(await complete.getAttribute('aria-checked'), 'true');
    await shot('12-accept');
    await accept.locator('[data-review-accept-confirm]').click();
    await hidden(accept);
    await visible(text(review, 'Version 3 was accepted'));
    assert.equal((await api(itemPath)).status, 'done');
    const accepted = await view();
    assert.equal(accepted.state, 'accepted');
    assert.equal(accepted.accepted_revision_id, accepted.revisions.at(-1).id);
    assert(accepted.comments.every(comment => comment.state === 'resolved'));
    const history = (await api(`${itemPath}/events`)).items.filter(event => event.action.startsWith('review_'));
    assert.deepEqual(history.map(event => event.action), ['review_accepted', 'review_sent', 'review_sent']);
    assert(history.every(event => event.detail.review_id === accepted.id));
    assert.deepEqual(history.slice(1).map(event => event.detail.round_id), accepted.rounds.map(round => round.id).reverse());
    await hidden(review.locator('[data-review-open-send], [data-review-open-accept], [data-review-add]'));
    assert.equal(await content.getAttribute('data-selectable'), null, 'Accepted review permits selecting blocks');
    await selectComments(3);
    // A resolved card may already be expanded by focus, so only unfold when needed.
    const fold = button(panel, 'Resolved (3)');
    if (await fold.getAttribute('aria-expanded') === 'false') await fold.click();
    await visible(card(3));
    for (const number of [1, 2, 3]) assert.equal(await card(number).locator('footer').count(), 0, `Comment ${number} can still be changed`);
    await shot('13-accepted-read-only');
    await selectContent();
    await button(review, 'Reopen review').click();
    await visible(text(review, 'In review'));
    assert.equal((await view()).state, 'open');
    assert.equal((await api(itemPath)).status, 'done', 'Reopening the review rolled back the work item');
    await visible(review.locator('[data-review-open-accept]'));
    await shot('14-reopened');
    await checkLocales(page, origin, reviewPath, width, layout);
    console.log(`PASS ${width}px document lifecycle`);
  } finally {
    await context.close();
    if (errors.length) layout.push(...errors.map(error => `${width}px browser error: ${error}`));
  }
}

await acceptance(async harness => {
  const { api, root } = harness;
  const role = await api(`${root}/roles`, { name: 'Review access check', permissions: ['collaboration.read'] });
  const member = await harness.member('review-reader', role.id);
  const memberCookie = await member.login();
  // Prove that this signed-in member can read ordinary knowledge documents in this workspace.
  const publicDoc = await api(`${root}/knowledge-docs`, { title: 'Workspace reference', body: 'General release notes.' });
  const response = await fetch(`${harness.origin}/api${root}/knowledge-docs/${publicDoc.id}`, {
    headers: memberCookie, signal: AbortSignal.timeout(10000),
  });
  await response.body?.cancel();
  assert.equal(response.status, 200, 'Restricted-document test needs a member with ordinary knowledge access');

  const failures = [];
  for (const width of widths) {
    try { await reviewDocument(harness, width, memberCookie, failures); }
    catch (error) { failures.push(`${width}px flow: ${error.stack ?? error}`); }
  }
  assert.equal(failures.length, 0, failures.join('\n'));
  console.log(`PASS result review document. Screenshots: ${output}`);
}, {}, {
  codexFixture: { file: 'result-review-codex.mjs', version: 'codex-cli 0.0.0-review-fixture' },
  registrationEnabled: true,
  agentPermissions: ['conversations.read', 'collaboration.read', 'collaboration.create', 'collaboration.update'],
  timeout: 540000,
});
