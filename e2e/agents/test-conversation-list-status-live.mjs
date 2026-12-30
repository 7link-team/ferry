/** Follow real Runner work from SQLite through the HTTP list into Chromium. */
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const output = await evidence('conversation-list-status-live');
const approvalPlan = marker => ({
  lead_ms: 0, tail_ms: 0,
  approvals: [{ marker, gap_ms: 0 }],
  fragments: [{ marker: 0, text: 'Synthetic list status reply' }], interval_ms: 0,
});
const labels = { queued: 'Queued', running: 'Running', waiting: 'Waiting' };

await acceptance(async ({ api, db, root, origin, agent, host, runner, startRunner, member, pageFor, send }) => {
  assert(db, 'This acceptance needs the fixture SQLite database');
  const settings = await api('/platform/settings/1');
  await api('/platform/settings/1', {
    version: settings.version,
    registration_enabled: settings.registration_enabled,
    resource_limits: { conversation_concurrent_runs: 1 },
  }, 'PATCH');
  assert.equal((await api('/platform/settings/1')).resource_limits.conversation_concurrent_runs, 1);

  const [model] = (await api(root + '/ai-models')).items;
  await api(root + '/ai-models/' + model.id, {
    name: model.name, kind: 'cli', runtime: 'codex', models: model.models, default_model: model.default_model,
    hosts: [host.id], host_mode: 'fixed', state: model.state, version: model.version,
  }, 'PATCH');
  assert.equal((await api(root + '/ai-models/' + model.id)).host_mode, 'fixed');
  const role = await api(root + '/roles', { name: 'Conversation status reader', permissions: ['conversations.read'] });
  const included = await member('status-reader', role.id);
  const omitted = await member('outside-room', role.id);
  const other = await api('/workspaces', { name: 'Status isolation', slug: 'status-isolation' });

  const endpoint = root + '/conversations';
  async function create(title, options) {
    const { id } = await api(endpoint, { title, agent_id: agent.id, ...options });
    return { id, title, path: endpoint + '/' + id };
  }
  const anchor = await create('Status acceptance overview');
  const group = await create('Status acceptance group', { kind: 'group', member_ids: [included.id], agent_ids: [agent.id] });
  const queued = await create('Status acceptance queued');
  const reconnecting = await create('Status acceptance reconnect');
  const page = await pageFor();
  const pageUrl = origin + '/en-US' + anchor.path;
  await page.goto(pageUrl);
  const list = page.getByRole('navigation', { name: 'Conversation list' });
  const link = room => list.getByRole('link', { name: new RegExp(room.title) });
  await link(group).waitFor();

  const observations = [];
  const turnRow = db.prepare(`SELECT CAST(turn.id AS TEXT) AS id, turn.state
    FROM ai_turns AS turn LEFT JOIN ai_chat_turns AS link ON link.id=turn.id
    WHERE turn.conversation_id=? AND COALESCE(link.message_id, turn.id)=CAST(? AS INTEGER)`);
  async function observe(room, message, state) {
    const persisted = await wait(room.title + ' SQLite ' + state, () => {
      const row = turnRow.get(room.id, message.id);
      return row?.state === state && row;
    });
    const expected = labels[state] ? state : undefined;
    const row = await wait(room.title + ' HTTP ' + state, async () => {
      const summary = (await api(endpoint)).items.find(item => item.id === room.id);
      return summary && summary.work_status === expected && summary;
    });
    assert.equal(Object.hasOwn(row, 'work_status'), Boolean(expected));
    const badge = link(room).locator('[data-conversation-work-status]');
    if (expected) {
      await link(room).locator(`[data-conversation-work-status="${expected}"]`).waitFor();
      assert.equal(await badge.textContent(), labels[state]);
    } else {
      await badge.waitFor({ state: 'detached' });
      await link(room).waitFor();
    }
    assert.equal(page.url(), pageUrl, 'The list should change without opening the room');
    observations.push({ conversation: room.id, turn: persisted.id, state: persisted.state,
      work_status: row.work_status ?? null, pending: row.pending, unread: row.unread });
    return { turn: persisted.id, row };
  }
  async function pending(room, turn) {
    return wait(room.title + ' Runner approval', async () => {
      const { turns } = await api(room.path);
      const current = turns.find(row => row.id === turn);
      return Object.entries(current?.decisions ?? {}).find(([, decision]) => decision.decision === null)?.[0];
    });
  }
  const finish = (room, turn, request_id) => api(`${room.path}/turns/${turn}/decisions`, { request_id, allow: false });
  const listFor = async (person, path = endpoint) => {
    const headers = await person.login();
    return fetch(origin + '/api' + path, { headers, signal: AbortSignal.timeout(5000) });
  };

  // Hold the only execution slot with a real Codex fixture approval.
  const first = await api(group.path + '/messages', { prompt: 'probe-turn-1', targets: [agent.id], client_id: crypto.randomUUID() });
  const running = await observe(group, first, 'running');
  const gate = await pending(group, running.turn);
  const second = await send(queued.path, approvalPlan('queued-status'));
  const staged = await observe(queued, second, 'queued');
  assert.equal(turnRow.get(group.id, first.id).state, 'running');
  const groupSummary = (await api(endpoint)).items.find(row => row.id === group.id);
  assert.equal(groupSummary.pending, 1);
  await link(group).locator('[data-pending-badge]').waitFor();
  assert.equal(await link(group).locator('[data-pending-badge]').textContent(), '1');

  const memberList = await listFor(included);
  assert.equal(memberList.status, 200);
  const groupForMember = (await memberList.json()).items.find(row => row.id === group.id);
  assert.equal(groupForMember?.work_status, 'running');
  assert(groupForMember.unread > 0, 'The group work status should not replace unread messages');
  const outsiderList = await listFor(omitted);
  assert.equal(outsiderList.status, 200);
  assert(!(await outsiderList.json()).items.some(row => row.id === group.id || row.id === queued.id));
  const otherList = await listFor(included, `/workspaces/${other.id}/conversations`);
  assert.equal(otherList.status, 404);
  await otherList.body?.cancel();
  await page.screenshot({ path: join(output, 'queued-and-running.png') });

  await finish(group, running.turn, gate);
  await observe(group, first, 'completed');
  const resumed = await observe(queued, second, 'running');
  await finish(queued, resumed.turn, await pending(queued, resumed.turn));
  assert.equal((await observe(queued, second, 'completed')).turn, resumed.turn);

  const exited = once(runner, 'exit', { signal: AbortSignal.timeout(8000) });
  assert(runner.kill());
  await exited;
  await wait('fixture Runner offline', async () => (await api(root + '/nodes/' + host.id)).state === 'offline', 30000);
  const third = await send(reconnecting.path, approvalPlan('reconnected-status'));
  const waiting = await observe(reconnecting, third, 'waiting');
  await page.screenshot({ path: join(output, 'waiting-for-runner.png') });
  const replacement = await startRunner();
  await wait('same fixture Runner online', async () => {
    assert.equal(replacement.exitCode, null);
    return (await api(root + '/nodes/' + host.id)).state === 'online';
  }, 30000);
  assert.equal((await observe(reconnecting, third, 'running')).turn, waiting.turn);
  await finish(reconnecting, waiting.turn, await pending(reconnecting, waiting.turn));
  assert.equal((await observe(reconnecting, third, 'completed')).turn, waiting.turn);
  await page.screenshot({ path: join(output, 'completed.png') });
  await writeFile(join(output, 'states.json'), JSON.stringify({ list: '/api' + endpoint, web: '/en-US' + endpoint,
    capacity: { limit: 1, running: running.turn, queued: staged.turn, pending: groupSummary.pending },
    permissions: { included: 200, memberUnread: groupForMember.unread, omitted: 200, otherWorkspace: 404 },
    observations }, null, 2) + '\n');
  console.log('PASS real Runner, committed SQLite state, HTTP list, browser polling, and room/workspace isolation');
}, { 1: approvalPlan('capacity-status') }, { registrationEnabled: true });
