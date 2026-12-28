/**
 * Browser acceptance with the real Server, Runner and a stand-in Codex CLI.
 * npm run e2e -- live-output-ui -- --live-output-seconds 600
 */
import assert from 'node:assert/strict';
import { access, readFile, writeFile } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { builtBinary } from '../lib/env.mjs';

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  for (const name of ['ferry-server', 'ferry-runner']) await access(builtBinary(name));
  process.argv.push('--live-output-ui');
  // The probe owns the isolated server and Runner lifecycle.
  void import('./probe-conversation-latency.mjs');
}

export async function verifyLiveOutput({ origin, context, api, root, agent, records }, wait, seconds) {
  const samples = seconds * 10;
  const maxDelayMs = 2500;
  const { id } = await api(root + '/conversations', { agent_id: agent.id, title: 'Live command output' });
  const room = root + '/conversations/' + id;
  await writeFile(join(records, 'plan.json'), JSON.stringify({ 1: { lead_ms: 0, live_output_samples: samples, live_output_delay_ms: maxDelayMs } }));
  const page = await context.newPage();
  const connections = [];
  const outputReads = [];
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => {
    const url = new URL(request.url());
    if (request.resourceType() === 'eventsource') connections.push(url);
    else if (url.pathname.endsWith('/step-outputs') || url.searchParams.has('output')) outputReads.push(url.pathname);
  });
  await page.addInitScript(() => {
    const probe = window.commandOutputProbe = { received: {}, painted: {}, blank: 0, held: null, moved: 0, maxStreams: 0 };
    const Native = window.EventSource;
    const openStreams = new Set();
    window.EventSource = class extends Native {
      constructor(url, options) {
        super(url, options);
        openStreams.add(this);
        probe.maxStreams = Math.max(probe.maxStreams, openStreams.size);
        const remember = rows => {
          for (const item of rows) {
            for (const [marker] of item.text.matchAll(/live-sample-\d{4}/g)) {
              probe.received[marker] ??= Date.now();
            }
          }
        };
        this.addEventListener('step_outputs', event => remember(JSON.parse(event.data)));
        this.addEventListener('events', event => remember(JSON.parse(event.data).step_outputs ?? []));
      }
      close() {
        openStreams.delete(this);
        super.close();
      }
    };
    const observe = () => {
      const pane = document.querySelector('[data-execution-step="t:live-command"] [data-step-output]');
      if (pane) {
        probe.pane ??= pane;
        if (probe.held) {
          if (pane.scrollTop !== probe.held.top || pane.textContent !== probe.held.text) probe.moved++;
        } else if (pane.hasAttribute('data-live-output')) {
          for (const [marker] of pane.textContent.matchAll(/live-sample-\d{4}/g)) {
            probe.painted[marker] ??= Date.now();
          }
        }
      } else if (probe.pane) {
        probe.blank++;
      }
      requestAnimationFrame(observe);
    };
    requestAnimationFrame(observe);
  });
  try {
    await page.goto(origin + '/en-US' + room);
    const box = page.getByLabel('Message', { exact: true });
    await box.fill('probe-turn-1');
    await page.getByRole('button', { name: /^Send \((?:Ctrl\+)?Enter\)$/ }).click();
    const step = page.locator('[data-step][data-execution-step="t:live-command"]');
    if (!await step.count()) {
      const timeline = page.locator('[data-node-timeline] > button[aria-expanded="false"]').last();
      await Promise.any([
        timeline.waitFor({ timeout: 2000 }).then(() => timeline.click()),
        step.waitFor({ timeout: 2000 }),
      ]);
    }
    await step.locator('button[aria-expanded="false"]').first().click();
    const pane = step.locator('[data-step-output]');
    await pane.waitFor({ timeout: 5000 });
    const live = connections.filter(url => url.pathname.endsWith('/live') && url.searchParams.has('output'));
    assert.equal(live.length, 1);
    assert.deepEqual(JSON.parse(live[0].searchParams.get('output'))[0][1], ['live-command']);
    await page.waitForFunction(() => Object.keys(window.commandOutputProbe.received).length >= 40);
    await pane.evaluate(element => {
      assertScrollAtEnd(element);
      function assertScrollAtEnd(target) {
        if (target.scrollHeight <= target.clientHeight || target.scrollHeight - target.scrollTop - target.clientHeight > 2) {
          throw new Error('live command output did not follow the end');
        }
      }
    });
    const place = await pane.evaluate(element => {
      element.scrollTop = 16;
      element.dispatchEvent(new Event('scroll'));
      const probe = window.commandOutputProbe;
      probe.held = { top: element.scrollTop, text: element.textContent };
      return { ...probe.held, at: Object.keys(probe.received).length };
    });
    await page.waitForFunction(at => Object.keys(window.commandOutputProbe.received).length >= at + 40, place.at);
    assert.deepEqual(await pane.evaluate(element => ({ top: element.scrollTop, text: element.textContent })),
      { top: place.top, text: place.text });
    const resumed = await pane.evaluate(element => {
      element.scrollTop = element.scrollHeight;
      element.dispatchEvent(new Event('scroll'));
      window.commandOutputProbe.held = null;
      return Date.now();
    });
    await page.waitForFunction(() => document.querySelector('[data-step][data-execution-step="t:live-command"] [data-step-output]')?.textContent.includes('final command output'), undefined, { timeout: (seconds + 15) * 1000 });
    const seen = await pane.evaluate(element => {
      const { received, painted, pane, blank, moved, maxStreams } = window.commandOutputProbe;
      return { received, painted, same: element === pane, blank, moved, maxStreams, text: element.textContent,
        live: element.hasAttribute('data-live-output'), distanceFromEnd: element.scrollHeight - element.clientHeight - element.scrollTop };
    });
    assert(seen.same, 'the final output replaced the scrolling element');
    assert.equal(seen.blank, 0, 'the output pane disappeared after it was first shown');
    assert.equal(seen.live, false, 'the finished output is still marked live');
    assert.equal(seen.moved, 0, 'the reading place moved while live output continued');
    assert(seen.distanceFromEnd <= 2, 'the reader jumped away from the end when final output arrived');
    assert.equal(seen.maxStreams, 1);
    assert.deepEqual(outputReads, []);
    assert(!seen.text.includes('LATE_OUTPUT'));
    const record = await wait('CLI record', async () => {
      try { return JSON.parse(await readFile(join(records, '1.json'), 'utf8')); } catch { return undefined; }
    });
    assert.equal(record.items.length, samples);
    const elapsed = record.items.at(-1)[1] - record.items[0][1];
    assert(Math.abs(elapsed - seconds * 1000) <= 1000, 'the CLI missed 1 MB/s over the measurement window');
    const windowStart = record.items[place.at - 1][1] - 1000;
    const delays = record.items.map(([marker, sent]) => {
      const painted = sent < windowStart || sent > resumed + 600;
      const appeared = painted ? seen.painted[marker] : seen.received[marker];
      assert(Number.isFinite(appeared), `${marker} was never ${painted ? 'painted' : 'delivered'} ` +
        `(SSE received: ${Number.isFinite(seen.received[marker])}, sent ${record.items.at(-1)[1] - sent} ms before last sample)`);
      return appeared - sent;
    }).sort((a, b) => a - b);
    const p95 = delays[Math.ceil(delays.length * .95) - 1], max = delays.at(-1);
    if (p95 > 1200 || max > maxDelayMs) {
      const deliveryDelays = record.items
        .map(([marker, sent]) => seen.received[marker] - sent)
        .filter(Number.isFinite)
        .sort((a, b) => a - b);
      const deliveryP95 = deliveryDelays[Math.ceil(deliveryDelays.length * .95) - 1];
      assert.fail(JSON.stringify({ p95, max, deliveryP95, delivered: deliveryDelays.length }));
    }
    const history = await api(room + '/events?after=0');
    const events = history.items.filter(row => row.event.item_id === 'live-command');
    assert.deepEqual(events.map(row => row.event.state), ['running', 'finished']);
    assert(!events[0].event.output);
    assert(!JSON.stringify(history).includes('LATE_OUTPUT'));
    const completion = await api(room + '/events/' + events[1].sequence);
    assert(completion.event.output.text.endsWith('end of command output\n'));
    assert(completion.event.output.text.includes(record.items.at(-1)[0]));
    assert(!completion.event.output.text.includes('LATE_OUTPUT'));
    assert.deepEqual(errors, []);
    return { samples: delays.length, p95, max };
  } finally {
    await page.close();
  }
}
