/** A17: exercise first-frame restore, stable reading and live following in the Web conversation. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const site = await servePage(process.env.FERRY_UI_ORIGIN);
const shots = await evidence('conversation-continuity');
const room = '/workspaces/1/conversations/';
const path = id => '/en-US' + room + id;
const storageKey = 'conversation-reading-places';
const feed = '.conversation-feed';
const now = Date.now();
const ids = (first, last) => Array.from({ length: last - first + 1 }, (_, i) => first + i);
const message = (id, unread) => ({
  id: String(id), role: 'user', sender_name: 'Reader', owner_id: '5', created_at: now,
  prompt: 'Message ' + id + '\n' + (id === 23
    ? 'A long message that can be folded.\n'.repeat(48)
    : 'A paragraph that wraps on a narrow screen. '.repeat(8)),
  targets: [], mentions: [], unread: unread && id >= 29,
  attachments: id === 24 ? [{ name: 'late.png', file_id: '15', mime: 'image/png' }] : [],
  ...([22, 80].includes(id) ? { turn_id: String(id) } : {}),
});
const turn = {
  id: '80', agent_id: '20', message_id: '80', owner_id: '5', state: 'running',
  prompt: 'Stream the answer', attachments: [], decisions: {}, created_at: now, updated_at: now,
};
const node = {
  id: 'turn:80', kind: 'turn', parent: null, root_message_id: '80', turn_id: '80',
  agent_name: 'Builder', state: 'running', current: null, waiting: null, steps: 0, started_at: now, updated_at: now,
};
const earlierTurn = { ...turn, id: '22', message_id: '22' };
const earlierNode = { ...node, id: 'turn:22', turn_id: '22', root_message_id: '22' };
const summary = id => ({ id, title: id === '2' ? 'Reading fixture' : 'Second room', kind: 'private', state: 'active', agent_name: 'Builder' });
const offset = (page, id) => page.locator(feed).evaluate((scroller, id) =>
  scroller.querySelector(`[data-message-id="${id}"]`).getBoundingClientRect().top - scroller.getBoundingClientRect().top, id);
const distance = page => page.locator(feed).evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop);
const closeTo = (actual, expected, tolerance, label) =>
  assert(Math.abs(actual - expected) <= tolerance, `${label}: ${actual} expected ${expected} ± ${tolerance}`);
const paint = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));

async function fixture(browser, width, saved) {
  const context = await browser.newContext({ viewport: { width, height: 820 }, hasTouch: width < 1200 });
  const requests = [];
  let finalAnswer;
  let releaseImage;
  const image = new Promise(done => { releaseImage = done; });
  let imageRequested = false;
  await context.addInitScript(({ saved, storageKey }) => {
    if (saved && !localStorage.getItem(storageKey) && !sessionStorage.getItem('continuity-seeded')) {
      localStorage.setItem(storageKey, JSON.stringify([[['5', '1', '2'], saved]]));
      sessionStorage.setItem('continuity-seeded', '1');
    }
    const native = window.EventSource;
    window.EventSource = class {
      constructor(url, options) {
        if (!url.includes('/conversations/2/changes?')) return new native(url, options);
        window.continuityStream = new EventTarget();
        return Object.assign(window.continuityStream, { close() {} });
      }
    };
    window.firstFrames = [];
    window.firstUnreadAtRead = [];
    const fetch = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const url = new URL(input instanceof Request ? input.url : input, location.href);
      if (url.pathname.endsWith('/conversations/2/read')) {
        const feed = document.querySelector('.conversation-feed');
        const target = feed?.querySelector('[data-message-id="29"]');
        window.firstUnreadAtRead.push(target && getComputedStyle(feed).visibility === 'visible'
          ? target.getBoundingClientRect().top - feed.getBoundingClientRect().top
          : null);
      }
      return fetch(input, init);
    };
    let first = true;
    function sample() {
      const feed = document.querySelector('.conversation-feed');
      if (location.pathname.endsWith('/conversations/2') && feed?.clientHeight &&
          feed.querySelector('[data-message-id]') && getComputedStyle(feed).visibility === 'visible') {
        if (first) {
          const offsets = Object.fromEntries([...feed.querySelectorAll('[data-message-id]')].map(node =>
            [node.dataset.messageId, node.getBoundingClientRect().top - feed.getBoundingClientRect().top]));
          window.firstFrames.push(offsets);
          first = false;
        }
      } else first = true;
      requestAnimationFrame(sample);
    }
    requestAnimationFrame(sample);
  }, { saved, storageKey });
  await context.route('**/api/**', async route => {
    const url = new URL(route.request().url()), pathname = url.pathname;
    const match = /\/conversations\/(2|3)(?:\/(\w+))?$/.exec(pathname);
    let json = { items: [], total: 0, page: 1, page_size: 50 };
    if (pathname === '/api/me') json = {
      user: { id: '5', name: 'Reader', is_superadmin: false },
      workspaces: [{ id: '1', name: 'Fixture', slug: 'fixture', role_name: 'Owner',
        permissions: ['conversations.read', 'conversations.run'] }],
    };
    else if (pathname === '/api/setup') json = { required: false };
    else if (pathname.endsWith('/preferences')) json = { default_page_size: 20, dictionaries: {} };
    else if (pathname.endsWith('/conversations')) json = { ...json, items: ['2', '3'].map(summary), total: 2 };
    else if (pathname.endsWith('/files/15')) {
      imageRequested = true;
      await image;
      return route.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600"><rect width="400" height="600" fill="steelblue"/></svg>' });
    } else if (match) {
      const [, id, action] = match;
      if (!action) json = {
        ...summary(id), viewer_id: '5', owner_id: '5', can_manage: false, version: 1, revision_id: '1',
        members: [{ id: '5', name: 'Reader' }], agents: [],
        config: { name: 'Builder', runtime: 'api', model: 'fixture', cwd: '' },
        binding: null, turns: id === '2' ? [finalAnswer ? { ...turn, state: 'completed' } : turn] : [],
        messages: id === '2' && finalAnswer
          ? [...ids(41, 80).map(id => message(id, false)), { ...message(81, false), turn_id: '80', role: 'assistant', prompt: finalAnswer }]
          : (id === '2' ? ids(41, 80) : ids(90, 110)).map(id => message(id, !saved && id < 90)),
        last_read_id: id === '2' && !saved ? '28' : '80', has_earlier: id === '2',
      };
      else if (action === 'earlier') {
        const before = Number(url.searchParams.get('before'));
        requests.push(before);
        await new Promise(done => setTimeout(done, 120));
        const first = Math.max(1, before - 20);
        json = { messages: ids(first, before - 1).map(id => message(id, !saved)),
          turns: first <= 22 && before > 22 ? [earlierTurn] : [],
          has_earlier: first > 1, last_read_id: saved ? '80' : '28' };
      } else if (action === 'live' || action === 'events') {
        json = { nodes: id === '2' ? [finalAnswer ? { ...node, state: 'completed' } : node, earlierNode] : [],
          revision: finalAnswer ? '2' : '1', items: [], next: Number(url.searchParams.get('after')), has_more: false };
      } else if (action === 'queue') json = { enabled: false, items: [] };
      else if (action === 'read') { requests.push('read'); json = { ok: true }; }
    }
    await route.fulfill({ json });
  });
  return { context, requests, releaseImage, imageRequested: () => imageRequested,
    complete: answer => { finalAnswer = answer; } };
}

async function stream(page, first, count, mode, anchorId = '25') {
  const marker = 'final-words-' + first;
  const parts = ids(first, first + count - 1).map((sequence, index) =>
    'The streamed words remain readable as more lines arrive. '.repeat(6).slice(0, 322)
    + ` [${sequence}]` + (index % 5 === 4 ? '\n\n' : ' '));
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  const tasks = async () => (await cdp.send('Performance.getMetrics')).metrics.find(metric => metric.name === 'TaskDuration').value;
  const initial = await tasks();
  const result = await page.evaluate(async ({ first, parts, mode, anchorId, marker }) => {
    const feed = document.querySelector('.conversation-feed');
    const anchor = feed.querySelector(`[data-message-id="${anchorId}"]`);
    const answer = feed.querySelector(`[data-turn-id="${mode === 'reading' ? '22' : '80'}"]`);
    const geometry = () => mode === 'following' ? feed.scrollHeight - feed.clientHeight - feed.scrollTop :
      anchor.getBoundingClientRect().top - feed.getBoundingClientRect().top;
    const original = geometry();
    const longTasks = [];
    const observer = new PerformanceObserver(list => longTasks.push(...list.getEntries().map(entry => entry.duration)));
    observer.observe({ entryTypes: ['longtask'] });
    const nextFrame = () => new Promise(done => requestAnimationFrame(done));
    let max = 0, rendered = 0, previous = '';
    const measure = () => {
      max = Math.max(max, Math.abs(geometry() - original));
      const tail = answer.querySelector('[data-timeline-entry="text"] p:last-child')?.lastChild?.textContent?.slice(-20) ?? '';
      if (tail !== previous) { previous = tail; rendered++; }
    };
    const send = (sequence, event) => window.continuityStream.dispatchEvent(new MessageEvent('events', {
      data: JSON.stringify({ items: [{ sequence, turn_id: mode === 'reading' ? '22' : '80', event }], next: sequence, has_more: false }),
    }));
    const start = performance.now();
    let bytes = 0;
    for (const [index, text] of parts.entries()) {
      await nextFrame();
      measure();
      bytes += text.length;
      send(first + index, { type: 'text', item_id: 'answer', text });
    }
    send(first + parts.length, { type: 'text', item_id: 'answer', text: marker });
    send(first + parts.length + 1, { type: 'finished', state: 'completed' });
    await nextFrame();
    await nextFrame();
    measure();
    const markerNode = [...answer.querySelectorAll('[data-timeline-entry="text"] p')].find(node => node.textContent === marker);
    const box = markerNode?.getBoundingClientRect(), viewport = feed.getBoundingClientRect();
    observer.disconnect();
    return { max, bytes, rendered, duration: performance.now() - start, longest: Math.max(0, ...longTasks),
      final: !!box, visible: !!box && box.top >= viewport.top && box.bottom <= viewport.bottom + 1 };
  }, { first, parts, mode, anchorId, marker });
  const occupied = (await tasks() - initial) * 1000 / result.duration;
  await cdp.detach();
  closeTo(result.max, 0, mode === 'following' ? 1 : 2, mode + ' stream');
  assert(result.final, 'terminal event did not publish the last text');
  assert(result.rendered < count / 2, `rendered ${result.rendered} times for ${count} parts`);
  assert(result.longest <= 400 && occupied <= 0.4, JSON.stringify({ ...result, occupied }));
  if (mode === 'following') assert(result.visible, 'final words are below the viewport');
  console.log(mode, { ...result, occupied });
  return parts.join('') + marker;
}

const browser = await launchBrowser();
try {
  for (const width of [1440, 900, 390, 320]) {
    const { context, requests, releaseImage, imageRequested, complete } = await fixture(browser, width,
      { messageId: '25', offset: -13, following: false });
    const page = await context.newPage();
    try {
      await page.goto(site.origin + path('2'));
      await page.waitForFunction(() => window.firstFrames.length === 1);
      closeTo(await page.evaluate(() => firstFrames[0]['25']), -13, 8, width + ' first visible frame');
      assert.deepEqual(requests, [41], 'read or unnecessary history request before positioning');
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'horizontal page overflow');
      await page.screenshot({ path: join(shots, width + '.png') });

      if (width === 1440) {
        const other = await context.newPage();
        try {
          await other.goto(site.origin + path('2'));
          const scroller = other.locator(feed);
          await scroller.evaluate(node => { node.scrollTop += 350; });
          await other.waitForFunction(key => JSON.parse(sessionStorage.getItem(key) ?? '[]')
            .some(([scope, place]) => scope[2] === '2' && place.messageId !== '25'), storageKey);
          closeTo(await offset(page, '25'), -13, 2, 'another tab scrolled');
        } finally {
          await other.close();
        }
        await page.bringToFront();
      }

      const open = target => width < 1200 ? target.tap() : target.click();
      if (width < 768) await open(page.getByRole('button', { name: 'Conversation list' }));
      await open(page.getByRole('link', { name: /Second room/ }));
      await page.locator('[data-message-id="90"]').waitFor();
      if (width < 768) await open(page.getByRole('button', { name: 'Conversation list' }));
      await open(page.getByRole('link', { name: /Reading fixture/ }));
      await page.waitForFunction(() => firstFrames.length === 2);
      closeTo(await page.evaluate(() => firstFrames[1]['25']), -13, 8, width + ' switch first visible frame');

      const beforeImage = await offset(page, '25');
      await page.waitForFunction(() => !!document.querySelector('img[alt="late.png"]'), null);
      assert(imageRequested(), 'lazy image did not start');
      releaseImage();
      await page.waitForFunction(() => document.querySelector('img[alt="late.png"]')?.naturalHeight === 600);
      await paint(page);
      closeTo(await offset(page, '25'), beforeImage, 2, 'late image');

      const beforeResize = await offset(page, '25');
      await page.getByRole('textbox', { name: 'Message', exact: true }).focus();
      await page.setViewportSize({ width, height: 390 });
      await paint(page);
      closeTo(await offset(page, '25'), beforeResize, 2, 'keyboard height');
      await page.setViewportSize({ width: width < 768 ? 820 : width, height: width < 768 ? 430 : 820 });
      await paint(page);
      closeTo(await offset(page, '25'), beforeResize, 2, 'orientation or restored height');
      await page.setViewportSize({ width, height: 820 });
      await paint(page);

      if (width === 1440) {
        // Click through the DOM so Playwright does not first scroll the off-screen button into view.
        await page.getByRole('button', { name: 'Load earlier messages' }).evaluate(button => button.click());
        await page.locator('[data-message-id="1"]').waitFor({ state: 'attached' });
        closeTo(await offset(page, '25'), beforeResize, 2, 'prepended history');
        const fold = page.locator('[data-message-id="23"] button[aria-controls][aria-expanded]');
        for (const [from, to] of [['false', 'true'], ['true', 'false']]) {
          assert.equal(await fold.getAttribute('aria-expanded'), from);
          await fold.evaluate(button => button.click());
          await page.waitForFunction(to => document.querySelector('[data-message-id="23"] button[aria-expanded]')?.getAttribute('aria-expanded') === to, to);
          await paint(page);
          closeTo(await offset(page, '25'), beforeResize, 2, 'folding above the reading place');
        }
        await stream(page, 1, 200, 'reading');
        const latest = page.getByRole('button', { name: 'New messages below' });
        assert((await latest.boundingBox()).height >= 44);
        await page.getByRole('textbox', { name: 'Message', exact: true }).focus();
        for (let i = 0; i < 12 && !await latest.evaluate(button => document.activeElement === button); i++) {
          await page.keyboard.press('Shift+Tab');
        }
        assert(await latest.evaluate(button => document.activeElement === button), 'button is unreachable by keyboard');
        await page.keyboard.press('Enter');
        await paint(page);
        closeTo(await distance(page), 0, 1, 'keyboard button resumes following');
        assert(await page.locator(feed).evaluate(node => node === document.activeElement));
        await page.keyboard.press('ArrowUp');
        await page.waitForFunction(() => {
          const node = document.querySelector('.conversation-feed');
          return node.scrollHeight - node.clientHeight - node.scrollTop > 1;
        });
        await page.getByRole('button', { name: 'Latest messages' }).waitFor();
        assert(await page.locator(feed).evaluate(node => node === document.activeElement), 'ArrowUp moved focus out of the feed');
        await page.keyboard.press('End');
        await paint(page);
        await page.getByRole('button', { name: 'Latest messages' }).waitFor({ state: 'detached', timeout: 2000 });
        closeTo(await distance(page), 0, 1, 'End resumes following');
        await page.reload();
        await page.locator('[data-message-id="80"]').waitFor();
        await paint(page);
        closeTo(await distance(page), 0, 1, 'reload resumes following');
        complete(await stream(page, 1, 200, 'following'));
        await page.evaluate(() => window.continuityStream.dispatchEvent(new MessageEvent('changed')));
        const persisted = page.locator('[data-message-id="81"] [data-agent-text]').getByText('final-words-1', { exact: true });
        await persisted.waitFor({ state: 'attached' });
        await paint(page);
        const tailVisible = () => persisted.evaluate(node => {
          const message = node.getBoundingClientRect(), scroller = node.closest('.conversation-feed').getBoundingClientRect();
          return !node.closest('[inert]') && message.top >= scroller.top && message.bottom <= scroller.bottom + 1;
        });
        assert(await tailVisible(), 'the completed snapshot hid the final words');
        const disclosure = page.locator('[data-message-id="81"] [data-agent-text] button[aria-expanded]');
        await disclosure.click();
        assert.equal(await disclosure.getAttribute('aria-expanded'), 'false');
        await page.locator(feed).focus();
        await page.keyboard.press('ArrowUp');
        await page.getByRole('button', { name: 'Latest messages' }).waitFor();
        await page.keyboard.press('End');
        await paint(page);
        assert(await tailVisible(), 'resuming following left the completed answer folded');
      } else {
        await open(page.getByRole('button', { name: 'Latest messages' }));
      }
      await page.getByRole('textbox', { name: 'Message', exact: true }).focus();
      await page.setViewportSize({ width, height: 390 });
      await paint(page);
      closeTo(await distance(page), 0, 1, 'following with the keyboard open');
      console.log(width, 'first frame, switch, late image, keyboard height and orientation passed');
    } finally {
      releaseImage();
      await context.close();
    }
  }
  const { context, requests, releaseImage } = await fixture(browser, 390);
  try {
    const page = await context.newPage();
    releaseImage();
    await page.goto(site.origin + path('2'));
    await page.waitForFunction(() => firstFrames.length === 1);
    closeTo(await page.evaluate(() => firstFrames[0]['29']), 0, 8, 'first unread on a new device');
    await page.waitForFunction(() => firstUnreadAtRead.length > 0);
    const unreadAtRead = await page.evaluate(() => firstUnreadAtRead[0]);
    assert.equal(typeof unreadAtRead, 'number', 'reading position was visible when marking read');
    closeTo(unreadAtRead, 0, 8, 'first unread is positioned when marking read');
    assert.equal(requests[0], 41, 'unread history was requested before marking read');
    await page.goto(site.origin + path('3'));
    await page.locator('[data-message-id="90"]').waitFor();
    closeTo(await distance(page), 0, 1, 'no stored position and no unread opens at the end');
  } finally {
    await context.close();
  }
} finally {
  await browser.close();
  await site.close();
}
