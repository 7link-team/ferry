import { launchBrowser } from '../lib/env.mjs';
import { startBlank } from '../lib/ui-template-chooser.mjs';
import { mkdtemp, open, readFile, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
const directory = await mkdtemp(join(tmpdir(), 'workflow-editor-'));
const listener = createServer();
await new Promise(resolve => listener.listen(0, '127.0.0.1', resolve));
const port = listener.address().port;
await new Promise(resolve => listener.close(resolve));
const external = process.env.FERRY_TEST_ORIGIN;
const origin = external || `http://127.0.0.1:${port}`;
const log = await open(join(directory, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: directory, FERRY_BIND: `127.0.0.1:${port}`, FERRY_ARTIFACT_STORE: 'local', FERRY_SANDBOX_PATH: resolve(process.env.FERRY_SANDBOX_PATH || `target/debug/ferry-sandbox${process.platform === 'win32' ? '.exe' : ''}`) };
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
const server = external ? undefined : spawn(resolve(process.env.FERRY_BINARY || `target/debug/ferry-server${process.platform === 'win32' ? '.exe' : ''}`), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser;
const checks = [];
try {
  for (let i = 0; i < 200; i++) {
    if (server) assert.equal(server.exitCode, null, 'server exited during startup');
    try { if ((await fetch(`${origin}/api/status`)).ok) break; } catch {}
    assert(i < 199, 'server startup timeout');
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  browser = await launchBrowser();
  const context = await browser.newContext({ viewport: { width: 1440, height: 960 } });
  const headers = { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN' };
  async function api(path, data, method = data ? 'POST' : 'GET', expected = 200) {
    const response = await context.request.fetch(`${origin}/api${path}`, { method, headers, ...(data ? { data } : {}) });
    assert.equal(response.status(), expected, `${path}: ${await response.text()}`);
    return response.status() === 204 ? undefined : response.json();
  }
  function passed(name) { checks.push(name); console.log('PASS', name); }
  if (external) {
    const access = JSON.parse(await readFile(process.env.FERRY_TEST_ACCESS_FILE, 'utf8'));
    await api('/sessions', { email: access.email, password: access.password });
  } else await api('/setup', { name: 'Workflow test', email: 'workflow@example.invalid', password: 'temporary-workflow-password', token: (await readFile(join(directory, 'setup-token'), 'utf8')).trim() });
  const workspace = await api('/workspaces', { name: 'Workflow editor acceptance', slug: 'workflow-editor-' + Date.now() });
  const root = `/workspaces/${workspace.id}`;
  const node = (id, type, params, position) => ({ id, name: id, type, params, type_version: 1, position });
  const link = (from, to, port = 'main') => ({ from: { node: from, port, index: 0 }, to: { node: to, port: 'main', index: 0 } });
  const sample = { definition: JSON.stringify({ engine: 'ferry-graph', schema: 1, nodes: [
    node('start', 'core.trigger.manual', { input_schema: { type: 'object', properties: { quantity: { type: 'number' }, price: { type: 'number' } }, required: ['quantity', 'price'] } }, [0, 120]),
    node('amount', 'data.set', { fields: [{ path: 'total', value: '={{ $json.quantity * $json.price }}' }], keep_other_fields: true }, [300, 120]),
    node('check', 'core.if', { combinator: 'and', rules: [{ left: '={{ $json.total }}', operator: 'gte', right: 100 }] }, [600, 120]),
    node('high', 'data.set', { fields: [{ path: 'priority', value: 'high' }], keep_other_fields: true }, [900, 0]),
    node('normal', 'data.set', { fields: [{ path: 'priority', value: 'normal' }], keep_other_fields: true }, [900, 260]),
  ], connections: [link('start', 'amount'), link('amount', 'check'), link('check', 'high', 'true'), link('check', 'normal', 'false')] }) };
  const row = await api(`${root}/workflows`, { name: 'UI acceptance ' + Date.now(), definition: sample.definition }, 'POST', 201);
  const endpoint = `${root}/workflows/${row.id}`;
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${origin}/zh-CN${endpoint}/edit`);
  const nodes = page.locator('.react-flow__node');
  await nodes.first().waitFor();
  await page.getByRole('button', { name: '插入任务', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: '透传', exact: true }).click();
  await assert.doesNotReject(() => nodes.nth(5).waitFor());
  assert.equal(await nodes.count(), 6);
  await page.getByRole('button', { name: '撤销', exact: true }).click();
  assert.equal(await nodes.count(), 5);
  await page.getByRole('button', { name: '重做', exact: true }).click();
  assert.equal(await nodes.count(), 6);
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForResponse(response => response.url().endsWith(endpoint) && response.request().method() === 'GET');
  const saved = await api(endpoint);
  const graph = JSON.parse(saved.definition);
  assert.equal(graph.nodes.length, 6);
  assert.equal(graph.connections.length, 5);
  assert.deepEqual(graph.connections.filter(link => link.from.node === 'check'), JSON.parse(sample.definition).connections.filter(link => link.from.node === 'check'));
  for (const a of graph.nodes) for (const b of graph.nodes) if (a.id !== b.id) assert(Math.abs(a.position[0] - b.position[0]) >= 224 || Math.abs(a.position[1] - b.position[1]) >= 160, 'insertion reserves nonoverlapping node space');
  passed('inline insertion, undo/redo, persisted wiring and untouched branches');
  await page.reload(); await nodes.nth(5).waitFor();
  await page.locator('.react-flow__node[data-id="check"]').click();
  const parameters = page.getByRole('complementary', { name: '参数', exact: true });
  await parameters.getByLabel('比较方式', { exact: true }).waitFor();
  assert.equal(await parameters.locator('textarea:visible').count(), 0, 'conditions use ordinary fields, JSON is collapsed');
  await page.screenshot({ path: `${directory}/workflow-condition.png`, fullPage: true });
  await parameters.getByLabel('比较值', { exact: true }).fill('101');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForResponse(response => response.url().endsWith(endpoint) && response.request().method() === 'GET');
  assert.equal(JSON.parse((await api(endpoint)).definition).nodes.find(node => node.id === 'check').params.rules[0].right, 101);
  await parameters.getByRole('button', { name: '关闭', exact: true }).click();
  passed('condition form edits and persists without visible JSON inputs');
  await page.getByRole('button', { name: '保存并运行', exact: true }).click();
  await dialog.getByRole('spinbutton', { name: 'quantity', exact: true }).fill('2');
  await dialog.getByRole('spinbutton', { name: 'price', exact: true }).fill('75');
  assert.equal(await dialog.locator('textarea:visible').count(), 0, 'test runs use declared input fields');
  const runResponse = page.waitForResponse(response => response.url().endsWith('/executions') && response.request().method() === 'POST');
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  const response = await runResponse;
  assert.equal(response.status(), 201, await response.text());
  const execution = await response.json();
  let completed;
  for (let i = 0; i < 100; i++) {
    const run = await api(`${root}/workflow-executions/${execution.id}`);
    if (['succeeded', 'failed', 'cancelled'].includes(run.state)) { completed = run; break; }
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  assert.equal(completed?.state, 'succeeded', JSON.stringify(completed));
  const attempts = await api(`${root}/workflow-executions/${execution.id}/node-runs`);
  assert(attempts.items.some(node => node.node_id === 'high' && node.items_out === 1));
  assert(attempts.items.some(node => node.node_id === 'normal' && node.items_out === 0));
  assert.equal((await api(endpoint + '/executions')).total, 1);
  await api(endpoint + '/executions?workspace_id=1', undefined, 'GET', 400);
  const other = await api('/workspaces', { name: 'UI isolation', slug: 'ui-isolation-' + Date.now() });
  await api(`/workspaces/${other.id}/workflows/${row.id}/executions`, undefined, 'GET', 404);
  passed('real sandbox expressions, condition routing, execution history and workspace isolation');
  assert.equal(await page.getByRole('tab', { name: '版本历史', exact: true }).count(), 0);
  assert.equal(await page.getByRole('tab', { name: '执行记录', exact: true }).count(), 0);
  await page.goto(`${origin}/zh-CN${endpoint}`);
  await page.getByRole('tab', { name: '执行记录', exact: true }).click();
  const executionList = page.locator('[data-workflow-executions]');
  await executionList.getByRole('columnheader').first().waitFor();
  for (const [width, height] of [[1440, 960], [820, 1024], [390, 844], [320, 740]]) {
    await page.setViewportSize({ width, height });
    const layout = await executionList.evaluate(element => {
      const box = element.getBoundingClientRect();
      const parent = element.parentElement.getBoundingClientRect();
      return { height: box.height, bottomGap: parent.bottom - box.bottom, overflow: document.documentElement.scrollWidth - innerWidth };
    });
    assert(layout.height > (width >= 768 ? 300 : 100), JSON.stringify({ width, ...layout }));
    assert(layout.bottomGap < 24, `execution list must fill remaining height: ${JSON.stringify({ width, ...layout })}`);
    assert(layout.overflow <= 1, `no whole-page horizontal overflow: ${JSON.stringify({ width, ...layout })}`);
    // Phones (<768px) list executions as rows with "load more" instead of a paginated table.
    const footer = width < 768 ? executionList.locator('[data-phone-row]').last() : executionList.locator('[data-auto-table-footer]');
    await footer.scrollIntoViewIfNeeded();
    const footerBox = await footer.boundingBox();
    assert(footerBox && footerBox.y >= 0 && footerBox.y + footerBox.height <= height + 1, `pagination or last row remains reachable at ${width}px`);
    await page.screenshot({ path: join(directory, `execution-list-${width}.png`), fullPage: true });
  }
  passed('execution history fills remaining height on desktop, tablet and phone without page overflow');
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.getByRole('tab', { name: '版本历史', exact: true }).click();
  await page.getByRole('columnheader').first().waitFor();
  await page.goto(`${origin}/zh-CN${endpoint}/edit`);
  await page.getByRole('button', { name: '发布', exact: true }).click();
  await dialog.getByRole('textbox', { name: '版本名称', exact: true }).fill('UI acceptance v1');
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  await dialog.waitFor({ state: 'hidden' });
  const published = await api(endpoint);
  assert.equal(published.published_revision_id, published.draft_revision_id);
  passed('version history and publication use real immutable revisions');
  await page.goto(`${origin}/zh-CN${endpoint}`);
  await nodes.nth(5).waitFor();
  assert.equal(await page.getByRole('button', { name: '插入任务', exact: true }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '保存', exact: true }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '向右添加节点', exact: true }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '向下添加节点', exact: true }).count(), 0);
  passed('readonly graph does not expose insertion or save');
  await page.setViewportSize({ width: 390, height: 844 });
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: `${directory}/workflow-mobile.png`, fullPage: true });
  await page.goto(`${origin}/zh-CN${endpoint}/edit`);
  const checkCard = page.locator('.react-flow__node[data-id="check"]');
  await checkCard.click({ button: 'right' });
  await page.getByRole('menuitem', { name: /^复制节点/ }).click();
  assert.equal(await nodes.count(), 7);
  await page.locator('.react-flow__node').filter({ hasText: 'check' }).last().click();
  const nodeName = page.locator('[data-workflow-parameters] input').first();
  await nodeName.focus();
  await page.keyboard.press('Backspace');
  assert.equal(await page.getByRole('dialog').count(), 0, 'typing Backspace never deletes a node');
  await page.locator('.react-flow').locator('..').focus();
  await page.keyboard.press('Delete');
  await dialog.getByRole('button', { name: '取消', exact: true }).click();
  assert.equal(await nodes.count(), 7, 'cancel preserves duplicate');
  await page.locator('.react-flow').locator('..').focus();
  await page.keyboard.press('Delete');
  const cancelBox = await dialog.getByRole('button', { name: '取消', exact: true }).boundingBox();
  const confirmBox = await dialog.getByRole('button', { name: '确认', exact: true }).boundingBox();
  assert(cancelBox.x < confirmBox.x && Math.abs(cancelBox.y - confirmBox.y) < 2, 'dialog actions share a right-aligned footer');
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  assert.equal(await nodes.count(), 6);
  await page.getByRole('button', { name: '撤销', exact: true }).click();
  assert.equal(await nodes.count(), 7, 'node removal participates in undo');
  passed('node context menu, duplication, Delete confirmation/cancel, input Backspace protection and undo');

  const structured = await api(`${root}/workflows`, { name: 'Structured inputs', definition: JSON.stringify({ engine: 'ferry-graph', schema: 1, nodes: [node('start', 'core.trigger.manual', { input_schema: { type: 'object', properties: { profile: { type: 'object', required: ['age'], properties: { age: { type: 'integer' }, names: { type: 'array', items: { type: 'string' } } } } }, required: ['profile'] } }, [0, 0])], connections: [] }) }, 'POST', 201);
  await page.goto(`${origin}/zh-CN${root}/workflows/${structured.id}/edit`);
  await page.getByRole('button', { name: '保存并运行', exact: true }).click();
  await dialog.getByRole('spinbutton', { name: 'profile.age', exact: true }).fill('28');
  await dialog.getByRole('button', { name: '添加 profile.names', exact: true }).click();
  await dialog.getByRole('textbox', { name: 'profile.names.0', exact: true }).fill('Ada');
  assert.equal(await dialog.locator('textarea:visible').count(), 0);
  const nestedResponse = page.waitForResponse(response => response.url().endsWith('/executions') && response.request().method() === 'POST');
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  const nested = await nestedResponse;
  assert.equal(nested.status(), 201, await nested.text());
  assert.deepEqual(nested.request().postDataJSON().inputs, { profile: { age: 28, names: ['Ada'] } });
  passed('nested object and array test inputs submit typed values without JSON');
  assert.deepEqual(errors, []);
  passed('mobile layout and no browser exceptions');
  await page.setViewportSize({ width: 1440, height: 960 });
  // Type changes are allowed only before opening either canvas.
  const kindStep = page.locator('[data-workflow-kind-step]');
  const kindChoice = name => kindStep.getByRole('button', { name, exact: true });
  await page.goto(`${origin}/zh-CN${root}/workflows/new`);
  const wizard = page.locator('[data-workflow-creation-dialog]');
  await wizard.getByRole('button', { name: '编排类型', exact: true }).click();
  await kindChoice('工作流').waitFor();
  assert.equal(await kindChoice('工作流').getAttribute('aria-pressed'), 'true');
  assert.equal(await nodes.count(), 0);
  await kindChoice('流水线').click();
  await kindStep.getByRole('button', { name: '确认', exact: true }).click();
  await page.waitForURL(url => url.pathname.endsWith('/pipelines/new'));
  await wizard.getByRole('button', { name: '编排类型', exact: true }).click();
  await kindChoice('工作流').click();
  await kindStep.getByRole('button', { name: '确认', exact: true }).click();
  await page.waitForURL(url => url.pathname.endsWith('/workflows/new'));
  await startBlank(page);
  assert.equal(await nodes.count(), 0, 'new workflow must start with an empty canvas');
  assert.equal(await kindStep.count(), 0, 'type cannot be changed after the canvas opens');
  await page.screenshot({ path: `${directory}/workflow-empty.png`, fullPage: true });
  await page.getByRole('textbox', { name: '工作流名称', exact: true }).fill('Created from canvas');
  await page.getByRole('button', { name: '添加第一个节点', exact: true }).click();
  await dialog.getByRole('button', { name: '手动触发', exact: true }).click();
  await page.getByRole('button', { name: '添加节点', exact: true }).click();
  await dialog.getByLabel('搜索节点', { exact: true }).fill('找不到的节点xyz');
  await dialog.getByRole('status').waitFor();
  await dialog.getByRole('button', { name: '清除搜索与筛选', exact: true }).click();
  await dialog.getByRole('button', { name: '流程控制', exact: true }).click();
  await page.screenshot({ path: `${directory}/workflow-picker.png`, fullPage: true });
  await dialog.getByRole('button', { name: '透传', exact: true }).click();
  await page.getByRole('complementary', { name: '参数', exact: true }).getByRole('button', { name: '关闭', exact: true }).click();
  const source = page.locator('[data-id="core_trigger_manual"] .react-flow__handle.source');
  const target = page.locator('[data-id="core_no_op"] .react-flow__handle.target');
  await source.waitFor(); await target.waitFor();
  await page.waitForTimeout(250);
  const from = await source.boundingBox(), to = await target.boundingBox();
  assert(from && to);
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 20 });
  await page.mouse.up();
  await page.getByRole('button', { name: '插入任务', exact: true }).waitFor();
  const creation = page.waitForResponse(response => response.url().endsWith(root + '/workflows') && response.request().method() === 'POST');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const createdResponse = await creation;
  assert.equal(createdResponse.status(), 201, await createdResponse.text());
  const created = await createdResponse.json();
  assert.equal(JSON.parse(created.definition).connections.length, 1);
  await page.waitForURL(`**/workflows/${created.id}/edit`);
  const moving = page.locator('.react-flow__node[data-id="core_no_op"]');
  await moving.click(); await page.waitForTimeout(250);
  const beforeDrag = await moving.boundingBox();
  await page.evaluate(() => {
    window.dragFrames = []; window.samplingDrag = true;
    const sample = () => { if (!window.samplingDrag) return; window.dragFrames.push([...document.querySelectorAll('.react-flow__node')].every(node => getComputedStyle(node).visibility === 'visible')); requestAnimationFrame(sample); }; sample();
  });
  await page.mouse.move(beforeDrag.x + beforeDrag.width / 2, beforeDrag.y + 20); await page.mouse.down();
  for (let step = 1; step <= 12; step++) await page.mouse.move(beforeDrag.x + beforeDrag.width / 2 + step * 4, beforeDrag.y + 20 + step * 6);
  await page.mouse.up();
  const frames = await page.evaluate(() => { window.samplingDrag = false; return window.dragFrames; });
  assert(frames.length >= 5 && frames.every(Boolean), `every drag frame stays visible: ${JSON.stringify(frames)}`);
  await page.getByRole('button', { name: '保存', exact: true }).click();
  await page.waitForResponse(response => response.url().endsWith(`${root}/workflows/${created.id}`) && response.request().method() === 'GET');
  const position = JSON.parse((await api(`${root}/workflows/${created.id}`)).definition).nodes.find(node => node.id === 'core_no_op').position;
  assert.notDeepEqual(position, JSON.parse(created.definition).nodes.find(node => node.id === 'core_no_op').position);
  await page.reload(); await moving.waitFor();
  assert.deepEqual(JSON.parse((await api(`${root}/workflows/${created.id}`)).definition).nodes.find(node => node.id === 'core_no_op').position, position);
  passed('dragging remains visible frame by frame and saved positions survive reopening');
  passed('empty workflow creation, node library, drag connection and save in shared workspace');
  const startCard = page.locator('.react-flow__node[data-id="core_trigger_manual"]');
  await startCard.click(); await page.waitForTimeout(250);
  const cardBox = await startCard.boundingBox();
  for (const [label, side] of [['向右添加节点', 'right'], ['向下添加节点', 'down']]) {
    const box = await startCard.getByRole('button', { name: label, exact: true }).boundingBox();
    assert(box && cardBox);
    assert(Math.abs(box.x + box.width / 2 - (side === 'right' ? cardBox.x + cardBox.width : cardBox.x + cardBox.width / 2)) < 3);
    assert(Math.abs(box.y + box.height / 2 - (side === 'right' ? cardBox.y + cardBox.height / 2 : cardBox.y + cardBox.height)) < 3);
  }
  await startCard.getByRole('button', { name: '向右添加节点', exact: true }).click();
  assert.equal(await dialog.getByRole('button', { name: '手动触发', exact: true }).count(), 0, 'successors require a compatible input');
  await dialog.getByRole('button', { name: '关闭', exact: true }).click();
  assert.equal(await nodes.count(), 2, 'cancelling does not create a node');
  await startCard.getByRole('button', { name: '向右添加节点', exact: true }).click();
  await dialog.getByRole('button', { name: '设置字段', exact: true }).click();
  await startCard.getByRole('button', { name: '向下添加节点', exact: true }).click();
  await dialog.getByRole('button', { name: '条件分支', exact: true }).click();
  const branchCard = page.locator('.react-flow__node[data-id="core_if"]');
  await branchCard.getByRole('button', { name: '向下添加节点', exact: true }).click();
  await dialog.getByLabel('从哪个出口继续', { exact: true }).selectOption('false:0');
  await dialog.getByRole('button', { name: '设置字段', exact: true }).click();
  assert.equal(await nodes.count(), 5);
  await page.getByRole('button', { name: '撤销', exact: true }).click();
  assert.equal(await nodes.count(), 4);
  await page.getByRole('button', { name: '重做', exact: true }).click();
  assert.equal(await nodes.count(), 5);
  const quickSave = page.waitForResponse(response => response.url().endsWith(`${root}/workflows/${created.id}`) && response.request().method() === 'PATCH');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  assert.equal((await quickSave).status(), 200);
  const quickGraph = JSON.parse((await api(`${root}/workflows/${created.id}`)).definition);
  const quickNode = id => quickGraph.nodes.find(node => node.id === id);
  assert(quickNode('data_set').position[0] > quickNode('core_trigger_manual').position[0]);
  assert.equal(quickNode('data_set').position[1], quickNode('core_trigger_manual').position[1]);
  assert(quickNode('core_if').position[1] > quickNode('core_trigger_manual').position[1]);
  assert.equal(quickNode('core_if').position[0], quickNode('core_trigger_manual').position[0]);
  assert(quickGraph.connections.some(link => link.from.node === 'core_if' && link.from.port === 'false' && link.to.node === 'data_set_2'));
  assert.deepEqual(quickNode('core_no_op').position, position, 'existing manual positions are preserved');
  for (const a of quickGraph.nodes) for (const b of quickGraph.nodes) if (a.id !== b.id) assert(Math.abs(a.position[0] - b.position[0]) >= 224 || Math.abs(a.position[1] - b.position[1]) >= 104, 'quick additions do not overlap');
  await page.reload(); await nodes.nth(4).waitFor();
  await page.waitForTimeout(250);
  const downward = await page.locator('.react-flow__edge[data-id="link-2"] .react-flow__edge-path').evaluate(path => {
    const matrix = path.getScreenCTM();
    const start = path.getPointAtLength(0).matrixTransform(matrix);
    const end = path.getPointAtLength(path.getTotalLength()).matrixTransform(matrix);
    const from = document.querySelector('.react-flow__node[data-id="core_trigger_manual"]').getBoundingClientRect();
    const to = document.querySelector('.react-flow__node[data-id="core_if"]').getBoundingClientRect();
    return { start: { x: start.x, y: start.y }, end: { x: end.x, y: end.y }, from: from.toJSON(), to: to.toJSON() };
  });
  assert(Math.abs(downward.start.x - (downward.from.x + downward.from.width / 2)) < 4 && Math.abs(downward.start.y - downward.from.bottom) < 4, `bottom plus connects from bottom: ${JSON.stringify(downward)}`);
  assert(Math.abs(downward.end.x - (downward.to.x + downward.to.width / 2)) < 4 && Math.abs(downward.end.y - downward.to.top) < 4, `bottom plus connects to top: ${JSON.stringify(downward)}`);
  await page.screenshot({ path: `${directory}/workflow-quick-add.png`, fullPage: true });
  passed('border midpoint plus buttons add right/below, preserve positions, connect chosen branches, cancel, undo/redo and persist');
  await page.goto(`${origin}/zh-CN${root}/workflows/new`);
  await startBlank(page);
  await page.getByRole('textbox', { name: '工作流名称', exact: true }).fill('Node form coverage');
  for (const title of ['手动触发', '设置字段', '条件分支', '多路分支', '筛选条目', '合并', '等待', '透传', '限制条数', '排序', '拆分条目', '重命名字段', '拆分文本', '终止并报错']) {
    await page.getByRole('button', { name: '添加节点', exact: true }).click();
    await dialog.getByRole('button', { name: title, exact: true }).click();
    await parameters.getByRole('heading', { name: title, exact: true }).waitFor();
    assert.equal(await parameters.locator('textarea:visible').count(), 0, `${title} opens a structured form without JSON`);
  }
  await page.locator('.react-flow__node[data-id="core_stop"]').getByRole('button', { name: '向下添加节点', exact: true }).click();
  await dialog.getByText('当前节点没有输出，新增节点将放在旁边，不自动连线。', { exact: true }).waitFor();
  await dialog.getByRole('button', { name: '透传', exact: true }).click();
  const formCreation = page.waitForResponse(response => response.url().endsWith(root + '/workflows') && response.request().method() === 'POST');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const formResponse = await formCreation;
  assert.equal(formResponse.status(), 201, await formResponse.text());
  const formRow = await formResponse.json();
  assert.equal(JSON.parse(formRow.definition).nodes.length, 15);
  assert.equal(JSON.parse(formRow.definition).connections.length, 0, 'terminal additions never invent an outgoing connection');
  await page.waitForURL(`**/workflows/${formRow.id}/edit`);
  passed('all fourteen core node kinds add from the picker and show ordinary parameter forms');
  for (const locale of ['en-US', 'zh-CN', 'zh-TW', 'ja-JP', 'ko-KR', 'ms-MY']) {
    await page.goto(`${origin}/${locale}${endpoint}/edit`);
    await nodes.nth(5).waitFor();
    const body = await page.locator('body').innerText();
    assert(!/workflow-domain:|common\.createdAt|table\.updatedAt/.test(body), body);
  }
  assert.deepEqual(errors, []);
  passed('all six locale routes load the saved node workflow without raw message keys');
  await page.goto(`${origin}/zh-CN${root}/workspace-settings/1/edit`);
  await page.getByRole('textbox', { name: '名称', exact: true }).fill('Renamed acceptance workspace');
  const workspaceAvatar = page.locator('[data-avatar-editor]');
  await workspaceAvatar.locator('button[aria-pressed]').nth(1).click();
  await workspaceAvatar.getByRole('button', { name: '🚀', exact: true }).click();
  await page.getByRole('combobox').fill('Asia/Kuala_Lumpur');
  await page.getByRole('combobox').press('Tab');
  const workspaceSave = page.waitForResponse(response => response.url().endsWith(`${root}/workspace-settings/1`) && response.request().method() === 'PATCH');
  await page.getByRole('button', { name: '保存', exact: true }).click();
  const savedWorkspaceResponse = await workspaceSave;
  assert.equal(savedWorkspaceResponse.status(), 200, await savedWorkspaceResponse.text());
  const savedWorkspace = await savedWorkspaceResponse.json();
  assert.equal(savedWorkspace.name, 'Renamed acceptance workspace');
  assert.equal(savedWorkspace.avatar.emoji, '🚀');
  assert.equal(savedWorkspace.timezone, 'Asia/Kuala_Lumpur');
  assert.equal((await api('/me')).workspaces.find(item => item.id === workspace.id).avatar.emoji, '🚀');
  for (const locale of ['zh-CN', 'en-US', 'ms-MY']) {
    for (const [width, height] of [[1440, 960], [820, 1024], [320, 740]]) {
      await page.setViewportSize({ width, height });
      await page.goto(`${origin}/${locale}${root}/workspace-settings/1/edit`);
      await page.locator('[data-avatar-editor]').waitFor();
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), `${locale} workspace form overflow at ${width}px`);
      await page.screenshot({ path: join(directory, `workspace-information-${locale}-${width}.png`), fullPage: true });
    }
  }
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(`${origin}/zh-CN${root}/settings`);
  await page.getByRole('link', { name: '空间信息', exact: true }).waitFor();
  passed('workspace information has its own menu, saves name/avatar/timezone, refreshes identity and fits three languages on desktop/tablet/phone');
  await writeFile(`${directory}/ui-acceptance.json`, JSON.stringify({ checks, workflow: row.id, execution: execution.id, result: 'PASS' }, null, 2));
} finally {
  if (browser) await browser.close();
  if (server && server.exitCode === null) { server.kill('SIGTERM'); await new Promise(resolve => server.once('exit', resolve)); }
  await log.close();
  console.log('Workflow editor acceptance evidence:', directory);
}
