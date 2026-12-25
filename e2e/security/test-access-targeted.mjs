// Targeted A/B retest of the rows acl-sweep.mjs left inconclusive (validation ran before authorization).
// Every request here carries a body that the owner can submit successfully, so the identity decides the status.
// Usage: npm run e2e -- access-targeted
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, writeFile, open } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { request as pwRequest } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';
import { inventory } from '../lib/inventory.mjs';

const out = await evidence('access-targeted');
const MARK = 'ACLT' + Date.now().toString(36);
const work = await mkdtemp(join(tmpdir(), 'ferry-aclt-'));
const l = createServer(); await new Promise(d => l.listen(0, '127.0.0.1', d));
const bind = `127.0.0.1:${l.address().port}`; await new Promise(d => l.close(d));
const origin = `http://${bind}`;
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const k of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[k];
const log = await open(join(out, 'server.log'), 'w');
const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
const rows = [];
const ctx = () => pwRequest.newContext({ baseURL: origin, extraHTTPHeaders: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' } });
async function call(c, method, path, body) {
  const r = await c.fetch('/api' + path, { method, ...(body === undefined ? {} : { data: body }), timeout: 20000 });
  const text = await r.text(); let json = null; try { json = JSON.parse(text); } catch {}
  return { status: r.status(), text, json };
}
async function must(c, method, path, body) {
  const r = await call(c, method, path, body);
  if (r.status >= 300) throw new Error(`${method} ${path} -> ${r.status} ${r.text.slice(0, 300)}`);
  return r.json;
}
// expect: array of acceptable statuses. Also records whether the marker leaked into the response.
async function check(id, who, c, method, path, body, expect, note = '') {
  const r = await call(c, method, path, body);
  rows.push({ id, who, method, path, status: r.status, expect, pass: expect.includes(r.status) && !(r.text.includes(MARK) && !expect.some(s => s < 300)), leaked: r.text.includes(MARK), note, body: r.text.slice(0, 200) });
  return r;
}

try {
  for (let i = 0; !(await fetch(origin + '/api/status').then(r => r.ok, () => false)); i++) {
    if (server.exitCode !== null || i > 400) throw new Error('server not ready'); await new Promise(d => setTimeout(d, 150));
  }
  const owner = await ctx(), viewer = await ctx(), outsider = await ctx(), alice = await ctx(), peer = await ctx();
  const token = (await readFile(join(work, 'setup-token'), 'utf8')).trim();
  await must(owner, 'POST', '/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'acl-sweep-password-1', token });
  const w1 = await must(owner, 'POST', '/workspaces', { name: 'W1', slug: 'w1', timezone: 'Asia/Kuala_Lumpur' });
  const B1 = `/workspaces/${w1.id}`;
  const users = {};
  for (const [c, n] of [[viewer, 'viewer'], [outsider, 'outsider'], [alice, 'alice'], [peer, 'peer']]) {
    await must(c, 'POST', '/users', { name: n, email: `${n}@example.invalid`, password: 'acl-sweep-password-1' });
    users[n] = (await must(c, 'GET', '/me')).user.id;
  }
  const code = (await must(owner, 'GET', B1 + '/members/invitation')).code;
  for (const c of [viewer, alice, peer]) await must(c, 'POST', '/workspace-memberships', { code });
  const roles = (await must(owner, 'GET', B1 + '/roles')).items;
  console.error(JSON.stringify(roles.map(r => ({ id: r.id, name: r.name, builtin: r.builtin, key: r.key, n: (r.permissions || []).length }))));
  const viewerRole = roles.find(r => /只读|Viewer|Read-only|Read only/i.test(r.name));
  const writer = await must(owner, 'POST', B1 + '/roles', { name: `${MARK} goal writer`, permissions: ['okr.read', 'okr.write', 'collaboration.read'] });
  for (const [n, role] of [['viewer', viewerRole.id], ['alice', writer.id], ['peer', writer.id]]) {
    const m = (await must(owner, 'GET', B1 + '/members')).items.find(x => x.email === `${n}@example.invalid`);
    await must(owner, 'PATCH', `${B1}/members/${m.id}`, { role_id: role, version: m.version });
  }
  const w3 = await must(outsider, 'POST', '/workspaces', { name: 'W3', slug: 'w3', timezone: 'UTC' });
  const B3 = `/workspaces/${w3.id}`;
  const today = new Intl.DateTimeFormat('sv-SE', { timeZone: 'Asia/Kuala_Lumpur' }).format(new Date());

  // --- W1 fixtures (owner) ---
  const dict = await must(owner, 'POST', B1 + '/dictionaries', { key: 'acl_dict', name: `${MARK} dict`, description: '', category: 'custom', value_type: 'text', value_json: JSON.stringify(MARK), version: 0 }).catch(async e => ({ error: String(e) }));
  const pg = await must(owner, 'POST', B1 + '/pipeline-groups', { name: `${MARK} pg`, description: '', target_kind: '', target_ref: '', requires_approval: false, version: 0 });
  const wg = await must(owner, 'POST', B1 + '/workflow-groups', { name: `${MARK} wg`, description: '', target_kind: '', target_ref: '', requires_approval: false, version: 0 });
  const i1 = await must(owner, 'POST', B1 + '/work-items', { kind: 'requirement', title: `${MARK} item 1` });
  const i2 = await must(owner, 'POST', B1 + '/work-items', { kind: 'requirement', title: `${MARK} item 2` });
  const team = await must(owner, 'POST', B1 + '/okr-teams', { name: `${MARK} team` });
  const company = await must(owner, 'POST', B1 + '/okr-objectives', { title: `${MARK} company goal`, description: '', owner_id: users.alice ? (await must(owner, 'GET', '/me')).user.id : '0', team_id: '0', scope: 'company', visibility: 'scoped', period_kind: 'year', anchor_date: today });
  // W3 fixtures (outsider owns W3, so it has every permission there).
  const i3 = await must(outsider, 'POST', B3 + '/work-items', { kind: 'requirement', title: 'outsider item' });

  // --- T1 cross-workspace IDOR with valid bodies: outsider in W3 using W1 ids -> 404 ---
  if (dict.id) {
    const d = await must(owner, 'GET', `${B1}/dictionaries/${dict.id}`);
    await check('XW-01', 'outsider', outsider, 'PATCH', `${B3}/dictionaries/${dict.id}`, { ...d, name: 'hijacked', version: d.version }, [403, 404]);
  }
  await check('XW-02', 'outsider', outsider, 'POST', `${B3}/pipeline-groups/${pg.id}/acl`, { user_id: users.outsider, role: 'view' }, [403, 404]);
  await check('XW-03', 'outsider', outsider, 'POST', `${B3}/workflow-groups/${wg.id}/acl`, { user_id: users.outsider, role: 'view' }, [403, 404]);
  await check('XW-04', 'outsider', outsider, 'PATCH', `${B3}/pipeline-groups/${pg.id}`, { name: 'hijacked', description: '', target_kind: '', target_ref: '', requires_approval: false, version: pg.version ?? 1 }, [403, 404]);
  await check('XW-05', 'outsider', outsider, 'POST', `${B3}/work-items/${i1.id}/links`, { kind: 'relates', target_id: i3.id }, [400, 403, 404], 'link W1 item to W3 item');
  await check('XW-06', 'outsider', outsider, 'POST', `${B3}/work-items/${i3.id}/links`, { kind: 'relates', target_id: i1.id }, [400, 403, 404], 'link W3 item to W1 item');
  await check('XW-07', 'outsider', outsider, 'POST', `${B3}/work-items/${i1.id}/worklogs`, { hours: 1, date: today, note: 'x' }, [403, 404]);
  await check('XW-08', 'outsider', outsider, 'PATCH', `${B3}/okr-teams/${team.id}`, { name: 'hijacked', state: 'active', version: team.version }, [403, 404]);
  await check('XW-09', 'outsider', outsider, 'PUT', `${B3}/okr-teams/${team.id}/members`, { version: team.version, members: [{ user_id: users.outsider, team_role: 'manager' }] }, [403, 404]);
  await check('XW-10', 'outsider', outsider, 'GET', `${B3}/okr-objectives/${company.id}`, undefined, [403, 404]);

  // --- Vertical: viewer (no okr.*) on goal writes with valid bodies -> 403/404 ---
  const goalBody = { title: `${MARK} viewer goal`, description: '', owner_id: users.viewer, team_id: '0', scope: 'personal', visibility: 'scoped', period_kind: 'quarter', anchor_date: today };
  await check('VT-01', 'viewer', viewer, 'POST', B1 + '/okr-objectives', goalBody, [403, 404]);
  await check('VT-02', 'viewer', viewer, 'POST', B1 + '/okr-teams', { name: 'viewer team' }, [403, 404]);
  await check('VT-03', 'viewer', viewer, 'PATCH', `${B1}/okr-teams/${team.id}`, { name: 'viewer edit', state: 'active', version: team.version }, [403, 404]);
  await check('VT-04', 'viewer', viewer, 'POST', `${B1}/okr-objectives/${company.id}/transitions`, { to: 'active', version: company.version }, [403, 404]);
  await check('VT-05', 'viewer', viewer, 'POST', `${B1}/okr-objectives/${company.id}/key-results`, { title: 'kr', measure_kind: 'increase', unit: '%', definition: 'd', baseline_value: '0', target_value: '1', goal_version: company.version }, [403, 404]);
  await check('VT-06', 'viewer', viewer, 'POST', `${B1}/pipeline-groups/${pg.id}/acl`, { user_id: users.viewer, role: 'all' }, [403, 404], 'self-grant');

  // --- Same-role A/B: alice and peer share the goal-writer role; alice's personal goal ---
  const personal = await must(alice, 'POST', B1 + '/okr-objectives', { ...goalBody, title: `${MARK} alice personal`, owner_id: users.alice });
  const kr = await must(alice, 'POST', `${B1}/okr-objectives/${personal.id}/key-results`, { title: `${MARK} alice kr`, measure_kind: 'increase', unit: '%', definition: 'd', baseline_value: '0', target_value: '1', goal_version: personal.version });
  await check('AB-01', 'peer', peer, 'GET', `${B1}/okr-objectives/${personal.id}`, undefined, [403, 404]);
  const list = await check('AB-02', 'peer', peer, 'GET', `${B1}/okr-objectives`, undefined, [200], 'list must not contain alice personal goal');
  rows.at(-1).pass = list.status === 200 && !list.text.includes(`${MARK} alice`);
  await check('AB-03', 'peer', peer, 'PATCH', `${B1}/okr-objectives/${personal.id}`, { ...goalBody, title: 'peer edit', owner_id: users.alice, version: kr.goal_version }, [403, 404]);
  await check('AB-04', 'peer', peer, 'POST', `${B1}/okr-objectives/${personal.id}/transitions`, { to: 'active', version: kr.goal_version }, [403, 404]);
  await check('AB-05', 'peer', peer, 'GET', `${B1}/okr-objectives/${personal.id}/key-results`, undefined, [403, 404]);
  await check('AB-06', 'peer', peer, 'POST', `${B1}/okr-key-results/${kr.item.id}/updates`, { observation_date: today, source: 's', actual_value: '1', client_id: 'peer', goal_version: kr.goal_version }, [403, 404]);
  await check('AB-07', 'peer', peer, 'GET', `${B1}/okr-key-results/${kr.item.id}/updates`, undefined, [403, 404]);
  const act = await check('AB-08', 'peer', peer, 'GET', `${B1}/activity?resource=okr-objectives`, undefined, [200, 403], 'activity must not reveal alice personal goal');
  rows.at(-1).pass = !act.text.includes(`${MARK} alice`);
  const dash = await check('AB-09', 'peer', peer, 'GET', `${B1}/dashboard`, undefined, [200, 403], 'dashboard must not reveal alice personal goal');
  rows.at(-1).pass = !dash.text.includes(`${MARK} alice`);
  await check('AB-10', 'peer', peer, 'GET', `${B1}/okr-objectives?parent_kr_id=${kr.item.id}`, undefined, [200, 403, 404], 'child lookup under a private KR');
  rows.at(-1).pass = !rows.at(-1).body.includes(`${MARK} alice`);
  // owner (okr.manage) should see it — positive control for the fixture.
  await check('AB-11', 'owner', owner, 'GET', `${B1}/okr-objectives/${personal.id}`, undefined, [200, 404], 'documents owner visibility of personal goals');

  // --- Platform admin vs. ordinary logged-in user: every /api/platform/* route -> 403/404 (footer is public) ---
  const routes = (await inventory(out)).routes.filter(r => r.path.startsWith('/api/platform/'));
  for (const r of routes.sort((a, b) => (a.method === 'DELETE') - (b.method === 'DELETE'))) {
    const m = r.method === 'ANY' ? 'GET' : r.method;
    const path = r.path.slice(4).replace(/\{[^}]+\}/g, w1.id);
    await check('PA-' + r.method + ' ' + r.path, 'peer', peer, m, path, m === 'GET' || m === 'DELETE' ? undefined : {}, r.path === '/api/platform/footer' ? [200] : [401, 403, 404]);
  }
  // W1 state unchanged by the denied attempts.
  const after = {
    team: await must(owner, 'GET', `${B1}/okr-teams/${team.id}`),
    pg: await must(owner, 'GET', `${B1}/pipeline-groups/${pg.id}`),
    links: await must(owner, 'GET', `${B1}/work-items/${i1.id}/links`).catch(e => String(e)),
    personal: await must(alice, 'GET', `${B1}/okr-objectives/${personal.id}`),
  };
  const unchanged = { team_name: after.team.name ?? after.team.item?.name, pg_name: after.pg.name ?? after.pg.item?.name, personal_title: after.personal.title ?? after.personal.item?.title, links: JSON.stringify(after.links).slice(0, 300) };
  await writeFile(join(out, 'results.json'), JSON.stringify({ marker: MARK, rows, unchanged }, null, 1));
  console.log(JSON.stringify({ unchanged, rows: rows.map(r => `${r.pass ? 'PASS' : 'FAIL'} ${r.id} ${r.who} ${r.method} ${r.path.replace(/\/workspaces\/\d+/, '/W')} -> ${r.status}${r.leaked ? ' MARKER' : ''} ${r.pass ? '' : r.body.slice(0, 140)}`) }, null, 1));
  if (rows.some(row => !row.pass)) process.exitCode = 1;
} finally { server.kill(); }
