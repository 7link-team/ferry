/**
 * Conversation-driven work end to end, with a real API Agent against a local
 * OpenAI-protocol model fixture (no external service):
 * the Agent tracks its task as a work item from the conversation and asks for
 * a person; the request card shows above the composer and the navigation
 * badge counts it; sending it back with a note lets the Agent finish and hand
 * it in for review; accepting it proposes a knowledge draft that a person
 * publishes; and with the fixture's embedding model, an uploaded Word file is
 * found by meaning in the knowledge search.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, open, readFile } from 'node:fs/promises';
import { createServer as httpServer } from 'node:http';
import { createServer as netServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { crc32 } from 'node:zlib';
import { preview } from 'vite';
import { chromium } from 'playwright';

const freePort = async () => {
  const listener = netServer();
  await new Promise(r => listener.listen(0, '127.0.0.1', r));
  const port = listener.address().port;
  await new Promise(r => listener.close(r));
  return port;
};
const shots = resolve(process.env.LOCALAPPDATA || tmpdir(), 'ferry-verification', 't49');
await mkdir(shots, { recursive: true });

// ---- A minimal .docx: a zip with stored entries.
function zip(files) {
  const parts = [], central = [];
  let offset = 0;
  for (const [name, text] of Object.entries(files)) {
    const data = Buffer.from(text), fileName = Buffer.from(name), crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt16LE(0x0800, 6);
    local.writeUInt32LE(crc, 14); local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(fileName.length, 26);
    const head = Buffer.alloc(46);
    head.writeUInt32LE(0x02014b50, 0); head.writeUInt16LE(20, 4); head.writeUInt16LE(20, 6); head.writeUInt16LE(0x0800, 8);
    head.writeUInt32LE(crc, 16); head.writeUInt32LE(data.length, 20); head.writeUInt32LE(data.length, 24);
    head.writeUInt16LE(fileName.length, 28); head.writeUInt32LE(offset, 42);
    parts.push(local, fileName, data);
    central.push(head, fileName);
    offset += 30 + fileName.length + data.length;
  }
  const size = central.reduce((n, b) => n + b.length, 0);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(central.length / 2, 8); end.writeUInt16LE(central.length / 2, 10);
  end.writeUInt32LE(size, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, ...central, end]);
}
const docx = zip({
  '[Content_Types].xml': '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>',
  'word/document.xml': '<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>故障预案：如果新版本出错，执行回滚，恢复上一版镜像。</w:t></w:r></w:p></w:body></w:document>',
});

// ---- The model fixture: a scripted Agent and a concept embedding model.
const CONCEPTS = [['回滚', '撤回', '撤销', '退回', 'rollback'], ['数据库', 'database'], ['登录', 'login'], ['发布', '上线', '部署']];
const embed = text => [...CONCEPTS.map(words => words.filter(w => text.includes(w)).length), 0.05];
const requests = [];
let itemId = null;
const say = content => ({ id: 'x', object: 'chat.completion', choices: [{ index: 0, finish_reason: 'stop', message: { role: 'assistant', content } }], usage: { prompt_tokens: 5, completion_tokens: 5 } });
const call = (path, body) => ({ id: 'x', object: 'chat.completion', choices: [{ index: 0, finish_reason: 'tool_calls', message: { role: 'assistant', content: null, tool_calls: [{ id: `call-${requests.length}`, type: 'function', function: { name: 'ferry_request', arguments: JSON.stringify({ method: 'POST', path, body }) } }] } }], usage: { prompt_tokens: 5, completion_tokens: 5 } });
const text = message => typeof message.content === 'string' ? message.content : Array.isArray(message.content) ? message.content.map(p => p.text ?? '').join('') : '';
function findItem(value) {
  if (!value || typeof value !== 'object') return null;
  if (typeof value.number === 'number' && typeof value.id === 'string' && 'attention' in value) return value;
  for (const child of Object.values(value)) { const found = findItem(child); if (found) return found; }
  return null;
}
function reply(body) {
  const messages = body.messages ?? [];
  const all = messages.map(text).join('\n');
  const room = /\/conversations\/(\d+)\/work-items/.exec(all)?.[1];
  const last = messages.map(m => m.role).lastIndexOf('user');
  const tools = messages.slice(last + 1).filter(m => m.role === 'tool');
  for (const tool of tools) { try { itemId = findItem(JSON.parse(text(tool)))?.id ?? itemId; } catch {} }
  const asked = text(messages[last] ?? {});
  if (!room) return say('你好，我是修复助手。');
  const path = `/conversations/${room}/work-items`;
  if (asked.includes('方案 B')) {
    if (tools.length === 0) return call(path, { id: itemId, attention: '', status: 'review', description: '已按方案 B 修复登录接口：重启数据库连接池并加上重试。' });
    return say('已按方案 B 修复并提交验收。');
  }
  if (tools.length === 0) return call(path, { title: '修复登录接口 500', description: '登录接口返回 500，排查数据库连接。' });
  if (tools.length === 1) return call(path, { id: itemId, attention: 'human', attention_note: '需要你确认：可以重启生产数据库连接池吗？' });
  return say('我已经建好工作项，正在等你确认是否可以重启数据库连接池。');
}
const model = httpServer((req, res) => {
  let raw = '';
  req.on('data', chunk => { raw += chunk; });
  req.on('end', () => {
    const body = raw ? JSON.parse(raw) : {};
    requests.push({ path: req.url, body });
    let out;
    if (req.url.endsWith('/embeddings')) {
      const inputs = Array.isArray(body.input) ? body.input : [body.input];
      out = { object: 'list', data: inputs.map((input, index) => ({ object: 'embedding', index, embedding: embed(String(input)) })), model: body.model, usage: { prompt_tokens: 1, total_tokens: 1 } };
    } else if (req.url.endsWith('/chat/completions')) out = reply(body);
    else { res.writeHead(404); res.end(); return; }
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify(out));
  });
});
await new Promise(r => model.listen(0, '127.0.0.1', r));
const modelUrl = `http://127.0.0.1:${model.address().port}/v1`;

const work = await mkdtemp(join(tmpdir(), 'conversation-work-'));
const port = await freePort();
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
const until = async (check, what, tries = 200) => {
  for (let i = 0; i < tries; i++) { if (await check()) return; await new Promise(r => setTimeout(r, 250)); }
  throw Error(`timed out: ${what}`);
};
try {
  await until(async () => { assert.equal(server.exitCode, null, 'server exited'); try { return (await fetch(`${backend}/api/status`)).ok; } catch { return false; } }, 'server start');
  vite = await preview({ preview: { host: '127.0.0.1', port: await freePort(), strictPort: true, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
  const context = await browser.newContext({ locale: 'zh-CN', viewport: { width: 1366, height: 900 } });
  const page = await context.newPage();
  page.setDefaultTimeout(20000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const api = async (path, data, method = data ? 'POST' : 'GET') => {
    const response = await context.request.fetch(`${backend}/api${path}`, { method, headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN' }, ...(data ? { data } : {}) });
    const body = await response.text();
    assert(response.ok(), `${method} ${path}: ${response.status()} ${body}`);
    return body ? JSON.parse(body) : null;
  };
  await api('/setup', { name: 'Owner', email: 'owner@example.invalid', password: 'temporary-conversation-work', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const ws = (await api('/workspaces', { name: 'Work', slug: 'work' })).id;
  const root = `/workspaces/${ws}`;
  const me = await api('/me');
  const grants = me.workspaces.find(w => w.id === ws).permissions;
  const role = await api(`${root}/roles`, { name: 'Agent operator', permissions: grants.filter(p => p.startsWith('collaboration.') || p.startsWith('conversations.')) });
  const profile = await api(`${root}/ai-models`, { name: 'Fixture model', kind: 'api', skip_check: true, state: 'enabled', default_model: 'm', connection: { name: 'Fixture connection', api_key: 'fixture-key', protocol: 'openai', base_url: modelUrl, qps: 1000, concurrency: 10, monthly_limit_micros: 0, prices: [] } });
  const agent = await api(`${root}/ai-agents`, { name: '修复助手', model_profile_id: profile.id, model: 'm', platform_role_id: role.id, owner_id: me.user.id, visibility: 'workspace', state: 'enabled', system_prompt: '' });
  const conversation = await api(`${root}/conversations`, { agent_id: agent.id, title: '登录故障' });
  const chat = `${origin}/zh-CN${root}/conversations/${conversation.id}`;

  // 1. The user asks for work; the Agent tracks it and asks for a person.
  await page.goto(chat);
  const composer = page.locator('textarea').first();
  await composer.fill('帮我修复登录接口 500 错误');
  await composer.press('Enter');
  const card = page.locator('[data-conversation-work] [data-attention]');
  await card.getByText('需要你确认：可以重启生产数据库连接池吗？').waitFor({ timeout: 60000 });
  await page.getByText('我已经建好工作项').first().waitFor();
  assert.match(await card.textContent(), /修复助手 需要人介入/);
  assert.match(await card.textContent(), /#1 修复登录接口 500/);
  const tracked = (await api(`${root}/work-items?origin_conversation_id=${conversation.id}`)).items;
  assert.equal(tracked.length, 1);
  assert.equal(tracked[0].status, 'in_progress');
  assert.equal(tracked[0].assignee_kind, 'agent');
  assert.equal(tracked[0].attention, 'human');
  // Tracking needed no approval: nothing waits in the conversation.
  assert.equal(await page.locator('[data-approval-card], [data-approval]').count(), 0);
  await page.reload();
  await page.locator('[data-waiting-badge]').first().waitFor();
  assert.equal((await page.locator('[data-waiting-badge]').first().textContent()).trim(), '1');
  await page.screenshot({ path: join(shots, 'conversation-attention-1366.png') });
  const workSection = page.locator('[data-conversation-work]');
  const toggle = workSection.locator('[data-conversation-work-toggle]');
  for (const width of [1366, 900]) {
    await page.setViewportSize({ width, height: 900 });
    for (const control of [card, toggle]) {
      const [sectionBox, controlBox] = await Promise.all([workSection.boundingBox(), control.boundingBox()]);
      assert(sectionBox && controlBox && controlBox.width < sectionBox.width - 24,
        `the work item should leave space beside it at ${width}px`);
    }
    if (width === 900) await page.screenshot({ path: join(shots, 'conversation-attention-900.png') });
  }
  await page.setViewportSize({ width: 1366, height: 900 });

  // 2. Sent back with a note: the Agent finishes and hands it in for review.
  await card.getByRole('button', { name: '交回 Agent' }).click();
  await card.getByLabel('告诉 Agent 接下来怎么做').fill('可以重启，用方案 B');
  await card.getByRole('button', { name: '发送' }).click();
  await page.getByText('已按方案 B 修复并提交验收。').first().waitFor({ timeout: 60000 });
  await until(async () => (await api(`${root}/work-items/${tracked[0].id}`)).status === 'review', 'item in review');
  await page.locator('[data-conversation-work] [data-attention]').waitFor({ state: 'detached' });
  await page.locator('[data-conversation-work-toggle]').click();
  await page.locator(`[data-conversation-item="${tracked[0].id}"]`, { hasText: '待验收' }).waitFor();
  await page.screenshot({ path: join(shots, 'conversation-review-1366.png') });

  // 3. Accepting it proposes a knowledge draft; a person publishes it.
  await page.goto(`${origin}/zh-CN${root}/work-items?view=tasks&item=${tracked[0].id}`);
  const drawer = page.locator('[data-work-item-drawer]');
  await drawer.getByRole('group', { name: '状态' }).getByRole('button', { name: '已完成' }).click();
  await until(async () => (await api(`${root}/work-items/${tracked[0].id}`)).status === 'done', 'item done');
  await page.goto(`${origin}/zh-CN${root}/work-items?view=knowledge`);
  await page.locator('[data-root-id="drafts"]').click();
  const draft = page.locator('[data-file-id]', { hasText: '修复登录接口 500' });
  await draft.waitFor();
  await draft.locator('button[title]').last().click();
  const draftDialog = page.locator('[data-doc-dialog]');
  await draftDialog.locator('[data-draft]').waitFor();
  assert.match(await draftDialog.locator('article').textContent(), /方案 B/);
  await page.screenshot({ path: join(shots, 'knowledge-draft-1366.png') });
  await draftDialog.locator('[data-draft]').getByRole('button', { name: '发布' }).click();
  await draftDialog.locator('[data-draft]').waitFor({ state: 'detached' });
  await draftDialog.getByRole('button', { name: '关闭' }).click();
  await draftDialog.waitFor({ state: 'detached' });

  // 4. Semantic search with the fixture's embedding model finds a Word file by meaning.
  await page.locator('[data-settings-toggle]').click();
  await page.locator('#kb-provider').selectOption({ index: 1 });
  await page.locator('#kb-model').fill('concepts');
  await page.locator('[data-search-settings]').getByRole('button', { name: '保存' }).click();
  await page.locator('[data-search-enabled="true"]').waitFor();
  await page.goto(`${origin}/zh-CN${root}/work-items?view=files`);
  await page.locator('input[type=file][aria-label="上传文件"]').setInputFiles({ name: '故障预案.docx', mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', buffer: docx });
  const plan = page.locator('[data-file-id]', { hasText: '故障预案.docx' });
  await plan.waitFor();
  const workspaceRoot = (await api(`${root}/files`)).items.find(f => f.scope === 'workspace');
  await until(async () => (await api(`${root}/files/${workspaceRoot.id}/items`)).items.some(f => f.name === '故障预案.docx' && f.index_state === 'ready'), 'Word file indexed', 240);
  await page.reload();
  await page.locator('[data-file-id][data-index-state="ready"]', { hasText: '故障预案.docx' }).waitFor();
  await page.goto(`${origin}/zh-CN${root}/work-items?view=knowledge`);
  await page.getByLabel('搜索文档和文件').fill('怎么撤销');
  await page.locator('[data-search-mode="hybrid"]').waitFor();
  await page.locator('[data-file-id^="file:"]', { hasText: '故障预案.docx' }).waitFor();
  const found = (await api(`${root}/knowledge-search?limit=20&q=${encodeURIComponent('怎么撤销')}`)).items.find(h => h.kind === 'file' && h.title === '故障预案.docx');
  assert(found, 'the Word file is a hit');
  assert(found.matched.includes('meaning') && !found.matched.includes('words'), `matched by meaning only: ${found.matched}`);
  await page.screenshot({ path: join(shots, 'semantic-search-1366.png') });

  // 5. Phone: the conversation card fits.
  const phone = await browser.newContext({ locale: 'zh-CN', viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  await phone.addCookies(await context.cookies());
  const small = await phone.newPage();
  const second = await api(`${root}/conversations`, { agent_id: agent.id, title: '手机检查' });
  await small.goto(`${origin}/zh-CN${root}/conversations/${second.id}`);
  const smallComposer = small.locator('textarea').first();
  await smallComposer.fill('帮我修复登录接口 500 错误');
  await smallComposer.press('Enter');
  await small.locator('[data-conversation-work] [data-attention]').waitFor({ timeout: 60000 });
  assert(await small.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), 'conversation card fits a phone');
  await small.screenshot({ path: join(shots, 'conversation-attention-390.png') });
  await phone.close();

  assert.deepEqual(errors, []);
  assert(requests.some(r => r.path.endsWith('/embeddings')), 'embedding model used');
  console.log(`conversation work tracking, requests for a person, review, knowledge draft, semantic search of a Word file and phone layout verified (screenshots ${shots})`);
} finally {
  await browser?.close();
  await vite?.close();
  model.close();
  server.kill();
}
