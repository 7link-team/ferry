/** A7: revoke seven kinds of live access under continuous output, including a paused reader. */
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { acceptance, wait } from '../lib/conversation-stream.mjs';

await acceptance(async ({ api, root, db, room, send, member, login, stream, status, agent }) => {
  const viewers = [];
  for (const name of ['removed', 'disabled', 'role']) viewers.push(await member(name));
  const [removed, disabled, role] = viewers;
  const denied = await api(root + '/roles', { name: 'No conversations', permissions: ['hosts.read'] });
  const path = await room(viewers.map(v => v.id)), id = path.split('/').at(-1);
  const token = name => api('/profile/tokens', { name, workspace_id: root.split('/').at(-1) });
  const bearer = t => ({ Authorization: 'Bearer ' + t.token });
  const other = await api('/workspaces', { name: 'Other', slug: 'other' });
  const foreign = '/workspaces/' + other.id + '/conversations/' + id;
  assert.equal(await status(foreign, 0, bearer(await token('scope'))), 403);
  const delegated = await room();
  await send(delegated, { requests: ['/conversations/' + delegated.split('/').at(-1) + '/events?after=0',
    '/conversations/' + delegated.split('/').at(-1) + '/changes?after=0'], lead_ms: 4000 });
  const results = await wait('delegated control and stream results', async () => {
    const list = (await api(delegated + '/events?after=0')).items.filter(x => x.event.type === 'platform_result');
    return list.length === 2 && list.map(x => x.event.result.status);
  });
  assert.deepEqual(results, [200, 403]);

  const change = (sql, ...params) => assert.equal(db.prepare(sql).run(...params).changes, 1);
  const cursor = () => db.prepare('SELECT next_sequence AS n FROM ai_conversations WHERE id=?').get(id).n;
  const membership = db.prepare('SELECT CAST(id AS TEXT) AS id FROM ai_chat_members WHERE conversation_id=? AND user_id=?').get(id, removed.id);
  const control = await login();
  const seen = new Map();
  async function check(name, headers, revoke, restore, paused = false) {
    const s = await stream(path, cursor(), headers);
    try {
      let first;
      do { first = await s.until('events'); } while (!first.page.items.some(x => x.event.type === 'text'));
      const at = await revoke();
      if (paused) await delay(1800);
      let last = -Infinity, count = 0;
      for (;;) {
        const frame = await s.read(5000);
        if (!frame) break;
        assert(Date.now() - at < 5000, name + ' stream still open');
        for (const item of frame.page?.items ?? []) {
          last = Math.max(last, (paused ? item.created_at : frame.at) - at);
          count++;
        }
      }
      const closed = Date.now() - at;
      const code = await status(path, cursor(), headers);
      console.log('A7', { name, closed_ms: closed, count, [paused ? 'last_created_ms' : 'last_received_ms']: count ? last : null, code });
      assert(last < 1000, name + ' received forbidden content');
      assert([401, 403, 404].includes(code), name + ' reconnect ' + code);
      seen.set(name, (seen.get(name) ?? 0) + 1);
    } finally { s.close(); restore?.(); }
  }
  // Bound the commit from below by request start. Never add response latency to the allowance.
  const commit = action => async () => { const at = Date.now(); await action(); return at; };
  const refresh = async () => {
    const viewer = await login();
    const s = await stream(path, cursor(), viewer.headers);
    try {
      await viewer.api('/sessions/refresh', {});
      const start = Date.now();
      while (!(await s.until('events')).page.items.some(x => x.created_at >= start + 1800)) {}
      console.log('A7 refresh uninterrupted_ms', Date.now() - start);
    } finally { s.close(); }
  };
  await api(path + '/messages', { prompt: 'probe-turn-1', targets: [agent.id], client_id: crypto.randomUUID() });
  await wait('continuous group output', () => cursor() >= 3);
  for (let round = 0; round < 20; round++) {
    const [logout, device, revoke, expiry] = await Promise.all([login(), login(), token('revoke-' + round), token('expiry-' + round)]);
    const current = (await device.api('/profile/sessions')).items.find(x => x.current);
    // The sign-in limit is not under test; this server is the script's own.
    db.prepare("DELETE FROM login_guards WHERE id LIKE 'login-%' OR id LIKE 'verify-%' OR id LIKE 'challenge-ip:%'").run();
    // Disabling an account deletes its sign-ins; enabling it again does not bring them back.
    if (round) disabled.headers = await disabled.login();
    const cases = [
      check('logout', logout.headers, commit(() => logout.api('/sessions', undefined, 'DELETE'))),
      check('device', device.headers, commit(() => api('/profile/sessions/' + current.id, undefined, 'DELETE'))),
      check('token', bearer(revoke), commit(() => api('/profile/tokens/' + revoke.id, undefined, 'DELETE'))),
      check('expiry', bearer(expiry), () => {
        const at = Date.now() + 150;
        change('UPDATE api_tokens SET expires_at=? WHERE id=?', at, expiry.id);
        return at;
      }),
      check('removed', removed.headers, commit(() => change('DELETE FROM ai_chat_members WHERE id=?', membership.id)),
        () => change('INSERT INTO ai_chat_members (id,workspace_id,conversation_id,user_id) VALUES (?,?,?,?)', membership.id, root.split('/').at(-1), id, removed.id)),
      check('disabled', disabled.headers, commit(() => change('UPDATE users SET active=0 WHERE id=?', disabled.id)),
        () => change('UPDATE users SET active=1 WHERE id=?', disabled.id)),
      check('role', role.headers, commit(() => change('UPDATE workspace_members SET role_id=? WHERE id=?', denied.id, role.memberId)),
        () => change('UPDATE workspace_members SET role_id=? WHERE id=?', role.roleId, role.memberId)),
    ];
    if (!round) cases.push(refresh(), check('paused', control.headers, commit(() => control.api('/sessions', undefined, 'DELETE')), null, true));
    await Promise.all(cases);
    const end = Date.now();
    await wait('writer still producing after revocations', () => db.prepare('SELECT 1 FROM ai_events WHERE conversation_id=? AND created_at>?').get(id, end));
  }
  console.log('A7', Object.fromEntries(seen), { delegated: results, crossWorkspace: 403 });
  assert.equal([...seen.values()].filter(n => n === 20).length, 7);
}, { 1: { lead_ms: 100, interval_ms: 80, tail_ms: 0,
  fragments: Array.from({ length: 1500 }, (_, i) => ({ marker: i, text: 'r' + i })) } });
