// Live reproduction of suspected goal defects (TC-GOAL-134, TC-GOAL-155, TC-GOAL-164) on an isolated SQLite server.
// Usage: npm run e2e -- goal-teams
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, writeFile, open } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { request as pwRequest } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';

const out = await evidence('goal-teams');
const work = await mkdtemp(join(tmpdir(), 'ferry-goaldef-'));
const l = createServer(); await new Promise(d => l.listen(0, '127.0.0.1', d));
const bind = `127.0.0.1:${l.address().port}`; await new Promise(d => l.close(d));
const origin = `http://${bind}`;
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const k of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[k];
const log = await open(join(out, 'server.log'), 'w');
const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
const steps = [];
const ctx = () => pwRequest.newContext({ baseURL: origin, extraHTTPHeaders: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' } });
async function call(c, method, path, body, label) {
  const r = await c.fetch('/api' + path, { method, ...(body === undefined ? {} : { data: body }), timeout: 20000 });
  const text = await r.text(); let json = null; try { json = JSON.parse(text); } catch {}
  steps.push({ label, method, path, request: body, status: r.status(), response: text.slice(0, 600) });
  return { status: r.status(), json, text };
}
const ok = async (...a) => { const r = await call(...a); if (r.status >= 300) throw new Error(`${a[4]}: ${r.status} ${r.text}`); return r.json; };

try {
  for (let i = 0; !(await fetch(origin + '/api/status').then(r => r.ok, () => false)); i++) {
    if (server.exitCode !== null || i > 400) throw new Error('server not ready'); await new Promise(d => setTimeout(d, 150));
  }
  const owner = await ctx(), u = await ctx(), v = await ctx();
  const token = (await readFile(join(work, 'setup-token'), 'utf8')).trim();
  await ok(owner, 'POST', '/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'goal-defects-pass-1', token }, 'setup');
  const ws = await ok(owner, 'POST', '/workspaces', { name: 'Goals', slug: 'goals', timezone: 'Asia/Kuala_Lumpur' }, 'workspace');
  const B = `/workspaces/${ws.id}`;
  const ids = {};
  for (const [c, n] of [[u, 'member-u'], [v, 'member-v']]) {
    await ok(c, 'POST', '/users', { name: n, email: `${n}@example.invalid`, password: 'goal-defects-pass-1' }, 'register ' + n);
    ids[n] = (await ok(c, 'GET', '/me', undefined, 'me')).user.id;
    await ok(c, 'POST', '/workspace-memberships', { code: (await ok(owner, 'GET', B + '/members/invitation', undefined, 'code')).code }, 'join ' + n);
  }
  ids.owner = (await ok(owner, 'GET', '/me', undefined, 'me')).user.id;
  const writer = await ok(owner, 'POST', B + '/roles', { name: 'Goal writer', permissions: ['okr.read', 'okr.write', 'collaboration.read'] }, 'role');
  for (const n of ['member-u', 'member-v']) {
    const m = (await ok(owner, 'GET', B + '/members', undefined, 'members')).items.find(x => x.email === `${n}@example.invalid`);
    await ok(owner, 'PATCH', `${B}/members/${m.id}`, { role_id: writer.id, version: m.version }, 'assign role ' + n);
  }
  const today = new Intl.DateTimeFormat('sv-SE', { timeZone: 'Asia/Kuala_Lumpur' }).format(new Date());
  const result = {};

  // --- D-ROSTER (TC-GOAL-164): a member who left the workspace blocks every roster save ---
  let team = await ok(owner, 'POST', B + '/okr-teams', { name: 'Platform' }, 'create team');
  let r = await ok(owner, 'PUT', `${B}/okr-teams/${team.id}/members`, { version: team.version, members: [{ user_id: ids['member-u'], team_role: 'manager' }, { user_id: ids['member-v'], team_role: 'member' }] }, 'roster u+v');
  const vm = (await ok(owner, 'GET', B + '/members', undefined, 'members')).items.find(x => x.email === 'member-v@example.invalid');
  await ok(owner, 'DELETE', `${B}/members/${vm.id}?version=${vm.version}`, undefined, 'remove member-v from workspace');
  const roster = await ok(owner, 'GET', `${B}/okr-teams/${team.id}/members`, undefined, 'roster after removal');
  result.roster_after_removal = roster.items;
  // What the UI does (GoalsPage.tsx:448): send back the stored roster with one role changed.
  const uiSave = await call(owner, 'PUT', `${B}/okr-teams/${team.id}/members`, { version: roster.version, members: roster.items.map(m => m.user_id === ids['member-u'] ? { ...m, team_role: 'member' } : m) }, 'UI-style roster save');
  // Workaround through the API only: omit the departed user.
  const apiSave = await call(owner, 'PUT', `${B}/okr-teams/${team.id}/members`, { version: roster.version, members: [{ user_id: ids['member-u'], team_role: 'member' }] }, 'API roster save without departed user');
  result.roster = { departed_listed: roster.items.some(m => m.user_id === ids['member-v']), ui_save_status: uiSave.status, ui_save_body: uiSave.text.slice(0, 200), api_save_status: apiSave.status };

  // --- D-TEAM-ARCHIVE (TC-GOAL-155): archiving a team hides its goals from their own owner ---
  team = (await ok(owner, 'GET', `${B}/okr-teams/${team.id}`, undefined, 'team')) ;
  const teamRow = team.item ?? team;
  const goal = await ok(u, 'POST', B + '/okr-objectives', { title: 'Team goal owned by u', description: '', owner_id: ids['member-u'], team_id: teamRow.id, scope: 'team', visibility: 'scoped', period_kind: 'quarter', anchor_date: today }, 'u creates team goal');
  const before = await call(u, 'GET', `${B}/okr-objectives/${goal.id}`, undefined, 'u reads own team goal before archive');
  const archiveTeam = await call(owner, 'PATCH', `${B}/okr-teams/${teamRow.id}`, { name: teamRow.name, state: 'archived', version: teamRow.version }, 'owner archives team');
  const after = await call(u, 'GET', `${B}/okr-objectives/${goal.id}`, undefined, 'u reads own team goal after archive');
  const listAfter = await call(u, 'GET', `${B}/okr-objectives`, undefined, 'u lists goals after archive');
  result.team_archive = { before: before.status, archive_team: archiveTeam.status, after: after.status, listed_after: listAfter.text.includes(goal.id) };

  // --- D-ARCHIVE-NOTE (TC-GOAL-134): the required archive note is not stored ---
  const g2 = await ok(owner, 'POST', B + '/okr-objectives', { title: 'Company goal', description: '', owner_id: ids.owner, team_id: '0', scope: 'company', visibility: 'scoped', period_kind: 'year', anchor_date: today }, 'company goal');
  const kr = await ok(owner, 'POST', `${B}/okr-objectives/${g2.id}/key-results`, { title: 'KR', measure_kind: 'increase', unit: '%', definition: 'd', baseline_value: '0', target_value: '10', goal_version: g2.version }, 'kr');
  const act = await ok(owner, 'POST', `${B}/okr-objectives/${g2.id}/transitions`, { to: 'active', version: kr.goal_version }, 'activate');
  const closed = await ok(owner, 'POST', `${B}/okr-objectives/${g2.id}/transitions`, { to: 'closed', version: act.version, note: 'CLOSE-NOTE-123' }, 'close');
  const noNote = await call(owner, 'POST', `${B}/okr-objectives/${g2.id}/transitions`, { to: 'archived', version: closed.version, note: '' }, 'archive without note');
  const arch = await call(owner, 'POST', `${B}/okr-objectives/${g2.id}/transitions`, { to: 'archived', version: closed.version, note: 'ARCHIVE-NOTE-456' }, 'archive with note');
  const detail = await call(owner, 'GET', `${B}/okr-objectives/${g2.id}`, undefined, 'goal detail after archive');
  const activity = await call(owner, 'GET', `${B}/activity?resource=okr-objectives`, undefined, 'activity');
  result.archive_note = { without_note: noNote.status, with_note: arch.status, note_in_detail: detail.text.includes('ARCHIVE-NOTE-456'), note_in_activity: activity.text.includes('ARCHIVE-NOTE-456'), close_note_in_detail: detail.text.includes('CLOSE-NOTE-123') };

  await writeFile(join(out, 'steps.json'), JSON.stringify({ ids, steps }, null, 1));
  await writeFile(join(out, 'result.json'), JSON.stringify(result, null, 1));
  console.log(JSON.stringify(result, null, 1));
} finally { server.kill(); }
