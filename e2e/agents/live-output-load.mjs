/** T135 V11. Use real authenticated readers and the server's SQL metric callback. */
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { openStream, percentile } from '../lib/conversation-stream.mjs';

const TURNS = 5;
const VIEWERS_PER_TURN = 2;
const COMMANDS = ['load-command-1', 'load-command-2'];
const DURATION_MS = 600_000;
const MAX_VIEWER_GAP_MS = 5000;
const MONITOR = '/platform/monitor/database';

async function cookie(context) {
  const { cookies } = await context.storageState();
  return cookies.filter(cookie => cookie.path === '/').map(cookie => `${cookie.name}=${cookie.value}`).join('; ');
}

async function createViewers(stage, clients) {
  const { api, root, newClient, clientApi } = stage;
  const { version } = await api('/platform/settings/1');
  await api('/platform/settings/1', { version, registration_enabled: true, conversation_introduction_enabled: false }, 'PATCH');
  const role = await api(`${root}/roles`, { name: 'Load probe viewer', permissions: ['conversations.read'] });
  const viewers = [];
  for (let index = 0; index < TURNS * VIEWERS_PER_TURN; index++) {
    const context = await newClient();
    clients.push(context);
    const viewerApi = clientApi(context);
    const name = `Load viewer ${index + 1}`, email = `load-viewer-${index + 1}@example.invalid`;
    await viewerApi('/users', { name, email, password: crypto.randomUUID() });
    const { code } = await api(`${root}/members/invitation`);
    await viewerApi('/workspace-memberships', { code });
    const row = (await api(`${root}/members`)).items.find(member => member.email === email);
    assert(row, `workspace membership missing for ${name}`);
    await api(`${root}/members/${row.id}`, { version: row.version, role_id: role.id }, 'PATCH');
    viewers.push({ id: row.user_id, headers: { Cookie: await cookie(context), Accept: 'text/event-stream' },
      streams: 0, commands: Object.fromEntries(COMMANDS.map(id => [id, { sample: -1, updates: 0, last_at: null, max_gap_ms: 0 }])) });
  }
  assert.equal(new Set(viewers.map(viewer => viewer.id)).size, TURNS * VIEWERS_PER_TURN);
  return viewers;
}

async function subscribe(origin, room, viewer, signal) {
  let cursor = 0;
  function receive(rows, now) {
    for (const { turn_id, item_id, text } of rows ?? []) {
      assert.equal(String(turn_id), room.turn_id, 'viewer received output from another turn');
      const command = viewer.commands[item_id];
      assert(command, 'viewer received an unselected command');
      const samples = [...text.matchAll(new RegExp(`${item_id} sample-(\\d+) progress\\n`, 'g'))];
      const sample = Number(samples.at(-1)?.[1] ?? -1);
      if (sample <= command.sample) continue;
      if (command.last_at !== null) command.max_gap_ms = Math.max(command.max_gap_ms, now - command.last_at);
      command.sample = sample;
      command.updates++;
      command.last_at = now;
    }
  }
  const output = JSON.stringify([[room.turn_id, COMMANDS]]);
  while (!signal.aborted) {
    const opened = Date.now();
    const query = new URLSearchParams({ after: String(cursor), output });
    const stream = await openStream(`${origin}/api${room.path}/live?${query}`, viewer.headers, signal);
    viewer.streams++;
    try {
      cursor = stream.first.next;
      receive(stream.first.step_outputs, Date.now());
      let lastFrame = Date.now();
      while (!signal.aborted) {
        const frame = await stream.read(8000);
        if (!frame) {
          // Same reconnect delay as the EventSource response. The server caps each connection at 600 seconds.
          const now = Date.now();
          assert(now - opened >= 595_000, `live viewer ${viewer.id} disconnected after ${now - opened} ms; last frame ${now - lastFrame} ms ago; cursor ${cursor}`);
          await delay(1000, undefined, { signal });
          break;
        }
        lastFrame = frame.at;
        if (frame.event === 'events') {
          cursor = frame.page.next;
          receive(frame.page.step_outputs, frame.at);
        } else if (frame.event === 'step_outputs') receive(JSON.parse(frame.data), frame.at);
      }
    } finally { stream.close(); }
  }
}

function sqlMetrics(snapshot) {
  const normalized = snapshot.sql.map(row => ({ ...row, sql: row.template.replace(/["`]/g, '').toUpperCase() }));
  const count = predicate => normalized.reduce((total, row) => total + (predicate(row.sql) ? row.count : 0), 0);
  const readRows = normalized.filter(row => /^\s*(SELECT|WITH)\b/.test(row.sql));
  const reads = readRows.reduce((total, row) => total + row.count, 0);
  const writes = count(sql => /^\s*INSERT INTO AI_STEP_OUTPUTS\b/.test(sql));
  const skipped = snapshot.sql_skipped;
  const seconds = (snapshot.sampled_at - snapshot.sql_reset_at) / 1000;
  const rate = value => value / seconds;
  const activity = snapshot.conversation_sql;
  return {
    backend: snapshot.backend, seconds, sql_skipped: skipped,
    pool: snapshot.pool,
    read_statements: reads,
    most_frequent_reads: readRows.sort((a, b) => b.count - a.count).slice(0, 12)
      .map(({ template, count }) => ({ template, count })),
    step_output_selects: count(sql => /^\s*SELECT\b/.test(sql) && /\bFROM AI_STEP_OUTPUTS\b/.test(sql)),
    step_output_write_transactions: activity?.output_writes,
    lease_renewals: activity?.lease_renewals,
    read_interface_statements: activity?.reads,
    rate_per_second: { reads: rate(reads), reads_upper: rate(reads + skipped),
      output_write_statements: rate(writes), output_write_statements_upper: rate(writes + skipped),
      read_interface: rate(activity?.reads), output_writes: rate(activity?.output_writes) },
    ordinary_event_inserts: count(sql => /^\s*INSERT INTO AI_EVENTS\b/.test(sql)),
    housekeeping_deletes: count(sql => /^\s*DELETE FROM AI_STEP_OUTPUTS\b/.test(sql) && /\bNOT EXISTS\b/.test(sql)),
    terminal_output_deletes: count(sql => /^\s*DELETE FROM AI_STEP_OUTPUTS\b/.test(sql) && !/\bNOT EXISTS\b/.test(sql)),
    errors: snapshot.sql.filter(row => row.errors).map(({ template, errors }) => ({ template, errors })),
  };
}

export async function measureLiveOutputLoad(stage, wait, database, logs, result) {
  const { api, apiContext, origin, root, agent, records } = stage;
  const clients = [], readers = [], rooms = [], controller = new AbortController();
  const stop = () => writeFile(join(records, 'load-stop'), 'stop');
  let viewerError;
  result.plan = { turns: TURNS, commands_per_turn: COMMANDS.length, viewers: TURNS * VIEWERS_PER_TURN, seconds: DURATION_MS / 1000 };
  try {
    const viewers = await createViewers(stage, clients);
    const plan = Object.fromEntries(Array.from({ length: TURNS }, (_, index) =>
      [index + 1, { lead_ms: 0, live_output_load_interval_ms: 200 }]));
    await writeFile(join(records, 'plan.json'), JSON.stringify(plan));
    for (let index = 0; index < TURNS; index++) {
      const members = viewers.slice(index * VIEWERS_PER_TURN, (index + 1) * VIEWERS_PER_TURN);
      const room = await api(`${root}/conversations`, { kind: 'group', title: `Output load room ${index + 1}`,
        agent_id: agent.id, member_ids: members.map(viewer => viewer.id) });
      rooms.push({ path: `${root}/conversations/${room.id}`, token: index + 1, members });
    }
    const idle = await api(MONITOR);
    await api(rooms[0].path);
    const afterGet = await api(MONITOR);
    assert.equal(afterGet.instance_id, idle.instance_id, 'GET preflight changed instances');
    result.read_preflight = afterGet.conversation_sql?.reads - idle.conversation_sql?.reads;
    assert(result.read_preflight > 0, 'monitor did not count the authenticated conversation GET');

    for (const room of rooms) {
      await api(`${room.path}/messages`, { prompt: `probe-turn-${room.token}`, targets: [agent.id], client_id: crypto.randomUUID() });
    }
    for (const room of rooms) {
      room.turn_id = await wait(`turn ${room.token} booked`, async () => (await api(room.path)).turns[0]?.id);
      for (const viewer of room.members) {
        readers.push(subscribe(origin, room, viewer, controller.signal).catch(error => {
          if (!controller.signal.aborted) viewerError ??= error;
        }));
      }
    }
    await wait('both commands live for all ten viewers', () => {
      if (viewerError) throw viewerError;
      return viewers.every(viewer => Object.values(viewer.commands).every(command => command.updates >= 2));
    });

    const before = await api(MONITOR);
    assert.equal(before.backend.toLowerCase(), database, 'database backend');
    await api(`${MONITOR}/sql/reset`, { instance_id: before.instance_id });
    const start = Date.now(), elapsed = () => Date.now() - start;
    const requestTimes = [];
    const headers = { Cookie: await cookie(apiContext) };
    const atStart = viewers.map(viewer => Object.values(viewer.commands).map(command => command.updates));
    while (elapsed() < DURATION_MS) {
      if (viewerError) throw viewerError;
      const room = rooms[requestTimes.length % rooms.length];
      const began = performance.now();
      const response = await fetch(`${origin}/api${room.path}`, { headers, signal: AbortSignal.timeout(5000) });
      assert(response.ok, `ordinary read returned HTTP ${response.status}`);
      await response.json();
      requestTimes.push(performance.now() - began);
      await delay(Math.max(0, Math.min(1000 - (performance.now() - began), DURATION_MS - elapsed())));
    }
    const snapshot = await api(MONITOR);
    const measuredUntil = Date.now();
    result.sql = sqlMetrics(snapshot);
    result.ordinary_api = { samples: requestTimes.length, p95_ms: percentile(requestTimes, 95) };
    result.viewers = viewers.map(({ id, streams, commands }, index) => ({ id, streams,
      commands: Object.entries(commands).map(([id, command], commandIndex) => ({ id, sample: command.sample,
        updates: command.updates - atStart[index][commandIndex],
        max_gap_ms: Math.max(command.max_gap_ms, measuredUntil - command.last_at) })) }));

    controller.abort();
    await stop();
    result.turns = await Promise.all(rooms.map(async room => {
      const turn = await wait(`turn ${room.turn_id} ended`, async () => {
        const turn = (await api(room.path)).turns.find(turn => turn.id === room.turn_id);
        return turn && !['queued', 'running', 'stopping'].includes(turn.state) && turn;
      });
      const record = await readFile(join(records, `${room.token}.json`), 'utf8').catch(error => {
        if (error.code !== 'ENOENT') throw error;
        return null;
      });
      return { id: room.turn_id, state: turn.state, error: turn.error, producer: record && JSON.parse(record).load };
    }));
    const failures = /database (?:is )?(?:locked|busy)|sqlite_(?:busy|locked)|lock (?:wait )?timeout|deadlock|could not obtain lock|lease.{0,24}(?:expired|lost|timed? ?out)|leaselost/i;
    result.log_errors = (await Promise.all(logs.map(async ({ name, path }) => (await readFile(path, 'utf8'))
      .split(/\r?\n/).filter(line => failures.test(line)).map(line => ({ name, line }))))).flat();

    if (viewerError) throw viewerError;
    assert.equal(snapshot.instance_id, before.instance_id, 'SQL monitoring instance changed');
    assert(result.sql.seconds >= DURATION_MS / 1000, 'SQL metric window shorter than ten minutes');
    assert(result.sql.read_interface_statements >= result.sql.step_output_selects && result.sql.step_output_selects > 100,
      'read-interface metric did not cover the live output subscriptions');
    assert(result.sql.rate_per_second.read_interface <= 100, 'read interfaces exceeded 100 SQL reads/sec');
    assert(result.sql.rate_per_second.output_writes <= 5, 'live output exceeded 5 write transactions/sec');
    assert(result.sql.step_output_write_transactions > TURNS && result.sql.lease_renewals > TURNS,
      'monitor missed live snapshot transactions or lease renewals');
    assert.deepEqual(result.sql.errors, [], 'SQL errors during load');
    assert.deepEqual(result.log_errors, [], 'database lock or lease failures during load');
    assert(result.ordinary_api.samples >= 100 && result.ordinary_api.p95_ms <= 200, 'ordinary API latency exceeded 200 ms or too few samples');
    for (const viewer of result.viewers) for (const command of viewer.commands) {
      assert(command.updates >= 100 && command.max_gap_ms <= MAX_VIEWER_GAP_MS,
        `viewer ${viewer.id} lost ${command.id} during sustained output: ${JSON.stringify(command)}`);
    }
    for (const turn of result.turns) {
      assert.equal(turn.state, 'completed', `turn ${turn.id} failed: ${JSON.stringify(turn.error)}`);
      assert(turn.producer && turn.producer.first_at <= start && turn.producer.last_at - turn.producer.first_at >= DURATION_MS &&
        measuredUntil - turn.producer.last_at <= 1000 && turn.producer.max_gap_ms <= 1000,
      `turn ${turn.id} produced gaps or finished too early`);
    }
    console.log(`${snapshot.backend} live output load passed (${result.sql.seconds}s)`, result.sql.rate_per_second, result.ordinary_api);
  } catch (error) {
    result.failure_sql = await api(MONITOR).then(sqlMetrics).catch(() => null);
    result.failure_viewers = rooms.flatMap(room => room.members.map(({ id, streams, commands }) => ({ id, streams, commands })));
    throw error;
  } finally {
    controller.abort();
    if (rooms.length) await stop();
    await Promise.allSettled(readers);
    await Promise.allSettled(clients.map(client => client.dispose()));
  }
}
