import { beforeEach, afterEach, test, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
let invoke, releaseInvoke, events;
beforeEach(async () => {
  vi.resetModules();
  document.body.innerHTML = readFileSync('desktop/ui/index.html', 'utf8');
  invoke = vi.fn();
  releaseInvoke = vi.fn().mockResolvedValue('https://github.com/example/project/releases');
  events = {};
  vi.stubGlobal('__TAURI__', { core: { invoke: (command, ...args) => command === 'release_page' || command === 'open_release_page' ? releaseInvoke(command, ...args) : invoke(command, ...args) }, app: { getVersion: async () => '0.1.0-alpha.2' }, event: { listen: async (name, fn) => { events[name] = fn; return () => {}; } } });
  vi.stubGlobal('confirm', vi.fn(() => true));
  await import('./ui/launcher.js');
  invoke.mockClear();
});
afterEach(() => { vi.unstubAllGlobals(); });
test('shared language changes translate the desktop form and retain its draft and update result', async () => {
  document.getElementById('url').value = 'https://draft.example.invalid';
  invoke.mockResolvedValueOnce({ current_version: '0.1.0-alpha.2', version: '0.1.0-alpha.3' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('check-update').disabled).toBe(false));
  const language = document.getElementById('connection-language');
  language.value = 'ms-MY';
  language.dispatchEvent(new Event('change'));
  expect(document.getElementById('url-label').textContent).toBe('Alamat pelayan');
  expect(document.getElementById('open').textContent).toBe('Buka ruang kerja');
  expect(document.getElementById('connection-help').textContent).toContain('setempat');
  expect(document.getElementById('update-status').textContent).toContain('0.1.0-alpha.3');
  expect(document.getElementById('url').value).toBe('https://draft.example.invalid');
  expect(document.getElementById('install-update').hidden).toBe(false);
});
test('release link uses configured URL and native browser command', async () => {
  const link = document.getElementById('release-page');
  expect(releaseInvoke).toHaveBeenCalledWith('release_page');
  expect(link.hidden).toBe(false);
  expect(link.href).toBe('https://github.com/example/project/releases');
  link.click();
  expect(releaseInvoke).toHaveBeenLastCalledWith('open_release_page');
  releaseInvoke.mockRejectedValueOnce('Browser unavailable');
  link.click();
  await vi.waitFor(() => expect(document.getElementById('update-status').textContent).toBe('Browser unavailable'));
});
test('update feedback copies the draft and opens a separate issue form', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  const field = document.getElementById('update-feedback-text');
  const copy = document.getElementById('update-feedback-copy');
  const open = document.getElementById('update-feedback-open');
  expect(document.getElementById('update-feedback').hidden).toBe(false);
  expect(copy.disabled).toBe(true);
  field.value = '  Installer stalls & shows a blank page.  ';
  field.dispatchEvent(new Event('input'));
  expect(copy.disabled).toBe(false);
  copy.click();
  expect(writeText).toHaveBeenCalledWith(field.value);
  expect(invoke).not.toHaveBeenCalled();
  invoke.mockRejectedValueOnce('Browser unavailable');
  open.click();
  expect(invoke).toHaveBeenCalledExactlyOnceWith('open_update_feedback');
  await vi.waitFor(() => expect(document.getElementById('update-feedback-status').textContent).toBe('无法打开 GitHub 问题表单'));
  expect(field.value).toBe('  Installer stalls & shows a blank page.  ');
});
const click = async (id) => { document.getElementById(id).click(); await vi.waitFor(() => expect(document.getElementById('check-update').disabled).toBe(false)); };
test('discovers and installs update without a second confirmation', async () => {
  invoke.mockResolvedValueOnce({ current_version:'0.1.0-alpha.2', version:'0.1.0-alpha.3', notes:'Fixes' });
  await click('check-update');
  expect(document.getElementById('install-update').hidden).toBe(false);
  expect(document.getElementById('update-notes').textContent).toBe('Fixes');
  events['update-progress']({payload:{downloaded:512,total:1024}});
  expect(document.getElementById('update-progress').value).toBe(512);
  invoke.mockResolvedValueOnce(undefined);
  await click('install-update');
  expect(invoke).toHaveBeenLastCalledWith('install_update');
  expect(confirm).not.toHaveBeenCalled();
  expect(document.getElementById('update-status').textContent).toContain('重启');
});
test('latest version and errors leave controls usable', async () => {
  invoke.mockResolvedValueOnce({current_version:'0.1.0-alpha.2'});
  await click('check-update');
  expect(document.getElementById('install-update').hidden).toBe(true);
  expect(document.getElementById('update-status').textContent).toContain('最新版本');
  invoke.mockRejectedValueOnce('network unavailable');
  await click('check-update');
  expect(document.getElementById('update-status').textContent).toBe('network unavailable');
});
test('failed signature is displayed without additional confirmation', async () => {
  invoke.mockResolvedValueOnce({current_version:'0.1.0-alpha.2',version:'0.1.0-alpha.3'});
  await click('check-update');
  invoke.mockRejectedValueOnce('signature invalid');
  await click('install-update');
  expect(document.getElementById('update-status').textContent).toBe('signature invalid');
  expect(document.getElementById('install-update').hidden).toBe(true);
});
test('empty address starts local workspace once and restores controls after failure', async () => {
  let reject;
  invoke.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  document.getElementById('url').value = '   ';
  document.getElementById('open').click();
  expect(invoke).toHaveBeenCalledWith('open_workspace', { serverUrl: '' });
  expect(document.getElementById('open').disabled).toBe(true);
  document.getElementById('open').click();
  expect(invoke).toHaveBeenCalledTimes(1);
  reject('本地服务启动失败');
  await vi.waitFor(() => expect(document.getElementById('open').disabled).toBe(false));
  expect(document.getElementById('connection-error').textContent).toBe('本地服务启动失败');
  invoke.mockResolvedValueOnce({ changed: false, error: null });
  document.getElementById('open').click();
  await vi.waitFor(() => expect(document.getElementById('open').disabled).toBe(false));
  expect(document.getElementById('connection-error').textContent).toBe('');
});

test('clears the old update after a committed service switch with a launcher error', async () => {
  const install = document.getElementById('install-update');
  const open = document.getElementById('open');
  const error = document.getElementById('connection-error');
  document.getElementById('url').value = 'https://service.example.invalid';
  invoke.mockResolvedValueOnce({ current_version: '0.1.0-alpha.2', version: '0.1.0-alpha.3' });
  await click('check-update');
  expect(install.hidden).toBe(false);

  invoke.mockRejectedValueOnce('navigation_blocked');
  open.click();
  await vi.waitFor(() => expect(open.disabled).toBe(false));
  expect(install.hidden).toBe(false);

  invoke.mockResolvedValueOnce({ changed: true, error: 'Could not save the connection' });
  open.click();
  await vi.waitFor(() => expect(open.disabled).toBe(false));
  expect(install.hidden).toBe(true);
  expect(error.textContent).toBe('Could not save the connection');
});

test('upgrade locks controls through drain and installation and exposes failure', async () => {
  let reject;
  invoke.mockResolvedValueOnce({current_version:'0.1.0-alpha.2',version:'0.1.0-alpha.3'});
  await click('check-update');
  invoke.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  document.getElementById('install-update').click();
  for (const id of ['open', 'check-update', 'install-update']) expect(document.getElementById(id).disabled).toBe(true);
  events['update-stage']({ payload: '正在等待本地任务完成并安全关闭服务…' });
  expect(document.getElementById('update-status').textContent).toContain('等待本地任务');
  document.getElementById('install-update').click();
  expect(invoke).toHaveBeenCalledTimes(2);
  reject('本地任务仍在结束中，未安装更新');
  await vi.waitFor(() => expect(document.getElementById('open').disabled).toBe(false));
  expect(document.getElementById('update-status').textContent).toContain('未安装更新');
});

for (const server_url of ['', 'https://service.example.invalid']) {
  test(`restores saved connection and opens automatically: ${server_url || 'local'}`, async () => {
    vi.resetModules();
    invoke.mockResolvedValueOnce({ server_url }).mockResolvedValueOnce({ changed: false, error: null });
    await import('./ui/launcher.js');
    expect(invoke.mock.calls).toEqual([
      ['connection_settings'], ['open_workspace', { serverUrl: server_url }],
    ]);
    expect(document.getElementById('url').value).toBe(server_url);
  });
}
test('first launch does not implicitly select local service', async () => {
  vi.resetModules();
  invoke.mockResolvedValueOnce(null);
  await import('./ui/launcher.js');
  expect(invoke.mock.calls).toEqual([['connection_settings']]);
});
test('failed startup retains saved address and allows manual retry', async () => {
  vi.resetModules();
  invoke.mockResolvedValueOnce({server_url: 'https://service.example.invalid'}).mockRejectedValueOnce('连接失败');
  await import('./ui/launcher.js');
  expect(document.getElementById('url').value).toBe('https://service.example.invalid');
  expect(document.getElementById('connection-error').textContent).toBe('连接失败');
  expect(document.getElementById('open').disabled).toBe(false);
});
