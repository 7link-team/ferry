/** Verify worktree diff reviews and their request bodies in Chromium at four widths and in both color schemes. */
import assert from 'node:assert/strict';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';
import { browserErrors, button, capture, hidden, text, visible } from '../lib/result-review-browser.mjs';

const workspace = '1';
const reviewId = '40';
const endpoint = `/api/workspaces/${workspace}/result-reviews/${reviewId}`;
const createdAt = 1798300800000;
const path = 'src/warehouse/dispatch.ts';
const replacement = 'src/warehouse/replacement.ts';
const binary = 'static/map.png';
const omitted = 'static/oversized.txt';
const filler = Array.from({ length: 8 }, (_, index) => ({
  path: `fixtures/omitted-${index}.txt`, status: 'deleted', binary: false, omitted: 'response_limit',
}));
const oldLines = ['old dispatch time', 'old pickup time', 'old cutoff time'];
const newLines = ['new dispatch time', 'new pickup time', 'new cutoff time', 'updated carrier', 'updated schedule'];
const longLine = 'schedule'.repeat(72);
const patch = [
  `diff --git a/${path} b/${path}`,
  `--- a/${path}`,
  `+++ b/${path}`,
  '@@ -1,5 +1,7 @@',
  ' warehouse schedule',
  ...oldLines.map(value => '-' + value),
  ...newLines.map(value => '+' + value),
  ' ' + longLine,
].join('\n') + '\n';
const snapshots = [
  {
    base_oid: '1'.repeat(40), result_oid: '2'.repeat(40), truncated: true,
    files: [
      { path, status: 'modified', binary: false, patch },
      { path: binary, status: 'added', binary: true, omitted: 'binary' },
      { path: omitted, status: 'modified', binary: false, omitted: 'file_limit' },
      ...filler,
    ],
  },
  {
    base_oid: '1'.repeat(40), result_oid: '3'.repeat(40), truncated: false,
    files: [{
      path: replacement, status: 'added', binary: false,
      patch: `diff --git a/${replacement} b/${replacement}\n--- /dev/null\n+++ b/${replacement}\n@@ -0,0 +1,2 @@\n+replacement dispatch\n+replacement pickup\n`,
    }],
  },
];
const selections = [
  { side: 'old', start: 2, end: 2, quote: oldLines[0], body: 'Confirm the old dispatch time.' },
  { side: 'old', start: 2, end: 4, quote: oldLines.join('\n'), body: 'Explain the previous schedule.' },
  { side: 'new', start: 4, end: 4, quote: newLines[2], body: 'Confirm the new cutoff time.' },
  { side: 'new', start: 4, end: 6, quote: newLines.slice(2).join('\n'), body: 'Verify the updated schedule.' },
];
const revision = index => ({
  id: String(101 + index), number: index + 1, source_id: '0',
  content_hash: String(index + 1).repeat(64), truncated: snapshots[index].truncated,
  created_at: createdAt, created_by: '1',
});
const emptyList = { items: [], total: 0, page: 1, page_size: 20 };

async function stubApi(page) {
  const writes = [];
  const keys = new Set();
  const routeErrors = [];
  const review = {
    id: reviewId, subject_kind: 'worktree', subject_id: '20', title: 'Warehouse schedule',
    conversation_id: '30', state: 'open', accepted_revision_id: '0', version: 1,
    created_at: createdAt, created_by: '1', revisions: [revision(0)], comments: [], rounds: [],
    capabilities: { write: true, send: true, complete_item: false },
    turn_state: '', source_changed: null, hidden_revisions: [],
  };
  await page.route('**/api/**', async route => {
    const request = route.request();
    const url = new URL(request.url());
    const method = request.method();
    const json = (value, status = 200) => route.fulfill({ json: value, status });
    try {
      if (url.pathname === '/api/setup') return json({ required: false });
      if (url.pathname === '/api/me') return json({
        user: { id: '1', name: 'Reviewer', email: 'reviewer@example.invalid', is_superadmin: false },
        workspaces: [{
          id: workspace, name: 'Demo', slug: 'demo', role_name: 'Owner', permissions: ['conversations.read'],
        }],
      });
      if (url.pathname.endsWith('/preferences')) return json({ default_page_size: 20, dictionaries: {} });
      if (!url.pathname.startsWith(endpoint)) return json(emptyList);
      const suffix = url.pathname.slice(endpoint.length);
      if (method === 'GET' && !suffix) {
        if (url.searchParams.get('known_version') !== String(review.version)) return json(review);
        const { version, turn_state, source_changed, hidden_revisions } = review;
        return json({ version, turn_state, source_changed, hidden_revisions, unchanged: true });
      }
      if (method === 'GET' && /^\/revisions\/[12]$/.test(suffix)) {
        const number = Number(suffix.at(-1));
        assert(number <= review.revisions.length, 'Read a snapshot before loading it');
        return json(snapshots[number - 1]);
      }
      const body = request.postDataJSON();
      if (method === 'POST' && suffix === '/comments') {
        const { side, start, end, quote, body: draft } = selections[review.comments.length];
        const number = review.comments.length + 1;
        assert.match(body.client_key, /^[\da-f-]{36}$/i);
        assert(!keys.has(body.client_key), 'Reused a comment creation key');
        keys.add(body.client_key);
        const place = { path, side, start, end };
        assert.deepEqual(body, { client_key: body.client_key, revision_id: '101', anchor: place, body: draft });
        const anchor = { v: 1, ...place, quote };
        const comment = {
          id: String(200 + number), number, body: draft, state: 'open', version: 1, anchor_kind: 'lines',
          anchor_revision_id: '101', anchor, position_revision_id: '101', position_state: 'exact', position: anchor,
          created_at: createdAt, created_by: '1', created_by_name: 'Reviewer',
        };
        review.comments.push(comment);
        review.version++;
        writes.push('comment');
        return json(comment, 201);
      }
      if (method === 'POST' && suffix === '/revisions') {
        assert.deepEqual(body, { version: 5 });
        assert.equal(review.revisions.length, 1);
        const next = revision(1);
        review.revisions.push(next);
        review.comments = review.comments.map(comment => ({
          ...comment, version: comment.version + 1, position_revision_id: next.id,
          position_state: 'lost', position: { reason: 'removed' },
        }));
        review.version++;
        writes.push('revision');
        return json({ revision: next, comments: review.comments }, 201);
      }
      if (method === 'PATCH' && /^\/comments\/20[1-4]$/.test(suffix)) {
        const comment = review.comments.find(item => suffix.endsWith(item.id));
        assert.equal(comment.position_revision_id, '102');
        assert.equal(comment.state, 'open');
        assert.deepEqual(body, { version: comment.version, state: 'resolved' });
        comment.state = 'resolved';
        comment.version++;
        review.version++;
        writes.push('resolve');
        return json(comment);
      }
      if (method === 'POST' && suffix === '/decisions') {
        assert(review.comments.every(comment => comment.state === 'resolved'));
        assert.deepEqual(body, { version: 10, decision: 'accept', revision_id: '102', complete_item: false });
        review.state = 'accepted';
        review.accepted_revision_id = body.revision_id;
        review.version++;
        writes.push('accept');
        return json({ id: reviewId, state: review.state, accepted_revision_id: review.accepted_revision_id, version: review.version });
      }
      assert.fail(`Unexpected ${method} ${url.pathname}`);
    } catch (error) {
      routeErrors.push(error);
      return json({ error: 'Fixture rejected the request' }, 500);
    }
  });
  return { routeErrors, writes };
}

async function tabTo(page, locator, fromEnd = false) {
  await visible(locator);
  // Saving a comment moves focus to its card, after the diff in document order.
  const key = fromEnd ? 'Shift+Tab' : await locator.evaluate(element => {
    const active = document.activeElement;
    return active && (active.compareDocumentPosition(element) & Node.DOCUMENT_POSITION_PRECEDING) ? 'Shift+Tab' : 'Tab';
  });
  const seen = new Set();
  for (let i = 0; i < 70; i++) {
    const focused = await locator.evaluate(element => element === document.activeElement);
    if (focused) {
      assert(await locator.evaluate(element => element.matches(':focus-visible')), 'Keyboard focus is not visible');
      return;
    }
    seen.add(await page.evaluate(() => {
      const element = document.activeElement;
      return [element?.tagName, element?.getAttribute('aria-label'), element?.textContent?.trim().slice(0, 45)].join(' ');
    }));
    await page.keyboard.press(key);
  }
  assert.fail(`${key} never reached ${locator}. Focus visited: ${[...seen].join(' | ')}`);
}

async function checkReview(browser, origin, output, width, colorScheme, failures) {
  const desktop = width >= 1200;
  const phone = width < 768;
  const keyboardOnly = desktop && colorScheme === 'dark';
  const context = await browser.newContext({
    viewport: { width, height: desktop ? 900 : 780 }, colorScheme, hasTouch: !desktop,
  });
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  const errors = [];
  browserErrors(page, errors);
  const { routeErrors, writes } = await stubApi(page);
  const press = key => page.keyboard.press(key);
  const activate = async (locator, fromEnd = false) => {
    if (keyboardOnly) {
      await tabTo(page, locator, fromEnd);
      await press('Enter');
    } else if (desktop) await locator.click();
    else await locator.tap();
  };
  const shot = step => capture(page, width, `${colorScheme}-${step}`, failures, output);
  const review = page.locator('[data-result-review]');
  const panel = page.locator('[data-review-panel]');
  const filesToggle = review.locator('[data-review-files-toggle]');
  const file = value => page.locator(`[data-review-diff-file=${JSON.stringify(value)}]`);
  const line = (side, number) => page.locator(`[data-review-diff-side="${side}"][data-review-diff-line="${number}"]`);
  const editor = page.getByRole('textbox', { name: 'New comment', exact: true });
  const card = number => panel.getByRole('article', { name: 'Comment ' + number, exact: true });

  async function openFile(name) {
    if (!desktop) await activate(filesToggle);
    await activate(file(name));
    if (!desktop) await hidden(file(name));
  }

  async function showComments(count) {
    const name = 'Comments (' + count + ')';
    if (phone) await activate(review.getByRole('tab', { name, exact: true }));
    else if (!desktop && !await panel.isVisible()) await activate(button(review, name));
    await visible(panel);
  }
  async function showContent() {
    if (phone) await activate(review.getByRole('tab', { name: 'Content', exact: true }));
    else if (!desktop && await panel.isVisible()) {
      await press('Escape');
      await hidden(panel);
    }
    await visible(review.locator('[data-review-scroll]'));
  }

  async function select({ side, start, end }) {
    const first = line(side, start);
    const last = line(side, end);
    if (keyboardOnly) {
      const roving = review.locator('[data-review-diff-line][tabindex="0"]');
      await tabTo(page, roving);
      let focused = page.locator('[data-review-diff-line]:focus');
      if (await focused.getAttribute('data-review-diff-side') !== side) {
        await press(side === 'new' ? 'ArrowRight' : 'ArrowLeft');
        focused = page.locator('[data-review-diff-line]:focus');
      }
      assert.equal(await focused.getAttribute('data-review-diff-side'), side);
      await press('Home');
      for (let number = 1; number < start; number++) await press('ArrowDown');
      assert.equal(await focused.getAttribute('data-review-diff-line'), String(start));
      for (let number = start; number < end; number++) await press('Shift+ArrowDown');
      await press('Enter');
    } else {
      if (desktop && side === 'old' && start !== end) {
        await first.scrollIntoViewIfNeeded();
        await last.scrollIntoViewIfNeeded();
        const from = await first.boundingBox();
        const to = await last.boundingBox();
        await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
        await page.mouse.down();
        await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 6 });
        await page.mouse.up();
      } else {
        if (desktop) await activate(first);
        else await first.tap({ position: { x: 30, y: 12 } });
        if (start !== end) {
          if (desktop) await last.click({ modifiers: ['Shift'] });
          else await last.tap({ position: { x: 30, y: 12 } });
        }
      }
      await visible(first.and(page.locator('[data-review-selected]')));
      await visible(last.and(page.locator('[data-review-selected]')));
      await activate(page.locator('[data-review-add]:visible'));
    }
  }

  try {
    await page.goto(`${origin}/en-US/workspaces/${workspace}/result-reviews/${reviewId}`);
    await visible(review.locator('[data-review-truncated]'));
    await visible(text(review.locator('[data-review-truncated]'), 'Only part of the diff is shown.'));
    await page.waitForFunction(scheme => getComputedStyle(document.documentElement).colorScheme === scheme, colorScheme);
    assert.equal(await page.locator('[data-review-diff-line]').count(), 0, 'Closed files must not render');
    if (desktop) {
      const sections = review.locator('aside');
      assert.equal(await sections.count(), 2, 'Desktop should show the file list and comment columns');
      assert.equal((await sections.last().boundingBox()).width, 360);
    }

    if (!keyboardOnly) {
      if (!desktop) await activate(filesToggle);
      const search = page.getByRole('searchbox', { name: 'Search changed files' });
      await visible(search);
      await search.fill('OVERSIZED');
      assert.equal(await page.locator('[data-review-diff-file]').count(), 1);
      await visible(file(omitted));
      await search.fill('');
      if (!desktop) await activate(file(binary));
    }

    if (desktop) await openFile(binary);
    await visible(text(review, 'Binary file. No text diff is available.'));
    assert.equal(await page.locator('[data-review-diff-line]').count(), 0);
    await shot('binary');
    await openFile(omitted);
    await visible(text(review, 'This file is too large to show its diff.'));
    assert.equal(await page.locator('[data-review-diff-line]').count(), 0);
    await openFile(path);
    await visible(line('new', 4));
    if (desktop) {
      await visible(text(file(path), 'Modified'));
      await visible(text(file(path), 'Changed lines: 8'));
      await visible(text(file(binary), 'Added'));
      await visible(text(file(filler[0].path), 'Deleted'));
    }
    await shot('diff');
    if (phone) {
      const wrap = review.locator('[data-review-diff-wrap]');
      const codeScrollsHorizontally = () => review.locator('[data-review-diff]')
        .evaluate(element => element.scrollWidth > element.clientWidth);
      assert.equal(await wrap.isChecked(), true, 'Phone should wrap code by default');
      assert.equal(await codeScrollsHorizontally(), false);
      await activate(wrap);
      assert.equal(await wrap.isChecked(), false);
      assert.equal(await codeScrollsHorizontally(), true);
      await shot('horizontal-code');
      await activate(wrap);
      assert.equal(await wrap.isChecked(), true);
    }

    for (const [index, selection] of selections.entries()) {
      await select(selection);
      await visible(editor);
      if (keyboardOnly) {
        await page.waitForFunction(() => document.activeElement?.matches('[data-review-composer] textarea'));
        await page.keyboard.type(selection.body);
      } else await editor.fill(selection.body);
      if (index === 1 && !desktop) {
        await press('Escape');
        await hidden(editor);
        await activate(button(review, 'Continue your comment'));
        await visible(editor);
        assert.equal(await editor.inputValue(), selection.body);
      }
      if (index === 1) await shot('composer');
      if (keyboardOnly) await press('Control+Enter');
      else await activate(button(page.locator('[data-review-composer]'), 'Save comment'));
      await hidden(editor);
      await showComments(index + 1);
      await visible(text(card(index + 1), selection.body));
      await showContent();
      await visible(line(selection.side, selection.start).and(page.locator('[data-review-commented]')));
    }

    await openFile(binary);
    await showComments(4);
    await activate(button(card(1), `${path} · Old side · Line 2`));
    await visible(line('old', 2).and(page.locator('[data-review-active]')));
    assert(await line('old', 2).evaluate(element => element === document.activeElement), 'Jump should focus the comment position');
    if (desktop) await visible(text(file(path), 'Comments: 4'));

    await activate(review.locator('[data-review-load-current]'));
    const showNewest = review.locator('[data-review-new-version]');
    await visible(showNewest);
    await visible(line('old', 2));
    await activate(showNewest);
    await hidden(showNewest);
    await hidden(review.locator('[data-review-truncated]'));
    await openFile(replacement);
    await visible(text(review, '+replacement dispatch'));
    await showComments(4);
    const lost = card(1);
    await visible(text(lost, 'Position lost'));
    await visible(lost.and(page.locator('[data-review-lost] article')));
    await visible(text(lost, 'The quoted text is no longer in this version.'));
    await visible(text(lost, oldLines[0]));
    await shot('lost-comments');
    for (let number = 1; number <= 4; number++) {
      await activate(button(card(number), 'Resolve'));
      await hidden(button(card(number), 'Resolve'));
    }
    await showContent();

    const accept = review.locator('[data-review-open-accept]');
    await visible(accept.and(button(review, 'Accept version 2')));
    await activate(accept, true);
    const dialog = page.locator('[data-review-accept-dialog]');
    await visible(text(dialog, 'Code is not committed or merged'));
    await shot('accept');
    await activate(dialog.locator('[data-review-accept-confirm]'));
    await hidden(dialog);
    await visible(text(review, 'Version 2 was accepted'));
    await visible(text(review, '+replacement dispatch'));
    assert.equal(await line('new', 1).getAttribute('tabindex'), null);
    assert.deepEqual(writes, [...selections.map(() => 'comment'), 'revision', ...selections.map(() => 'resolve'), 'accept']);
    assert.deepEqual(routeErrors, []);
    assert.deepEqual(errors, []);
  } catch (failure) {
    throw new AggregateError([failure, ...routeErrors, ...errors.map(message => new Error(message))],
      `Review failed at ${width}px in the ${colorScheme} scheme`);
  } finally {
    await context.close();
  }
}

const output = await evidence('result-review-diff-ui');
const site = await servePage(process.env.FERRY_UI_ORIGIN);
const failures = [];
try {
  const browser = await launchBrowser();
  try {
    for (const width of [1440, 900, 390, 320]) {
      for (const colorScheme of ['light', 'dark']) {
        await checkReview(browser, site.origin, output, width, colorScheme, failures);
        console.log(`PASS review flow ${width}px ${colorScheme}`);
      }
    }
  } finally {
    await browser.close();
  }
} finally {
  await site.close();
}
assert.deepEqual(failures, [], 'Review layout defects');
console.log(`Screenshots: ${output}`);
