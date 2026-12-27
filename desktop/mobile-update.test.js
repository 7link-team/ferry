import { runInNewContext } from 'node:vm';
import { afterEach, expect, test, vi } from 'vitest';
import { readFileSync } from 'node:fs';

async function launch(result = {}) {
  vi.resetModules();
  history.replaceState({}, '', '/#connection-settings');
  document.body.innerHTML = readFileSync('desktop/ui/index.html', 'utf8');
  const handlers = {};
  const invoke = vi.fn(async (command) => {
    if (command === 'connection_settings') return null;
    if (command === 'mobile_check_update') return result;
    return { status: 'installer_opened' };
  });
  vi.stubGlobal('__MOBILE_CLIENT__', true);
  vi.stubGlobal('__TAURI__', { core: { invoke }, app: { getVersion: async () => '1.0.0' },
    event: { listen: async (name, handler) => { handlers[name] = handler; return () => {}; } } });
  await import('./ui/launcher.js');
  return { invoke, handlers };
}
afterEach(() => { vi.unstubAllGlobals(); localStorage.clear(); });

test('mobile exposes version check and renders untrusted release notes as text', async () => {
  const { invoke } = await launch({ version: '1.1.0', installable: true,
    notes: '<img src=x onerror=alert(1)>', platform: 'android' });
  expect(document.querySelector('.updates').hidden).toBe(false);
  expect(document.getElementById('version').textContent).toContain('1.0.0');
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('install-update').hidden).toBe(false));
  expect(invoke).toHaveBeenCalledWith('mobile_check_update');
  expect(document.getElementById('update-notes').textContent).toContain('<img');
  expect(document.getElementById('update-notes').querySelector('img')).toBeNull();
});

test('iOS with no distribution URL reports available version without install action', async () => {
  await launch({ version: '1.1.0', installable: false, platform: 'ios' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('update-status').textContent).toContain('1.1.0'));
  expect(document.getElementById('install-update').hidden).toBe(true);
});

test('configured iOS update opens its distribution channel and retains version on language change', async () => {
  const { invoke } = await launch({ version: '1.1.0', installable: true, platform: 'ios' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('install-update').hidden).toBe(false));
  const language = document.getElementById('connection-language');
  language.value = 'en-US'; language.dispatchEvent(new Event('change'));
  expect(document.getElementById('update-status').textContent).toContain('iOS');
  expect(document.getElementById('update-status').textContent).not.toContain('Android');
  invoke.mockResolvedValueOnce({ status: 'distribution_opened' });
  document.getElementById('install-update').click();
  await vi.waitFor(() => expect(document.getElementById('update-status').textContent).toContain('distribution page'));
  expect(invoke).toHaveBeenLastCalledWith('mobile_install_update');
});

test('check failures permit retry and never leave a stale install action', async () => {
  const { invoke } = await launch({ version: '1.1.0', installable: true, platform: 'android' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('install-update').hidden).toBe(false));
  invoke.mockRejectedValueOnce('update_unavailable');
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('check-update').disabled).toBe(false));
  expect(document.getElementById('install-update').hidden).toBe(true);
  expect(document.getElementById('update-status').textContent).not.toContain('update_unavailable');
});

test('missing Android signing remains explicit even when no newer version exists', async () => {
  localStorage.setItem('connection-language', 'en-US');
  await launch({ version: null, installation_configured: false, platform: 'android' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('update-status').textContent).toContain('No persistent Android signing key'));
  expect(document.getElementById('install-update').hidden).toBe(true);
});

test('mobile shows no matching package when the selected channel has no valid release', async () => {
  localStorage.setItem('connection-language', 'en-US');
  const { invoke } = await launch();
  invoke.mockRejectedValueOnce('unsupported');
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('update-status').textContent).toBe('No matching package'));
  expect(document.getElementById('install-update').hidden).toBe(true);
});

test('system install permission remains retryable and download progress is visible', async () => {
  const { invoke, handlers } = await launch({ version: '1.1.0', installable: true, platform: 'android' });
  document.getElementById('check-update').click();
  await vi.waitFor(() => expect(document.getElementById('install-update').hidden).toBe(false));
  invoke.mockResolvedValueOnce({ status: 'permission_required' });
  document.getElementById('install-update').click();
  handlers['mobile-update-progress']({ payload: { downloaded: 20, total: 100 } });
  expect(document.getElementById('update-progress').value).toBe(20);
  await vi.waitFor(() => expect(document.getElementById('install-update').disabled).toBe(false));
  expect(document.getElementById('install-update').hidden).toBe(false);
});

for (const locale of ['zh-CN', 'en-US', 'ms-MY']) {
  test(`mobile update controls use ${locale} copy`, async () => {
    localStorage.setItem('connection-language', locale);
    await launch({ version: null, platform: 'android' });
    document.getElementById('check-update').click();
    await vi.waitFor(() => expect(document.getElementById('check-update').disabled).toBe(false));
    for (const id of ['update-title', 'version', 'check-update', 'update-status']) {
      expect(document.getElementById(id).textContent.trim()).not.toBe('');
    }
    expect(document.documentElement.lang).toBe(locale);
  });
}

const target = { kind: 'desktop', os: 'windows', arch: 'x86_64', package: 'nsis' };
const response = { schema: 1, state: 'ok', server_version: '2.0.0', channel: 'alpha', target,
  latest: '1.1.0-alpha', build: null, notes: '<img src=x>', action: 'desktop_updater', url: null };
const el = id => document.getElementById(id);

async function androidNotice(latest) {
  document.body.innerHTML = readFileSync('desktop/ui/index.html', 'utf8');
  const target = { kind: 'android', os: 'android', arch: 'aarch64', package: 'tauri' };
  const invoke = vi.fn(async command => {
    if (command === 'client_updates') return { status: 200, body: {
      ...response, target, channel: 'stable', latest, action: 'release_page',
      url: 'https://github.com/7link-team/ferry/releases/tag/v' + latest,
    } };
  });
  vi.stubGlobal('__MOBILE_CLIENT__', true);
  vi.stubGlobal('__TAURI__', { core: { invoke } });
  vi.stubGlobal('__CLIENT_TARGET__', target);
  vi.stubGlobal('confirm', () => true);
  const { setupNotices } = await import('./ui/mobile-update.js');
  setupNotices(() => 'en-US', '1.0.0-alpha', () => {}).select('https://example.invalid', false);
  el('notice-channel').value = 'stable';
  el('notice-channel').dispatchEvent(new Event('change'));
  return invoke;
}

test('Android notices hide stable releases with the installed version code', async () => {
  await androidNotice('1.0.0');
  await vi.waitFor(() => expect(el('notice-status').textContent).not.toMatch(/checking/i));
  expect(el('notice-status').textContent).toMatch(/up to date/i);
  expect(el('notice-action').hidden).toBe(true);
});

test('the Android release button invokes the native browser command with only the version', async () => {
  const open = vi.fn();
  vi.stubGlobal('open', open);
  const invoke = await androidNotice('1.0.1');
  await vi.waitFor(() => expect(el('notice-action').hidden).toBe(false));
  await el('notice-action').onclick();
  expect(invoke).toHaveBeenCalledWith('mobile_open_release_page', { version: '1.0.1' });
  expect(open).not.toHaveBeenCalled();
});

async function desktop(body = response) {
  vi.resetModules();
  document.body.innerHTML = readFileSync('desktop/ui/index.html', 'utf8');
  const invoke = vi.fn(async command => {
    if (command === 'connection_settings') return { server_url: 'https://example.invalid/base' };
    if (command === 'open_workspace') return { changed: false, error: null };
    if (command === 'client_updates') return { status: 200, body };
    if (command === 'check_update') return { current_version: '1.0.0-alpha', version: '1.2.0-alpha' };
  });
  vi.stubGlobal('__TAURI__', { core: { invoke }, app: { getVersion: async () => '1.0.0-alpha' },
    event: { listen: async () => () => {} } });
  vi.stubGlobal('__CLIENT_TARGET__', target);
  await import('./ui/launcher.js');
  return invoke;
}

test('startup uses selected service only, skip suppresses prompts but not checks or manual inspection', async () => {
  const invoke = await desktop();
  await vi.waitFor(() => expect(el('notice-action').hidden).toBe(false));
  expect(invoke).toHaveBeenCalledWith('client_updates', { channel: 'alpha' });
  expect(invoke).not.toHaveBeenCalledWith('check_update');
  expect(el('notice-notes').textContent).toBe('<img src=x>');
  expect(el('notice-notes').querySelector('img')).toBeNull();
  el('notice-skip').click();
  const again = await desktop();
  expect(again.mock.calls.filter(([cmd]) => cmd === 'client_updates')).toHaveLength(1);
  expect(el('notice-action').hidden).toBe(true);
  el('notice-check').click();
  await vi.waitFor(() => expect(el('notice-action').hidden).toBe(false));
  el('notice-action').click();
  await vi.waitFor(() => expect(again.mock.calls.some(([cmd]) => cmd === 'check_update')).toBe(true));
  expect(el('install-update').hidden).toBe(true);
});

test.each([{schema:2}, {latest:'1.0.0-beta'}, {latest:'1.2.0-alpha.1'}, {channel:'beta'},
  {target:{...target,arch:'aarch64'}}, {url:'https://example.invalid'}, {notes:undefined},
  {state:'disabled',latest:null,action:null,notes:null}])('rejects unsafe update %j', async patch => {
  const invoke = await desktop({...response,...patch});
  el('notice-check').click();
  await vi.waitFor(() => expect(el('notice-status').textContent).not.toBe('检查中…'));
  expect(el('notice-action').hidden).toBe(true);
  expect(el('install-update').hidden).toBe(true);
  expect(invoke.mock.calls.some(([cmd]) => cmd === 'check_update')).toBe(false);
});

test.each([null, 'Could not save the connection'])('a checked desktop update survives reopening and cancellation but clears after a service change (%j)', async error => {
  const invoke = await desktop();
  await vi.waitFor(() => expect(el('notice-action').hidden).toBe(false));
  invoke.mockResolvedValueOnce({ current_version:'1.0.0-alpha',version:response.latest });
  el('notice-action').click();
  await vi.waitFor(() => expect(el('install-update').hidden).toBe(false));
  expect(invoke).toHaveBeenCalledWith('check_update',{ selected:'alpha',expected:response.latest });
  expect(invoke).not.toHaveBeenCalledWith('install_update');
  invoke.mockResolvedValueOnce({ changed: false, error: null });
  el('open').click();
  await vi.waitFor(() => expect(el('open').disabled).toBe(false));
  expect(el('install-update').hidden).toBe(false);

  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm', confirm);
  el('url').value = 'https://second.example.invalid';
  el('url').dispatchEvent(new Event('input'));
  invoke.mockRejectedValueOnce('navigation_confirmation');
  el('open').click();
  await vi.waitFor(() => expect(confirm).toHaveBeenCalledTimes(1));
  expect(el('install-update').hidden).toBe(false);
  expect(invoke).not.toHaveBeenCalledWith('clear_update');

  confirm.mockReturnValue(true);
  invoke.mockRejectedValueOnce('navigation_confirmation').mockRejectedValueOnce('navigation_blocked');
  el('open').click();
  await vi.waitFor(() => expect(el('connection-error').textContent).toContain('无法关闭当前工作空间'));
  expect(el('install-update').hidden).toBe(false);

  invoke.mockRejectedValueOnce('navigation_confirmation').mockRejectedValueOnce('navigation_failed');
  el('open').click();
  await vi.waitFor(() => expect(el('connection-error').textContent).toContain('无法打开服务页面'));
  expect(el('install-update').hidden).toBe(false);

  invoke.mockRejectedValueOnce('navigation_confirmation').mockResolvedValueOnce({ changed: true, error });
  el('open').click();
  await vi.waitFor(() => expect(el('open').disabled).toBe(false));
  expect(invoke).toHaveBeenLastCalledWith('open_workspace', { serverUrl:'https://second.example.invalid', confirmSwitch:true });
  expect(el('install-update').hidden).toBe(true);
  expect(el('connection-error').textContent).toBe(error ?? '');
  el('install-update').click();
  expect(invoke).not.toHaveBeenCalledWith('install_update');
});

test('coalesces clicks and ignores stale results after confirmed channel switch', async () => {
  const invoke = await desktop();
  const confirm = vi.fn(() => false);
  vi.stubGlobal('confirm',confirm);
  const change = () => { el('notice-channel').value = 'beta'; el('notice-channel').dispatchEvent(new Event('change')); };
  change();
  expect(el('notice-channel').value).toBe('alpha');
  let finish;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  el('notice-check').click();
  el('notice-check').click();
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'client_updates')).toHaveLength(2);
  confirm.mockReturnValue(true);
  invoke.mockResolvedValueOnce(undefined).mockResolvedValueOnce({ status:200,body:{ ...response,channel:'beta',
    state:'unsupported',latest:null,action:null,notes:null } });
  change();
  finish({status:200,body:response});
  await vi.waitFor(() => expect(el('notice-status').textContent).toContain('无匹配安装包'));
  expect(el('notice-action').hidden).toBe(true);
  expect(el('notice-channel').value).toBe('beta');
});

test('Retry-After blocks the network while manual controls remain available', async () => {
  const invoke = await desktop();
  vi.useFakeTimers();
  try {
    invoke.mockResolvedValueOnce({ status:429,retry:3,body:{...response,state:'rate_limited',latest:null,notes:null,action:null} });
    el('notice-check').click();
    await vi.advanceTimersByTimeAsync(1000);
    el('notice-check').click();
    expect(el('notice-status').textContent).toContain('2 秒');
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'client_updates')).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(2000);
    el('notice-check').click();
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'client_updates')).toHaveLength(3);
  } finally { vi.useRealTimers(); }
});

test('six locales retain the same target and keep notes inert', async () => {
  await desktop();
  const labels = new Set();
  for (const language of ['zh-CN','zh-TW','en-US','ms-MY','ko-KR','ja-JP']) {
    el('connection-language').value = language;
    el('connection-language').dispatchEvent(new Event('change'));
    expect(document.documentElement.lang).toBe(language);
    expect(el('notice-status').textContent).toContain(response.latest);
    expect(el('notice-notes').children).toHaveLength(0);
    labels.add(el('notice-check').textContent);
  }
  expect(labels.size).toBe(6);
});

test('mobile checks only the saved service, never starts an APK download, and validates the release page', async () => {
  vi.resetModules();
  history.replaceState({}, '', '/#connection-settings');
  document.body.innerHTML = readFileSync('desktop/ui/index.html','utf8');
  const android = {kind:'android',os:'android',arch:'aarch64',package:'tauri'};
  const url = 'https://github.com/7link-team/ferry/releases/tag/v1.1.0-alpha';
  const body = {...response,target:android,action:'release_page',url};
  const invoke = vi.fn(async command => command === 'connection_settings'
    ? {server_url:'https://example.invalid',auto_connect:false} : {status:200,body});
  vi.stubGlobal('__CLIENT_TARGET__',android);
  vi.stubGlobal('__MOBILE_CLIENT__',true);
  vi.stubGlobal('open', vi.fn());
  vi.stubGlobal('__TAURI__',{core:{invoke},app:{getVersion:async ()=>'1.0.0-alpha'},event:{listen:async()=>()=>{}}});
  await import('./ui/launcher.js');
  expect(invoke).toHaveBeenCalledWith('client_updates',{channel:'alpha',startup:true});
  expect(el('notice-action').hidden).toBe(false);
  expect(window.open).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalledWith('mobile_open_release_page', expect.anything());
  await el('notice-action').onclick();
  expect(invoke).toHaveBeenCalledWith('mobile_open_release_page', { version: body.latest });
  expect(window.open).not.toHaveBeenCalled();
  invoke.mockResolvedValueOnce({status:200,body:{...body,url:url+'?redirect=1'}});
  el('notice-check').click();
  await vi.waitFor(() => expect(el('notice-status').textContent).toContain('cannot check'));
  expect(el('notice-action').hidden).toBe(true);
  expect(invoke.mock.calls.filter(([cmd])=>cmd.startsWith('mobile_'))).toEqual([
    ['mobile_open_release_page', { version: body.latest }],
  ]);
});

test('mobile shell binds the approved top document in either callback order and revokes on pagehide', () => {
  const source = readFileSync('desktop/src/mobile.rs','utf8');
  const script = name => source.split('const ' + name + ': &str = r#"')[1].split('"#;')[0];
  const init = script('SHELL_INIT');
  const info = {kind:'android',version:'0.20.0-alpha',build:'120',os:'Android',arch:'aarch64'};
  const bind = script('SHELL_BIND').replace('__ORIGIN__','"https://example.invalid"').replace('__INFO__',JSON.stringify(info));
  for (const first of [init,bind]) {
    for (const mode of ['top','redirect','frame']) {
      const page = new EventTarget();
      const context = {window:page,top:mode==='frame'?{}:page,CustomEvent,
        location:{protocol:'https:',hostname:'example.invalid',origin:mode==='redirect'?'https://other.invalid':'https://example.invalid'},
        addEventListener:page.addEventListener.bind(page),removeEventListener:page.removeEventListener.bind(page),
        dispatchEvent:page.dispatchEvent.bind(page)};
      page.__CLIENT_DOCUMENT_ID__ = 'document';
      runInNewContext(first,context);
      runInNewContext(first===init?bind:init,context);
      if (mode !== 'top') {
        expect(page.__CLIENT_SHELL__ == null).toBe(true);
        continue;
      }
      expect(page.__CLIENT_SHELL__).toEqual(info);
      expect(Object.isFrozen(page.__CLIENT_SHELL__)).toBe(true);
      expect(Reflect.set(page,'__CLIENT_SHELL__',{})).toBe(false);
      page.dispatchEvent(new Event('pagehide'));
      runInNewContext(bind,context);
      expect(page.__CLIENT_SHELL__).toBeNull();
    }
  }
});

test('desktop shell marks redirected top documents without disclosing native details', () => {
  const source = readFileSync('desktop/src/server.rs', 'utf8');
  const script = source.split('fn shell_script(')[1].split('r#"')[1].split('"#')[0];
  const approved = 'https://ferry.example.invalid';
  const info = {kind:'desktop',version:'0.20.0-alpha',os:'Windows'};
  const rendered = script.replace('{}',JSON.stringify(approved)).replace('{}',JSON.stringify(info))
    .replaceAll('{{','{').replaceAll('}}','}');
  for (const [origin, topFrame] of [[approved,true], ['https://redirect.example.invalid',true], [approved,false]]) {
    const page = new EventTarget();
    runInNewContext(rendered, {
      window: page, top: topFrame ? page : {}, location: { origin, protocol:'https:' },
      addEventListener: page.addEventListener.bind(page),
    });
    if (!topFrame) {
      expect('__CLIENT_SHELL__' in page).toBe(false);
      continue;
    }
    expect(Reflect.set(page,'__CLIENT_SHELL__',{})).toBe(false);
    expect(page.__CLIENT_SHELL__).toEqual(origin === approved ? info : null);
    page.dispatchEvent(new Event('pagehide'));
    expect(page.__CLIENT_SHELL__).toBeNull();
    page.dispatchEvent(new PageTransitionEvent('pageshow',{persisted:true}));
    expect(page.__CLIENT_SHELL__).toEqual(origin === approved ? info : null);
  }
});

test('desktop workspace leave event respects the active page draft guard', async () => {
  const { registerSafety } = await import('../src/shared/api/updateSafety');
  let unsaved = true;
  const remove = registerSafety(() => unsaved);
  const requestLeave = () => window.dispatchEvent(new Event('client-shell:before-leave', {cancelable:true}));
  try {
    expect(requestLeave()).toBe(false);
    unsaved = false;
    expect(requestLeave()).toBe(true);
  } finally {
    remove();
  }
});
