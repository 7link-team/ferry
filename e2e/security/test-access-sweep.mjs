// Live A/B access-control sweep (AC-001) against an isolated SQLite Ferry server.
// Usage: npm run e2e -- access-sweep
// Identities: owner (W1 owner), viewer (W1 built-in viewer), outsider (owner of W3 only), anonymous.
// Sweeps: S1 outsider -> W1 paths; S2 outsider -> W3 paths with W1 record IDs; S3 viewer -> W1 writes;
// S4 anonymous -> every route. A W1 snapshot is compared before/after to detect unauthorized writes.
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, writeFile, open } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { request as pwRequest } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';
import { inventory } from '../lib/inventory.mjs';

const out = await evidence('access-sweep');
const { routes, bodies: synth } = await inventory(out);
const MARK = 'ACLMARK' + Date.now().toString(36);
const Q = 'version=0&revision=0&path=x&goal_version=0&resource=x';

const work = await mkdtemp(join(tmpdir(), 'ferry-acl-'));
const listener = createServer();
await new Promise(d => listener.listen(0, '127.0.0.1', d));
const bind = `127.0.0.1:${listener.address().port}`;
await new Promise(d => listener.close(d));
const origin = `http://${bind}`;
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const k of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[k];
const log = await open(join(out, 'server.log'), 'w');
const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });

const results = [];
const ctx = async () => pwRequest.newContext({ baseURL: origin, extraHTTPHeaders: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' } });
async function call(c, method, path, body) {
  const url = path.startsWith('/api') || path.startsWith('/holes') ? path : '/api' + path;
  try {
    let r = await c.fetch(url, { method, ...(body === undefined ? {} : { data: body }), timeout: 20000, maxRedirects: 0 });
    let text = await r.text();
    if (r.status() === 400 && /boundary|multipart/i.test(text)) {
      r = await c.fetch(url, { method, multipart: { file: { name: `${MARK}.txt`, mimeType: 'text/plain', buffer: Buffer.from(MARK) }, name: MARK }, timeout: 20000, maxRedirects: 0 });
      text = await r.text();
    }
    let json = null; try { json = JSON.parse(text); } catch {}
    return { status: r.status(), text, json };
  } catch (e) { return { status: 0, text: String(e), json: null }; }
}
async function must(c, method, path, body) {
  const r = await call(c, method, path, body);
  if (r.status < 200 || r.status >= 300) throw new Error(`${method} ${path} -> ${r.status} ${r.text.slice(0, 300)}`);
  return r.json;
}

try {
  for (let i = 0; ; i++) {
    if (server.exitCode !== null) throw new Error('server exited');
    if (await fetch(origin + '/api/status').then(r => r.ok, () => false)) break;
    if (i > 400) throw new Error('server not ready');
    await new Promise(d => setTimeout(d, 150));
  }
  const owner = await ctx(), viewer = await ctx(), outsider = await ctx(), anon = await ctx();
  const token = (await readFile(join(work, 'setup-token'), 'utf8')).trim();
  await must(owner, 'POST', '/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'acl-sweep-password-1', token });
  const w1 = await must(owner, 'POST', '/workspaces', { name: `W1 ${MARK}`, slug: 'aclw1', timezone: 'Asia/Kuala_Lumpur' });
  const B1 = `/workspaces/${w1.id}`;
  for (const [c, name] of [[viewer, 'Viewer'], [outsider, 'Outsider']])
    await must(c, 'POST', '/users', { name, email: `${name.toLowerCase()}@example.invalid`, password: 'acl-sweep-password-1' });
  await must(viewer, 'POST', '/workspace-memberships', { code: (await must(owner, 'GET', B1 + '/members/invitation')).code });
  const roles = (await must(owner, 'GET', B1 + '/roles')).items;
  const viewerRole = roles.find(r => r.builtin && /viewer|只读|read/i.test(r.key || r.name)) || roles.find(r => /只读|Viewer|Read-only/i.test(r.name));
  const vm = (await must(owner, 'GET', B1 + '/members')).items.find(m => m.email === 'viewer@example.invalid');
  await must(owner, 'PATCH', `${B1}/members/${vm.id}`, { role_id: viewerRole.id, version: vm.version });
  const w3 = await must(outsider, 'POST', '/workspaces', { name: 'W3 outsider', slug: 'aclw3', timezone: 'UTC' });
  const B3 = `/workspaces/${w3.id}`;

  // Seed W1 with marked records (failures are recorded, not fatal).
  const seeds = [
    ['/work-items', { kind: 'requirement', title: `${MARK} item` }],
    ['/work-items', { kind: 'task', title: `${MARK} task` }],
    ['/knowledge-docs', { kind: 'doc', title: `${MARK} doc`, body: `${MARK} body`, access: 'workspace' }],
    ['/milestones', { name: `${MARK} milestone` }],
    ['/iterations', { name: `${MARK} iteration` }],
    ['/test-cases', { title: `${MARK} case`, steps: [{ step: 's', expected: 'e' }] }],
    ['/test-plans', { name: `${MARK} plan` }],
    ['/tags', { name: `${MARK}tag`, color: '#336699', version: 0 }],
    ['/variables', { name: `ACL_${MARK}`, scope: 'global', kind: 'secret', description: MARK, value: `${MARK}-secret-value`, version: 0 }],
    ['/credentials', { scope: 'deploy', name: `${MARK} cred`, kind: 'password', username: 'u', description: MARK, secret: `${MARK}-cred-secret`, version: 0 }],
    ['/dictionaries', { key: `acl_${MARK.toLowerCase()}`, name: `${MARK} dict`, description: '', category: 'custom', value_type: 'string', value_json: JSON.stringify(MARK), version: 0 }],
    ['/pipeline-groups', { name: `${MARK} pgroup`, description: '', target_kind: '', target_ref: '', requires_approval: false, version: 0 }],
    ['/workflow-groups', { name: `${MARK} wgroup`, description: '', target_kind: '', target_ref: '', requires_approval: false, version: 0 }],
    ['/roles', { name: `${MARK} role`, permissions: ['okr.read'] }],
    ['/okr-teams', { name: `${MARK} team` }],
    ['/conversations', { kind: 'group', title: `${MARK} room`, agent_id: '', member_ids: [], agent_ids: [] }],
  ];
  const seedLog = [];
  for (const [p, body] of seeds) {
    const r = await call(owner, 'POST', B1 + p, body);
    seedLog.push({ path: p, status: r.status, id: r.json?.id ?? r.json?.item?.id, error: r.status >= 300 ? r.text.slice(0, 200) : undefined });
  }
  const me = (await must(owner, 'GET', '/me')).user.id;
  const today = new Intl.DateTimeFormat('sv-SE', { timeZone: 'Asia/Kuala_Lumpur' }).format(new Date());
  const goal = await call(owner, 'POST', B1 + '/okr-objectives', { title: `${MARK} goal`, description: MARK, owner_id: me, team_id: '0', scope: 'personal', visibility: 'private', period_kind: 'quarter', anchor_date: today });
  seedLog.push({ path: '/okr-objectives (personal private)', status: goal.status, id: goal.json?.id, error: goal.status >= 300 ? goal.text.slice(0, 200) : undefined });

  // Resolve path parameters from W1 lists as owner.
  const wsRoutes = routes.filter(r => r.path.startsWith('/{workspace}'));
  const listCache = new Map();
  async function firstId(listPath) {
    if (listCache.has(listPath)) return listCache.get(listPath);
    const r = await call(owner, 'GET', listPath);
    const arr = r.json?.items ?? (Array.isArray(r.json) ? r.json : null);
    const id = arr && arr.length ? String(arr[0].id ?? arr[0].key ?? arr[0].name ?? '1') : null;
    listCache.set(listPath, id);
    return id;
  }
  async function resolvePath(tpl, base) {
    const segs = tpl.split('/').filter(Boolean);
    let acc = base; let real = true;
    for (let i = 1; i < segs.length; i++) {
      const s = segs[i];
      if (s.startsWith('{*')) { acc += '/x'; continue; }
      if (s.startsWith('{')) { const id = await firstId(acc); if (!id) real = false; acc += '/' + (id ?? '1'); }
      else acc += '/' + s;
    }
    return { path: acc, real };
  }
  // Snapshot all parameterless GET lists in W1.
  const listRoutes = wsRoutes.filter(r => r.method === 'GET' && !r.path.slice(12).includes('{'));
  async function snapshot() {
    const snap = {};
    for (const r of listRoutes) { const x = await call(owner, 'GET', B1 + r.path.slice(12)); snap[r.path] = x.status + ':' + x.text.replace(/"(updated_at|last_seen_at|heartbeat_at|now|as_of|generated_at|checked_at|online)":[^,}]*/g, ''); }
    return snap;
  }
  // The built-in templates arrive shortly after the first start; wait so they are not taken for a change.
  for (let i = 0; i < 60 && !JSON.parse((await call(owner, 'GET', B1 + '/marketplace')).text).total; i++) await new Promise(r => setTimeout(r, 500));
  const before = await snapshot();
  const resolved = [];
  for (const r of wsRoutes) resolved.push({ ...r, template: r.path, ...(await resolvePath(r.path, B1)) });

  const classify = (st) => st >= 200 && st < 300 ? 'ALLOWED' : [401, 403, 404].includes(st) ? 'DENIED' : st === 0 || st >= 500 ? 'ERROR' : 'REVIEW';
  const record = (sweep, r, method, path, res) => results.push({ sweep, method, template: r.template ?? r.path, path, handler: r.handler, catalog_permission: r.catalog_permission, status: res.status, outcome: classify(res.status), leaked_marker: res.text.includes(MARK), body: res.text.slice(0, 240) });
  const order = (a, b) => (a.method === 'DELETE') - (b.method === 'DELETE');
  const bodyFor = (m, r) => (m === 'GET' || m === 'DELETE') ? undefined : (synth[`${m} ${(r?.template ?? r?.path ?? '').replace(/^\/\{workspace\}/, '')}`] ?? {});
  const withQ = (p, m) => m === 'GET' ? p : p + (p.includes('?') ? '&' : '?') + Q;

  // S1 outsider against W1 paths.
  for (const r of [...resolved].sort(order)) { const m = r.method === 'ANY' ? 'GET' : r.method; record('S1-outsider-W1', r, m, r.path, await call(outsider, m, withQ(r.path, m), bodyFor(m, r))); }
  // S2 outsider in W3 with W1 ids (only routes whose ids resolved to real W1 records).
  for (const r of [...resolved].filter(x => x.real && x.template.slice(12).includes('{')).sort(order)) {
    const p = r.path.replace(B1, B3); const m = r.method === 'ANY' ? 'GET' : r.method;
    record('S2-outsider-W3-with-W1-ids', r, m, p, await call(outsider, m, withQ(p, m), bodyFor(m, r)));
  }
  const afterOutsider = await snapshot();
  // S3 viewer: every non-GET op in W1.
  for (const r of [...resolved].filter(x => !['GET', 'ANY'].includes(x.method)).sort(order)) record('S3-viewer-W1-writes', r, r.method, r.path, await call(viewer, r.method, withQ(r.path, r.method), bodyFor(r.method, r)));
  // S3b viewer: GET of okr (viewer has no okr.read) and the private personal goal.
  for (const r of resolved.filter(x => x.method === 'GET' && /okr-/.test(x.template))) record('S3b-viewer-okr-reads', r, 'GET', r.path, await call(viewer, 'GET', r.path));
  const afterViewer = await snapshot();
  // S4 anonymous: all routes.
  for (const r of routes) {
    const p = r.path.startsWith('/{workspace}') ? resolved.find(x => x.template === r.path && x.method === r.method)?.path : r.path.replace(/\{\*?[a-z_]+\}/g, '1');
    const m = r.method === 'ANY' ? 'GET' : r.method;
    record('S4-anonymous', r, m, p, await call(anon, m, withQ(p, m), bodyFor(m, r)));
  }
  const diff = (a, b) => Object.keys(a).filter(k => a[k] !== b[k]);
  const summary = { marker: MARK, workspace_w1: w1.id, workspace_w3: w3.id, seeds: seedLog,
    snapshot_changed_after_outsider: diff(before, afterOutsider), snapshot_changed_after_viewer: diff(afterOutsider, afterViewer),
    counts: {} };
  for (const x of results) { const k = `${x.sweep}|${x.outcome}${x.leaked_marker ? '|MARKER' : ''}`; summary.counts[k] = (summary.counts[k] || 0) + 1; }
  await writeFile(join(out, 'snapshots.json'), JSON.stringify({ before, afterOutsider, afterViewer }, null, 1));
  await writeFile(join(out, 'results.json'), JSON.stringify(results, null, 1));
  await writeFile(join(out, 'summary.json'), JSON.stringify(summary, null, 1));
  console.log(JSON.stringify(summary, null, 1));
  // Marketplace templates are one platform-wide catalogue, readable from every workspace.
  const problems = results.filter(x => !(x.method === 'GET' && x.template === '/{workspace}/marketplace/{id}') && (x.outcome === 'ERROR' || x.leaked_marker && x.sweep !== 'S3b-viewer-okr-reads' || x.outcome === 'ALLOWED' && ['S1-outsider-W1', 'S2-outsider-W3-with-W1-ids'].includes(x.sweep)));
  for (const x of problems) console.error(`FAIL ${x.sweep} ${x.method} ${x.path} -> ${x.status} ${x.body.slice(0, 120)}`);
  for (const path of summary.snapshot_changed_after_outsider) {
    const at = [...before[path]].findIndex((c, i) => c !== afterOutsider[path][i]);
    console.error(`FAIL an outsider changed ${path}: ${before[path].slice(Math.max(0, at - 80), at + 80)} -> ${afterOutsider[path].slice(Math.max(0, at - 80), at + 80)}`);
  }
  if (problems.length || summary.snapshot_changed_after_outsider.length) process.exitCode = 1;
} finally {
  server.kill();
}
