import { launchBrowser } from '../lib/env.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, open, readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer } from 'node:net';

const work = await mkdtemp(join(tmpdir(), 'ferry-goals-'));
const evidence = resolve(process.env.LOCALAPPDATA || tmpdir(), 'ferry-verification', 'collaboration-goals');
await mkdir(evidence, { recursive: true });
const listener = createServer();
await new Promise(done => listener.listen(0, '127.0.0.1', done));
const bind = `127.0.0.1:${listener.address().port}`;
const origin = `http://${bind}`;
await new Promise(done => listener.close(done));
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
if (process.env.FERRY_TEST_DATABASE_URL) env.FERRY_DATABASE_URL = process.env.FERRY_TEST_DATABASE_URL;
const log = await open(resolve(evidence, 'server.log'), 'w');
const binary = process.env.FERRY_BINARY || `${process.env.CARGO_TARGET_DIR || 'target'}/debug/ferry-server${process.platform === 'win32' ? '.exe' : ''}`;
const server = spawn(resolve(binary), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
let browser;

try {
  for (let attempt = 0; ; attempt++) {
    assert.equal(server.exitCode, null, `Server stopped. See ${evidence}`);
    if (await fetch(origin + '/api/status').then(response => response.ok, () => false)) break;
    if (attempt === 200) throw new Error(`Server did not become ready. See ${evidence}`);
    await new Promise(done => setTimeout(done, 150));
  }
  browser = await launchBrowser();
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width: 1440, height: 900 } });
  const request = async (path, { method = 'GET', body, status, session = context } = {}) => {
    const response = await session.request.fetch(origin + '/api' + path, {
      method,
      headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN' },
      ...(body === undefined ? {} : { data: body }),
    });
    const text = await response.text();
    const label = `${method} ${path}: ${response.status()} ${text}`;
    if (status !== undefined) assert.equal(response.status(), status, label);
    else assert(response.ok(), label);
    return text ? JSON.parse(text) : null;
  };
  const token = (await readFile(join(work, 'setup-token'), 'utf8')).trim();
  await request('/setup', { method: 'POST', body: { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-goals-password', token } });
  const workspace = await request('/workspaces', { method: 'POST', body: { name: 'Goals acceptance', slug: 'goals', timezone: 'Asia/Kuala_Lumpur' } });
  const owner = (await request('/me')).user.id;
  const base = `/workspaces/${workspace.id}`;
  const goals = base + '/okr-objectives';
  const call = (path, body, method = 'POST', status) => request(path, { method, body, status });
  const date = new Intl.DateTimeFormat('sv-SE', { timeZone: workspace.timezone }).format(new Date());
  const fields = { title: 'Company service goal', description: '', owner_id: owner, team_id: '0', scope: 'company', visibility: 'scoped', period_kind: 'year', anchor_date: date };
  const company = await call(goals, fields);
  const resultPath = `${goals}/${company.id}/key-results`;
  const kr = await call(resultPath, { title: 'Successful requests', measure_kind: 'increase', unit: '%', definition: 'Share accepted by the service', baseline_value: '94', target_value: '98', goal_version: company.version });
  const transition = `${goals}/${company.id}/transitions`;
  const active = await call(transition, { to: 'active', version: kr.goal_version });
  const result = base + `/okr-key-results/${kr.item.id}`;
  const observation = { observation_date: date, source: 'Acceptance measurement', actual_value: '96', client_id: 'initial', goal_version: active.version };
  const first = await call(result + '/updates', observation);
  assert.equal((await call(result + '/updates', observation)).item.id, first.item.id);
  const corrected = await call(result + '/updates', {
    ...observation, actual_value: '97.5', corrects_id: first.item.id, client_id: 'correction', goal_version: first.goal_version,
  });
  let rows = (await request(resultPath)).items;
  assert.deepEqual(rows[0].progress, { percent: '87.50', attained: false });
  await call(result + '/updates', { ...observation, client_id: 'stale' }, 'POST', 409);
  const team = await call(base + '/okr-teams', { name: 'Platform' });
  await call(base + `/okr-teams/${team.id}/members`, { version: team.version, members: [{ user_id: owner, team_role: 'manager' }] }, 'PUT');
  const child = await call(goals, { ...fields, title: 'Platform reliability', scope: 'team', team_id: team.id,
    period_kind: 'quarter', parent_kr_id: kr.item.id, parent_version: corrected.goal_version });
  const childKr = await call(`${goals}/${child.id}/key-results`, { title: 'Release check', measure_kind: 'binary', unit: '1', definition: 'Release passed', baseline_value: '0', target_value: '1', goal_version: child.version });
  const personal = await call(goals, { ...fields, title: 'Personal verification', scope: 'personal', period_kind: 'week', parent_kr_id: childKr.item.id, parent_version: childKr.goal_version });
  assert.equal((await request(goals + '?parent_kr_id=0')).total, 1);
  assert.equal((await request(goals + `?parent_kr_id=${kr.item.id}`)).items[0].id, child.id);
  const delivery = await call(base + '/work-items', { kind: 'requirement', title: 'Roll out monitoring' });
  const linked = await call(result + '/delivery-links', { kind: 'requirement', id: delivery.id, goal_version: corrected.goal_version });
  assert.equal((await request(result + '/delivery-links')).items[0].id, delivery.id);
  const closed = await call(transition, { to: 'closed', version: linked.goal_version, note: 'Acceptance snapshot' });
  await call(result + '/updates', { ...observation, client_id: 'closed', goal_version: closed.version }, 'POST', 409);
  assert.equal((await request(resultPath)).items[0].current.id, corrected.item.id);
  console.log('PASS goal alignment, versioning, precision, correction, delivery links and closure');

  const guest = await browser.newContext();
  const guestCall = (path, options = {}) => request(path, { ...options, session: guest });
  await guestCall('/users', { method: 'POST', body: { name: 'Guest', email: 'guest@example.invalid', password: 'temporary-goals-password' } });
  await guestCall('/workspace-memberships', { method: 'POST', body: { code: (await request(base + '/members/invitation')).code } });
  const members = (await request(base + '/members')).items;
  const guestMember = members.find(member => member.email === 'guest@example.invalid');
  const reader = await call(base + '/roles', { name: 'Goal reader', permissions: ['okr.read', 'activity.read', 'dashboard.read'] });
  await call(base + `/members/${guestMember.id}`, { role_id: reader.id, version: guestMember.version }, 'PATCH');
  assert.deepEqual((await guestCall(goals)).items.map(item => item.id), [company.id]);
  await guestCall(`${goals}/${child.id}`, { status: 404 });
  await guestCall(`${goals}/${personal.id}`, { status: 404 });
  await guestCall(goals + `?parent_kr_id=${childKr.item.id}`, { status: 404 });
  await guestCall(base + `/okr-key-results/${childKr.item.id}/updates`, { status: 404 });
  assert.equal((await guestCall(base + '/activity?resource=okr-objectives')).total, 0);
  assert(!(await guestCall(base + '/dashboard')).recent.some(row => row.resource.startsWith('okr-')));
  const guestId = (await guestCall('/me')).user.id;
  const roster = await request(base + `/okr-teams/${team.id}/members`);
  await call(base + `/okr-teams/${team.id}/members`, {
    version: roster.version, members: [...roster.items, { user_id: guestId, team_role: 'member' }],
  }, 'PUT');
  await guestCall(`${goals}/${child.id}`);
  await guestCall(`${goals}/${personal.id}`, { status: 404 });
  const personalResult = await call(`${goals}/${personal.id}/key-results`, {
    title: 'Check rollout', measure_kind: 'binary', unit: '1', definition: 'Verification complete',
    baseline_value: '0', target_value: '1', goal_version: personal.version,
  });
  const personalActive = await call(`${goals}/${personal.id}/transitions`, { to: 'active', version: personalResult.goal_version });
  const personalFields = {
    ...fields, title: personal.title, scope: 'personal', period_kind: 'week',
    anchor_date: personal.start_date, team_id: team.id, visibility: 'team_shared', version: personalActive.version,
  };
  const shared = await call(`${goals}/${personal.id}`, personalFields, 'PATCH');
  await guestCall(`${goals}/${personal.id}`);
  await call(`${goals}/${personal.id}`, { ...personalFields, team_id: '0', visibility: 'scoped', version: shared.version }, 'PATCH');
  await guestCall(`${goals}/${personal.id}`, { status: 404 });
  const other = await guestCall('/workspaces', { method: 'POST', body: { name: 'Other workspace', slug: 'goals-other', timezone: 'UTC' } });
  await guestCall(`/workspaces/${other.id}/okr-objectives/${company.id}`, { status: 404 });
  await guest.close();
  console.log('PASS role grants, private goals, hidden branches and audit, and workspace isolation');

  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const url = `${origin}/zh-CN/workspaces/${workspace.id}/okr-objectives`;
  for (const width of [1440, 900, 390, 320]) {
    await page.setViewportSize({ width, height: 850 });
    await page.goto(url + `?objective=${company.id}`);
    const dialog = page.getByRole('dialog');
    const titleRow = dialog.getByRole('heading', { name: company.title }).locator('..');
    if (width < 768) {
      await titleRow.locator('[data-row-actions-more]').click();
      await page.getByRole('menuitem').and(page.locator('[data-row-action="clone"]')).waitFor();
      await page.keyboard.press('Escape');
    } else {
      await titleRow.locator('[data-row-action="clone"]').waitFor();
    }
    await dialog.getByText(/87\.50%/).waitFor();
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), `Page overflows at ${width}px`);
    await page.screenshot({ path: resolve(evidence, `detail-${width}.png`) });
  }
  await page.goto(url);
  await page.getByRole('button', { name: '对齐树', exact: true }).click();
  await page.getByRole('button', { name: company.title, exact: true }).waitFor();
  await page.getByRole('button', { name: '关键结果', exact: true }).click();
  await page.getByRole('button', { name: 'Successful requests', exact: true }).click();
  await page.getByRole('button', { name: child.title, exact: true }).waitFor();
  await page.setViewportSize({ width: 1440, height: 850 });
  await page.goto(url);
  await page.getByRole('button', { name: '新建目标', exact: true }).click();
  const createForm = page.getByRole('dialog');
  await createForm.getByLabel('标题', { exact: true }).fill('Browser personal goal');
  await createForm.getByRole('button', { name: '保存', exact: true }).click();
  await page.getByRole('heading', { name: 'Browser personal goal', exact: true }).waitFor();
  assert.equal((await request(goals + '?q=Browser+personal+goal')).items[0].scope, 'personal');
  const draftTitleRow = createForm.getByRole('heading', { name: 'Browser personal goal', exact: true }).locator('..');
  const editGoal = draftTitleRow.locator('[data-row-action="edit"]');
  await editGoal.click();
  const draftTitle = createForm.getByLabel('标题', { exact: true });
  await draftTitle.waitFor();
  assert.equal(await draftTitle.inputValue(), 'Browser personal goal');
  await editGoal.click();
  await draftTitle.waitFor({ state: 'hidden' });
  for (const [locale, label] of [['en-US', 'Alignment tree'], ['ms-MY', 'Pokok penjajaran']]) {
    await page.goto(url.replace('/zh-CN/', `/${locale}/`));
    await page.getByRole('button', { name: label, exact: true }).waitFor();
  }
  // The old teams tab URL opens the same team and membership in workspace administration.
  await page.goto(url + '?goals_view=teams');
  await page.waitForURL('**/okr-teams');
  await page.getByRole('button', { name: /Platform/ }).click();
  const teamAdmin = page.getByRole('dialog', { name: 'Platform' });
  await teamAdmin.getByRole('heading', { name: '团队成员', exact: true }).waitFor();
  const versionBefore = (await request(base + `/okr-teams/${team.id}/members`)).version;
  const [rosterSaved] = await Promise.all([
    page.waitForResponse(response => response.request().method() === 'PUT' && new URL(response.url()).pathname.endsWith(`/okr-teams/${team.id}/members`)),
    teamAdmin.locator('form').last().getByRole('button', { name: '保存', exact: true }).click(),
  ]);
  assert(rosterSaved.ok(), `roster save: ${rosterSaved.status()}`);
  await teamAdmin.getByRole('heading', { name: '团队成员', exact: true }).waitFor();
  const rosterAfter = await request(base + `/okr-teams/${team.id}/members`);
  assert(rosterAfter.version > versionBefore);
  assert(rosterAfter.items.some(row => row.user_id === owner && row.team_role === 'manager'));
  await page.screenshot({ path: resolve(evidence, 'workspace-team-management.png') });
  assert.deepEqual(errors, []);
  console.log(`PASS goal detail and alignment at four widths. Evidence: ${evidence}`);
} finally {
  await browser?.close();
  server.kill();
  await log.close();
}
