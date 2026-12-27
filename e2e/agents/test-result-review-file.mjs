/** Review a Runner-delivered Markdown file in Chromium through two rounds. */
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { tmpdir } from 'node:os';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence, repo } from '../lib/env.mjs';
import { blockText, browserErrors, button, capture, finishTurn, hidden, keyboardComment, text, visible }
  from '../lib/result-review-browser.mjs';
import { extendResultReviewCodex } from '../lib/fixtures/result-review-file-codex.mjs';

const widths = [1440, 900, 320];
const output = await evidence('result-review-file');
const dispatch = 'Orders ship on Friday.';
const movedDispatch = 'Orders ship on Thursday.';
const pickup = 'Pickup is available on Saturday.';
const cutoff = 'Saturday pickup closes at noon.';
const clarification = 'Use noon as the cutoff.';
const dispatchComment = 'Move dispatch to Thursday.';
const pickupComment = 'Specify the Saturday pickup cutoff.';
const summary = 'Summary for the dispatch team.';
const original = [
  '# Warehouse report', 'This schedule applies to local orders.', 'Keep a copy at the dispatch desk.',
  'Confirm all addresses before printing labels.', 'Use the address from the order.', dispatch,
  'Each parcel has a tracking label.', 'Large packages use two labels.', 'Check the manifest before sealing.',
  'Keep a copy of the manifest.', pickup,
  'Bring an order confirmation.', 'The service entrance is beside the car park.',
  'Ring the bell when you arrive.', 'Staff will check the order number.',
].join('\n\n');
const second = original.replace('# Warehouse report\n\n', '# Warehouse report\n\n' + summary + '\n\n')
  .replace(dispatch, movedDispatch);
const third = second.replace(pickup, cutoff);

const normalize = value => value.replace(/\\+/g, '/').toLowerCase();
function pathCheck(work) {
  const roots = [work, tmpdir(), repo].map(normalize);
  return (value, label) => {
    const normalized = normalize(typeof value === 'string' ? value : JSON.stringify(value));
    assert(!roots.some(root => normalized.includes(root)), label + ' exposed a local directory');
    // Also catch absolute paths outside the harness roots. Public API paths and ./output/ are allowed.
    assert(!/(?:\b[a-z]:\/[^/\s]|(?:^|[\s"'=])\/(?:tmp|private\/tmp|var\/folders|home|users)\/)/.test(normalized),
      label + ' exposed an absolute filesystem path');
    return value;
  };
}

async function reviewFile(harness, width, member, outsider, failures, withdraw = false) {
  const { root, origin, agent, room, pageFor, auth, work } = harness;
  const noPaths = pathCheck(work);
  const api = async (...args) => noPaths(await harness.api(...args), args[0]);
  const page = await pageFor({ width, multiPage: true });
  const context = page.context();
  const errors = [];
  const responses = new Set();
  context.setDefaultTimeout(10000);
  context.setDefaultNavigationTimeout(15000);
  context.on('page', opened => browserErrors(opened, errors));
  browserErrors(page, errors);
  context.on('requestfinished', request => {
    const url = new URL(request.url());
    if (url.origin !== origin || !url.pathname.startsWith('/api/')) return;
    const read = (async () => {
      const response = await request.response();
      const type = response?.headers()['content-type'] ?? '';
      if (/^(?:application\/json|text\/markdown)\b/i.test(type)) {
        const body = await response.text();
        noPaths(type.startsWith('application/json') ? JSON.parse(body) : body, url.pathname);
      }
    })().catch(error => errors.push(error.message)).finally(() => responses.delete(read));
    responses.add(read);
  });

  const shot = async (where, step, fileCard) => {
    noPaths(await where.locator('main').innerText(), step + ' page text');
    await capture(where, width, (withdraw ? 'withdraw-' : '') + step, failures, output, fileCard);
  };
  async function request(path, expected, headers = auth, options = {}) {
    const response = await fetch(origin + '/api' + path, {
      ...options, headers: { ...headers, 'X-Ferry-Request': '1', ...options.headers },
      signal: AbortSignal.timeout(10000),
    });
    const body = await response.text();
    const data = response.headers.get('content-type')?.startsWith('application/json') ? JSON.parse(body) : body;
    noPaths(data, path);
    assert.equal(response.status, expected, (options.method ?? 'GET') + ' ' + path);
    return data;
  }

  try {
    const conversation = await room([member.id], [agent.id]);
    const conversationId = conversation.split('/').at(-1);
    const roomView = await api(conversation);
    assert.equal(roomView.kind, 'group');
    assert(roomView.members.some(row => row.id === member.id));
    const roomAgent = roomView.agents.find(row => row.id === agent.id)?.room_agent_id;
    assert(roomAgent, 'Stand-in is missing from the conversation');
    const conversationUrl = origin + '/en-US' + conversation;
    const reportPath = file => conversation + '/files/' + file;
    const toolPath = file => '/conversations/' + conversationId + '/files/' + file;
    let reviewPath;
    const view = () => api(reviewPath);
    const collect = async (turnId, expected) => {
      const { messages } = await api(conversation);
      const replies = messages.filter(row => row.role === 'assistant' && row.turn_id === turnId);
      const delivered = replies.flatMap(message => message.attachments.map(file => ({ message, file })));
      assert.equal(delivered.length, 1, 'Expected one file on the Agent reply');
      const [{ message, file }] = delivered;
      assert.equal(file.name, 'Report.md');
      assert.equal(file.mime, 'text/markdown');
      assert(file.file_id);
      assert.equal(await request(reportPath(file.file_id), 200), expected);
      return { message, id: file.file_id };
    };

    const firstMessage = await api(conversation + '/messages', {
      prompt: 'Deliver the following Markdown as Report.md.\n<review-fixture-report>\n'
        + original + '\n</review-fixture-report>',
      agents: [roomAgent], client_id: randomUUID(), attachments: [],
    });
    const initialTurn = await wait('initial report turn', async () =>
      (await api(conversation)).turns.find(row => row.message_id === firstMessage.id));
    await finishTurn({ api, origin }, page, conversation, initialTurn.id);
    const firstFile = await collect(initialTurn.id, original);

    async function openFile(where, file, step) {
      await where.goto(conversationUrl);
      const cardSelector = '[data-message-id="' + file.message.id + '"] [data-report-card]';
      const card = where.locator(cardSelector).filter({
        has: where.locator('a[href="/api' + reportPath(file.id) + '?download=true"]'),
      });
      await visible(text(card, 'Report.md'));
      const open = button(card, 'Review result');
      await visible(open);
      await open.scrollIntoViewIfNeeded();
      await shot(where, step, cardSelector);
      await open.click();
      await visible(where.locator('[data-review-content]'));
      return new URL(where.url()).pathname.replace(/^\/en-US/, '');
    }

    reviewPath = await openFile(page, firstFile, '01-first-file-card');
    assert(reviewPath.startsWith(root + '/result-reviews/'));
    const initial = await view();
    assert.equal(initial.subject_kind, 'chat_file');
    assert.equal(initial.subject_id, firstFile.id);
    assert.equal(initial.conversation_id, conversationId);
    assert.deepEqual(initial.revisions.map(row => row.source_id), [firstFile.id]);
    if (width === 1440 && !withdraw) {
      const memberView = await request(reviewPath, 200, member.headers);
      assert.equal(memberView.id, initial.id);
      assert.equal(memberView.capabilities.write, false);
      assert.equal((await request(reviewPath + '/revisions/1', 200, member.headers)).text, original);
      assert.equal(await request(reportPath(firstFile.id), 200, member.headers), original);
      for (const path of [conversation, reviewPath, reviewPath + '/revisions/1', reportPath(firstFile.id)]) {
        await request(path, 404, outsider.headers);
      }
    }

    let current = page;
    let review = page.locator('[data-result-review]');
    let content = page.locator('[data-review-content]');
    let panel = page.locator('[data-review-panel]');
    const card = number => panel.getByRole('article', { name: 'Comment ' + number, exact: true });
    const state = (number, value) => card(number).and(current.locator('[data-state="' + value + '"]'));
    async function selectComments(count) {
      const name = 'Comments (' + count + ')';
      if (width === 320) await current.getByRole('tab', { name, exact: true }).click();
      else if (width === 900 && !await panel.isVisible()) await button(review, name).click();
      await visible(panel);
    }
    async function selectContent() {
      if (width === 320) await current.getByRole('tab', { name: 'Content', exact: true }).click();
      else if (width === 900 && await panel.isVisible()) { await current.keyboard.press('Escape'); await hidden(panel); }
      await visible(review.locator('[data-review-scroll]'));
    }
    async function addComment(quote, body, number, keyboard = false) {
      const block = blockText(content, quote);
      await visible(block);
      if (keyboard) await keyboardComment(current, block, body);
      else {
        await block.click();
        await review.locator('[data-review-add]').click();
        const editor = current.getByRole('textbox', { name: 'New comment', exact: true });
        await editor.fill(body);
        if (number === 2) await shot(current, '02-comment');
        await button(current.locator('[data-review-composer]'), 'Save comment').click();
        await hidden(editor);
      }
      await selectComments(number);
      await visible(text(state(number, 'open'), body));
      await selectContent();
    }

    await addComment(dispatch, dispatchComment, 1, true);
    await addComment(pickup, pickupComment, 2);
    const revisedPage = await context.newPage();
    async function send(number, source, comments, expected, approvalPage) {
      await review.locator('[data-review-open-send]').click();
      const dialog = current.locator('[data-review-send-dialog]');
      const preview = dialog.locator('[data-review-message]');
      await visible(preview);
      assert.equal(await dialog.getByRole('combobox', { name: 'Conversation', exact: true }).count(), 0);
      const message = noPaths(await preview.innerText(), 'Round ' + number + ' preview');
      assert(message.includes('GET ' + toolPath(source.id)));
      assert(message.includes('POST /conversations/' + conversationId + '/review-replies'));
      assert(message.includes('./output/') && message.includes('Report.md'));
      assert.deepEqual([...message.matchAll(/^### Comment (\d+) · /gm)].map(match => Number(match[1])),
        comments.map(comment => comment.number));
      for (const { number, body, quote } of comments) {
        assert(message.includes(body) && message.includes(quote), 'Preview lost comment ' + number + ' or its quote');
        assert.equal(await dialog.getByRole('checkbox', { name: 'Comment ' + number, exact: true })
          .getAttribute('aria-checked'), 'true');
      }
      await visible(text(dialog, 'Conversation members will see the quoted text'));
      await preview.scrollIntoViewIfNeeded();
      await shot(current, 'round-' + number + '-preview');
      await dialog.locator('[data-review-send]').click();
      await hidden(dialog);
      const round = await wait('review round ' + number, async () =>
        (await view()).rounds.find(row => row.number === number && row.turn_id));
      assert.equal(round.conversation_id, conversationId);
      if (number === 1) await current.goto(conversationUrl);
      await finishTurn({ api, origin }, approvalPage, conversation, round.turn_id,
        { method: 'GET', path: toolPath(source.id) });
      const delivery = await collect(round.turn_id, expected);
      assert.notEqual(delivery.id, source.id);
      const next = await view();
      const complete = next.rounds.find(row => row.id === round.id);
      assert.deepEqual(complete.items.map(item => item.comment_id),
        comments.map(({ number }) => next.comments.find(row => row.number === number).id));
      assert.deepEqual(complete.items.map(item => item.outcome), number === 1 ? ['fixed', 'question'] : ['fixed']);
      return delivery;
    }
    const secondFile = await send(1, firstFile, [
      { number: 1, body: dispatchComment, quote: dispatch },
      { number: 2, body: pickupComment, quote: pickup },
    ], second, revisedPage);
    assert.equal(await openFile(revisedPage, secondFile, '03-second-file-card'), reviewPath,
      'The new Report.md opened a different review');
    current = revisedPage;
    review = current.locator('[data-result-review]');
    content = current.locator('[data-review-content]');
    panel = current.locator('[data-review-panel]');
    const loaded = await view();
    assert.deepEqual(loaded.revisions.map(row => row.source_id), [firstFile.id, secondFile.id]);
    if (width === 1440 && !withdraw) {
      assert.equal((await request(reviewPath + '/revisions/2', 200, member.headers)).text, second);
      await request(reviewPath + '/revisions/2', 404, outsider.headers);
    }
    for (const [index, quote, revised, line, position] of [
      [0, dispatch, movedDispatch, 11, 'changed'],
      [1, pickup, pickup, 21, 'moved'],
    ]) {
      const comment = loaded.comments[index];
      assert.equal(comment.anchor.quote, quote);
      assert.equal(comment.anchor.start, line);
      assert.equal(comment.position_state, position);
      assert.equal(comment.position.quote, revised);
      assert.equal(comment.position.start, line + 2);
      assert.equal(comment.position.end, line + 2);
      assert.equal(comment.position_revision_id, loaded.revisions.at(-1).id);
      await visible(blockText(content, revised, '[data-source-start="' + (line + 2) + '"][data-review-commented]'));
    }
    await shot(current, '04-relocated');
    await selectComments(2);
    await visible(text(card(1).locator('[data-review-reply="1"]'), 'Moved dispatch to Thursday.'));
    await visible(text(card(2).locator('[data-review-reply="1"]'), 'What is the Saturday pickup cutoff?'));
    await button(card(1), 'Resolve').click();
    await visible(button(panel, 'Resolved (1)'));
    await button(card(2), 'Reopen').click();
    await card(2).getByRole('textbox', { name: 'What still needs to change', exact: true }).fill(clarification);
    await button(card(2), 'Reopen').click();
    await visible(text(state(2, 'open'), clarification));
    await shot(current, '05-resolved-reopened');

    if (withdraw) {
      await button(card(2), 'Resolve').click();
      await visible(button(panel, 'Resolved (2)'));
      await selectContent();
      await addComment(summary, 'Check the summary.', 3);
      await selectComments(3);
      await visible(text(card(3), summary));
      await button(card(3), 'Resolve').click();
      await visible(button(panel, 'Resolved (3)'));
      await selectContent();
      await review.locator('[data-review-open-accept]').click();
      const accept = current.locator('[data-review-accept-dialog]');
      assert(await accept.locator('[data-review-accept-confirm]').isEnabled());
      await shot(current, '06-before-withdraw');
      await button(accept, 'Cancel').click();
      await hidden(accept);
      // People can only withdraw what they wrote, so no request withdraws an Agent's file. The review
      // still has to hide one that is withdrawn, as a file shared by a person's message can be.
      assert.equal(Number(harness.db.prepare('UPDATE ai_chat_messages SET retracted_at = ?, version = version + 1 WHERE id = CAST(? AS INTEGER)')
        .run(Date.now(), secondFile.message.id).changes), 1);
      // An idle page looks every 15 seconds.
      await text(review, 'This version was withdrawn and can no longer be read.').waitFor({ state: 'visible', timeout: 25000 });
      await hidden(content);
      await hidden(review.locator('[data-review-open-accept]'));
      await selectComments(3);
      const resolved = button(panel, 'Resolved (3)');
      if (await resolved.getAttribute('aria-expanded') === 'false') await resolved.click();
      await visible(text(card(3), 'The quoted version was withdrawn'));
      assert.equal(await text(review, summary).count(), 0);
      assert.equal(await text(review, movedDispatch).count(), 0);
      const redacted = await view();
      assert.deepEqual(redacted.hidden_revisions, [2]);
      assert.equal(redacted.comments[0].position, null);
      assert.equal(redacted.comments[2].anchor, null);
      assert.equal(redacted.comments[2].position, null);
      assert.equal(redacted.comments[0].anchor.quote, dispatch);
      await request(reportPath(secondFile.id), 404);
      await request(reviewPath + '/revisions/2', 404);
      assert.equal((await request(reviewPath + '/revisions/1', 200)).text, original);
      const messages = (await api(conversation)).messages;
      assert(messages.find(row => row.id === secondFile.message.id).retracted_at);
      assert(!messages.find(row => row.id === firstFile.message.id).retracted_at);
      await request(reviewPath + '/decisions', 409, auth, {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ version: redacted.version, decision: 'accept', revision_id: loaded.revisions.at(-1).id }),
      });
      await shot(current, '07-withdrawn');
      await review.getByRole('combobox', { name: 'Version', exact: true }).selectOption('1');
      await visible(blockText(content, dispatch));
      await shot(current, '08-original-still-visible');
    } else {
      await selectContent();
      const thirdFile = await send(2, secondFile, [{ number: 2, body: clarification, quote: pickup }], third, page);
      const load = button(review, 'New version available. Load');
      const revised = blockText(content, cutoff);
      await wait('third revision or load action', async () => await revised.isVisible()
        || (await load.isVisible() && await load.isEnabled({ timeout: 500 }).catch(() => false)), 20000);
      // The page can load the version by itself at any moment, which removes the button.
      if (!await revised.isVisible() && await load.isVisible()) await load.click({ timeout: 3000 }).catch(() => {});
      await visible(revised);
      assert.deepEqual((await view()).revisions.map(row => row.source_id), [firstFile.id, secondFile.id, thirdFile.id]);
      await selectComments(2);
      await visible(text(card(2).locator('[data-review-reply="1"]'), 'What is the Saturday pickup cutoff?'));
      await visible(text(card(2).locator('[data-review-reply="2"]'), 'Added the Saturday pickup cutoff.'));
      await visible(text(card(2), cutoff));
      await button(card(2), 'Resolve').click();
      await visible(button(panel, 'Resolved (2)'));
      await selectContent();
      await review.locator('[data-review-open-accept]').click();
      const accept = current.locator('[data-review-accept-dialog]');
      await shot(current, '06-accept');
      await accept.locator('[data-review-accept-confirm]').click();
      await hidden(accept);
      await visible(text(review, 'Version 3 was accepted'));
      const accepted = await view();
      assert.equal(accepted.id, initial.id);
      assert.equal(accepted.state, 'accepted');
      assert.equal(accepted.accepted_revision_id, accepted.revisions.at(-1).id);
      assert(accepted.comments.every(row => row.state === 'resolved'));
      await hidden(review.locator('[data-review-open-accept], [data-review-open-send], [data-review-add]'));
      await shot(current, '07-accepted');
    }

    await Promise.all(responses);
    await Promise.all(context.pages().map(opened => opened.close()));
    await api(conversation, undefined, 'DELETE');
    await request(reviewPath, 404);
    await request(reviewPath + '/revisions/1', 404);
    console.log('PASS ' + width + 'px file ' + (withdraw ? 'withdrawal' : 'lifecycle'));
  } finally {
    await Promise.all(responses);
    await context.close();
    failures.push(...errors.map(error => width + 'px browser error: ' + error));
  }
}

await acceptance(async harness => {
  const role = await harness.api(harness.root + '/roles', { name: 'File reviewer', permissions: ['conversations.read'] });
  const reader = await harness.member('report-reader', role.id);
  const member = { id: reader.id, headers: await reader.login() };
  const nonMember = await harness.member('report-outsider', role.id);
  const outsider = { headers: await nonMember.login() };
  const failures = [];
  // The withdrawal is made in SQLite; other databases run everything else.
  for (const [width, withdraw] of [...widths.map(width => [width, false]), ...(harness.db ? [[1440, true]] : [])]) {
    try { await reviewFile(harness, width, member, outsider, failures, withdraw); }
    catch (error) { failures.push(width + 'px ' + (withdraw ? 'withdrawal' : 'flow') + ': ' + (error.stack ?? error)); }
  }
  assert.equal(failures.length, 0, failures.join('\n'));
  console.log('PASS result review file. Screenshots: ' + output);
}, {}, {
  codexFixture: { file: 'result-review-codex.mjs', version: 'codex-cli 0.0.0-review-fixture', extend: extendResultReviewCodex },
  registrationEnabled: true,
  agentPermissions: ['conversations.read'],
  timeout: 540000,
});
