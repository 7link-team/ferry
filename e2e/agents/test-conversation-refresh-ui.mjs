/** A8: time real approval, question and completion rendering and hold a live read across changed signals. */
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { acceptance, rows, percentile, wait } from '../lib/conversation-stream.mjs';

const selectors = { approval: '[data-pending-decision]', question: '[data-user-question]', finish: '[data-agent-text]' };

async function sample({ room, pageFor, origin, db, send, api }, kind, slow) {
  const path = await room(), page = await pageFor();
  const requests = new Set();
  let aborted = 0, completed = 0, delayed = 0, armed = false;
  try {
    await page.addInitScript(path => {
      const Native = window.EventSource;
      window.EventSource = class extends Native {
        constructor(url, options) {
          super(url, options);
          if (String(url).includes(path + '/changes?')) {
            window.changes = this;
            this.addEventListener('events', () => { window.connected = true; });
            this.addEventListener('changed', () => { window.changed = (window.changed || 0) + 1; });
          }
        }
      };
    }, path);
    if (slow) {
      page.on('requestfailed', r => { if (requests.has(r)) aborted++; });
      page.on('requestfinished', r => { if (requests.has(r)) completed++; });
      await page.route('**' + path + '/live?*', async route => {
        const hold = armed;
        if (hold) requests.add(route.request());
        const response = await route.fetch();
        if (hold) {
          delayed++;
          await delay(800);
        }
        await route.fulfill({ response });
      });
    }
    await page.goto(origin + '/en-US' + path, { waitUntil: 'domcontentloaded' });
    await page.getByLabel('Message', { exact: true }).waitFor();
    await page.waitForFunction(() => window.connected);
    armed = true;
    const turn = await send(path, { tool: kind, lead_ms: kind === 'question' ? 3500 : 500,
      approvals: kind === 'approval' ? [{ marker: 'acceptance', gap_ms: 0 }] : [] });
    if (slow) {
      await wait('in-flight live', () => delayed);
      await page.evaluate(async () => {
        for (let i = 0; i < 5; i++) {
          window.changes.dispatchEvent(new MessageEvent('changed', { data: 'overlap-' + i }));
          await new Promise(done => setTimeout(done, 100));
        }
      });
    }
    const selector = selectors[kind];
    const painted = await page.waitForFunction(([selector, kind]) => {
      const node = document.querySelector('.conversation-feed ' + selector);
      // The text shows while the turn still runs; it is finished when nothing says "Running" any more.
      if (!node || (kind === 'finish' && (!node.textContent.includes('complete-marker')
        || /\bRunning\b/.test(document.querySelector('.conversation-feed').innerText)))) return false;
      // A tall question card can extend under the fixed filters while its answer is reachable.
      const target = kind === 'question' ? node.querySelector('textarea') : node;
      if (!target) return false;
      const box = target.getBoundingClientRect();
      const top = document.elementFromPoint(box.left + box.width / 2, box.top + Math.min(12, box.height / 2));
      return top && target.contains(top) && Date.now();
    }, [selector, kind], { timeout: 10000 });
    const visible = await painted.jsonValue();
    const events = rows(db, path);
    const tool = events.find(x => x.event.type === 'tool' && x.event.item_id === 'before');
    assert(tool, kind + ' missing preceding tool');
    const state = db.prepare('SELECT state, updated_at FROM ai_turns WHERE id=?').get(turn.id);
    const trigger = kind === 'finish' ? state.updated_at : events.find(x => x.event.type === 'approval')?.created_at;
    assert(trigger >= tool.created_at, kind + ' invalid event order');
    assert(await page.evaluate(() => window.changed > 0), 'no changed received');
    const snapshot = (await api(path)).turns.find(t => t.id === turn.id);
    if (kind === 'finish') {
      assert.equal(state.state, 'completed');
      assert.equal(snapshot.state, 'completed');
    } else {
      const attr = kind === 'question' ? 'data-user-question' : 'data-pending-decision';
      const decision = snapshot.decisions[await page.locator(selector).getAttribute(attr)];
      assert(decision && decision.decision == null);
      assert.equal(decision.tool === 'ferry_ask_user', kind === 'question');
    }
    if (slow) {
      await wait('follow-up read after slow response', () => completed >= 2);
      assert.equal(aborted, 0, 'changed cancelled live read');
    }
    const ms = visible - trigger;
    console.log('A8', { kind, slow, tool_to_commit_ms: trigger - tool.created_at, visible_ms: ms, delayed, completed, aborted });
    assert(ms >= 0, 'render preceded commit');
    if (kind === 'approval') await page.getByRole('button', { name: 'Allow', exact: true }).click();
    return ms;
  } finally {
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await page.close();
  }
}

await acceptance(async env => {
  await Promise.all(Object.keys(selectors).map(async kind => {
    const values = [];
    for (let i = 0; i < 20; i++) values.push(await sample(env, kind, false));
    const p95 = percentile(values, 95);
    console.log('A8', { kind, samples: values.length, p95_ms: p95 });
    assert(p95 <= 500, kind + ' p95 above 500 ms');
    await sample(env, kind, true);
  }));
});
