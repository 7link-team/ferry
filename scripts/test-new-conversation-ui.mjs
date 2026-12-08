/**
 * The new conversation dialog with real Agents: private or group as one
 * choice, Agents in a scrolling list with search, and each Agent's own
 * approval mode on the right of its row, kept by the server.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, open, readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createServer as netServer } from 'node:net';
import { preview } from 'vite';
import { chromium } from 'playwright';

const freePort = async () => {
  const listener = netServer();
  await new Promise(r => listener.listen(0, '127.0.0.1', r));
  const port = listener.address().port;
  await new Promise(r => listener.close(r));
  return port;
};
const work = await mkdtemp(join(tmpdir(), 'new-conversation-'));
const port = await freePort();
const backend = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(resolve(process.env.FERRY_BINARY || 'target/debug/ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
let browser, vite;
try {
  for (let i = 0; ; i++) {
    assert.equal(server.exitCode, null, 'server exited');
    try { if ((await fetch(`${backend}/api/status`)).ok) break; } catch {}
    assert(i < 300, 'server startup timed out');
    await new Promise(r => setTimeout(r, 100));
  }
  vite = await preview({ preview: { host: '127.0.0.1', port: await freePort(), strictPort: true, proxy: { '/api': { target: backend, ws: true } } } });
  const origin = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await chromium.launch({ headless: true, ...(process.env.PLAYWRIGHT_CHROME_PATH ? { executablePath: process.env.PLAYWRIGHT_CHROME_PATH } : {}) });
  const context = await browser.newContext({ locale: 'zh-CN', extraHTTPHeaders: { 'Accept-Language': 'zh-CN' }, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  let cookie = '';
  async function post(path, data) {
    const response = await fetch(`${backend}/api${path}`, { method: 'POST', headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN', 'Content-Type': 'application/json', Cookie: cookie }, body: JSON.stringify(data), signal: AbortSignal.timeout(30000) });
    const cookies = response.headers.getSetCookie();
    if (cookies.length) {
      cookie = cookies.map(c => c.split(';')[0]).join('; ');
      await context.addCookies(cookies.map(c => {
        const value = c.split(';')[0], at = value.indexOf('=');
        return { name: value.slice(0, at), value: value.slice(at + 1), url: backend };
      }));
    }
    assert(response.ok, `${path}: ${!response.ok ? await response.text() : response.status}`);
    return response.json();
  }
  await post('/setup', { name: 'Room Admin', email: 'room@example.invalid', password: 'temporary-room-password', token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const workspace = (await post('/workspaces', { name: 'Rooms', slug: 'rooms' })).id;



  const shots = process.env.CONVERSATION_SHOTS;
  const shot = async name => { if (shots) await page.screenshot({ path: join(shots, `${name}.png`) }); };
  const get = async path => { const r = await fetch(`${backend}/api${path}`, { headers: { Cookie: cookie } }); assert(r.ok, `${path} ${r.status}`); return r.json(); };
  const root = `/workspaces/${workspace}`;
  const me = (await get('/me')).user.id;
  const profile = await post(`${root}/ai-models`, { name: 'Dialog profile', kind: 'cli', runtime: 'claude', models: [], default_model: '', state: 'enabled' });
  const agents = {};
  for (const name of ['Builder', 'Reviewer', 'Tester']) agents[name] = (await post(`${root}/ai-agents`, { name, owner_id: me, model_profile_id: profile.id, system_prompt: 'Reply briefly.', visibility: 'workspace', state: 'enabled' })).id;

  await page.goto(`${origin}/zh-CN${root}/conversations`);
  await page.getByRole('button', { name: /新建会话|新建/ }).first().click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('radio', { name: /群聊/ }).click();
  const roster = dialog.locator('[data-roster] li', { hasText: 'Builder' }).first();
  await roster.waitFor();
  // Agent details sit left of the approval choice on the same row.
  await dialog.locator('[data-roster]').first().locator('li', { hasText: 'Builder' }).locator('input[type="checkbox"]').check();
  await dialog.locator('[data-roster]').first().locator('li', { hasText: 'Reviewer' }).locator('input[type="checkbox"]').check();
  const builderMode = dialog.getByLabel('Builder · 审批模式');
  await builderMode.waitFor();
  const [rowBox, nameBox, modeBox] = await Promise.all([roster.boundingBox(), roster.getByText('Builder', { exact: true }).boundingBox(), builderMode.boundingBox()]);
  assert(nameBox.x < modeBox.x && modeBox.y < rowBox.y + rowBox.height, 'Agent left, approval mode right, one row');
  await builderMode.selectOption('yolo');
  // Search narrows the list.
  await dialog.getByLabel(/智能体 · 搜索/).fill('Test');
  assert.equal(await dialog.locator('[data-roster]').first().locator('li').count(), 1);
  await dialog.getByLabel(/智能体 · 搜索/).fill('');
  const title = dialog.getByRole('textbox', { name: /^会话标题/ }).first();
  await title.fill('Release room');
  await shot('dialog-agents');
  await dialog.getByRole('button', { name: /^(创建|保存|新建)$/ }).last().click();
  await dialog.waitFor({ state: 'detached' });

  const rooms = await get(`${root}/conversations`);
  const room = rooms.items.find(r => r.title === 'Release room');
  assert(room, 'group conversation created');
  const detail = await get(`${root}/conversations/${room.id}`);
  const modeOf = name => detail.agents.find(a => a.name === name)?.approval_mode;
  assert.equal(detail.agents.length, 2);
  assert.equal(modeOf('Builder'), 'yolo', 'per-Agent approval mode kept');
  assert.notEqual(modeOf('Reviewer'), 'yolo', 'other Agents follow the room default');
  console.log('new conversation dialog: group type, scrolling roster, search and per-Agent approval verified', JSON.stringify(detail.agents.map(a => [a.name, a.approval_mode])));
} finally {
  await browser?.close();
  await vite?.close();
  server.kill();
}
