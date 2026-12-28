import assert from 'node:assert/strict';
import { join } from 'node:path';
import { wait } from './conversation-stream.mjs';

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

async function capture(page, width, step, layout, output, cardSelector) {
  await page.screenshot({ path: join(output, `${width}-${step}.png`), animations: 'disabled', timeout: 10000 });
  const problems = await page.evaluate(({ width, cardSelector }) => {
    const defects = [];
    const viewport = document.documentElement.clientWidth;
    if (Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) > viewport) {
      defects.push(`horizontal page scroll at viewport ${viewport}`);
    }
    const review = document.querySelector('[data-result-review]') ?? (cardSelector && document.querySelector(cardSelector));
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
  }, { width, cardSelector });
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
  const expected = operation ? ` or request ${operation.method} ${operation.path}` : '';
  const ready = await wait(`turn ${turnId} to finish${expected}`, async () => {
    const row = await turn();
    if (!row) return;
    if (terminal.has(row.state)) return { row };
    const pending = Object.entries(row.decisions ?? {}).filter(([id, decision]) =>
      decision.decision === null && !decision.resolved && !answered.has(id));
    if (pending.length) return { pending };
  }, 30000);
  if (ready.pending) {
    assert(operation, 'Unexpected approval request');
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
    await button(card, 'Allow').click();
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
    assert.fail(`Agent turn ${turnId} ended as ${done.state}: ${JSON.stringify({
      error: done.error, errorKey: done.error_key, events,
    })}`);
  }
}

export { blockText, browserErrors, button, capture, finishTurn, hidden, keyboardComment, text, visible };
