/** Review a real knowledge document in Chromium through two rounds with a model-free Runner Agent. */
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';
import { blockText, browserErrors, button, capture, finishTurn, hidden, keyboardComment, text, visible }
  from '../lib/result-review-browser.mjs';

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
    await capture(page, width, `15-${locale}`, layout, output);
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
  const shot = (step, where = page) => capture(where, width, step, layout, output);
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
    const documentDialog = page.locator('[data-doc-dialog]');
    const titleRow = documentDialog.getByRole('heading', { name: doc.title, exact: true }).locator('..');
    if (width < 768) {
      const actions = titleRow.locator('[data-row-actions-more]');
      await visible(actions);
      await actions.click();
      await visible(page.getByRole('menuitem', { name: 'Copy reference', exact: true }));
      await visible(page.getByRole('menuitemcheckbox', { name: 'History', exact: true }));
      await visible(page.getByRole('menuitem', { name: 'Edit', exact: true }));
      await page.keyboard.press('Escape');
    } else {
      for (const action of ['copy-link', 'history', 'edit']) await visible(titleRow.locator(`[data-row-action="${action}"]`));
    }
    const open = button(documentDialog, 'Review result');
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

    const feedback = 'Summarize which delivery assumptions apply to the entire document.';
    await review.locator('[data-review-open-accept]').click();
    await button(page.locator('[data-review-accept-dialog]'), 'Write review feedback').click();
    const feedbackInput = page.getByRole('textbox', { name: 'Write review feedback', exact: true });
    await feedbackInput.fill(feedback);
    await shot('02-whole-result-feedback');
    await button(page.locator('[data-review-composer]'), 'Save comment').click();
    await hidden(feedbackInput);
    await selectComments(1);
    await visible(text(card(1), 'Entire result'));
    await visible(text(card(1), feedback));
    const savedFeedback = (await view()).comments[0];
    assert.equal(savedFeedback.anchor_kind, 'review');
    assert.equal(savedFeedback.anchor, null);
    await selectContent();
    await review.locator('[data-review-open-send]').click();
    const feedbackDialog = page.locator('[data-review-send-dialog]');
    await feedbackDialog.getByRole('combobox', { name: 'Conversation', exact: true }).selectOption(conversationId);
    await visible(feedbackDialog.locator('[data-review-message]').getByText(feedback));
    await button(feedbackDialog, 'Cancel').click();
    await api(`${reviewPath}/comments/${savedFeedback.id}`, { version: savedFeedback.version }, 'DELETE');
    await page.reload();
    await visible(content);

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
        await revised.isVisible() || (await load.isVisible() && await load.isEnabled({ timeout: 500 }).catch(() => false)), 20000);
      // The page can load the version by itself at any moment, which removes the button.
      if (!await revised.isVisible() && await load.isVisible()) await load.click({ timeout: 3000 }).catch(() => {});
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
