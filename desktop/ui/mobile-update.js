import { noticeCopy, updateCopy } from './mobile-copy.js';
import { setupUpdateFeedback } from './update-feedback.js';

// This runs only in the bundled launcher. Remote workspace content has no IPC grant.
export async function setupUpdates(getLocale) {
  const byId = (id) => document.getElementById(id);
  const { core, app, event } = window.__TAURI__;
  const renderFeedback = setupUpdateFeedback(getLocale, () => core.invoke('mobile_open_update_feedback'));
  let notices;
  let current = '';
  let info = null;
  let generation = 0;
  let busy = false;
  let status = 'update_ready';
  const text = () => updateCopy[getLocale()] || updateCopy['en-US'];
  const message = (key) => (text()[key] || (key === 'unsupported' && (noticeCopy[getLocale()] || noticeCopy['en-US']).unsupported) || text().update_unavailable)
    .replace('{version}', info?.version || '');
  function render() {
    const copy = text();
    byId('update-title').textContent = copy.title;
    byId('version').textContent = copy.current.replace('{version}', current);
    byId('check-update').textContent = copy.check;
    byId('install-update').textContent = info?.platform === 'ios' ? copy.distribution : copy.install;
    byId('check-update').disabled = busy;
    byId('install-update').disabled = busy;
    byId('install-update').hidden = !info?.version || !info.installable;
    const missingSetup = info?.installation_configured === false && status !== 'distribution_missing'
      ? (info.platform === 'android' ? copy.android_signing_missing : copy.ios_distribution_missing) : '';
    byId('update-status').textContent = [notices && status === 'update_ready' ? '' : message(status), missingSetup].filter(Boolean).join(' ');
    byId('update-notes').textContent = info?.notes || '';
    byId('update-notes').hidden = !info?.notes;
    notices?.render();
    byId('update-progress').setAttribute('aria-label', copy.progress);
    renderFeedback();
  }
  byId('check-update').addEventListener('click', async () => {
    if (busy) return;
    const id = ++generation;
    busy = true; info = null; status = 'checking';
    byId('update-progress').hidden = true; render();
    try {
      const found = notices ? await core.invoke('mobile_check_update',notices.selection()) : await core.invoke('mobile_check_update');
      if (id !== generation) return;
      info = found;
      status = !info.version ? 'latest' : !info.installable ? 'distribution_missing'
        : info.platform === 'ios' ? 'available_ios' : 'available';
    } catch (error) { if (id === generation) status = String(error); }
    finally { busy = false; render(); }
  });
  byId('install-update').addEventListener('click', async () => {
    if (busy || !info?.installable) return;
    busy = true; status = 'downloading'; render();
    const controls = ['notice-check','notice-channel','notice-skip','notice-action','notice-later','url','open'].map(byId);
    for (const control of controls) control.disabled = true;
    try {
      const result = await core.invoke('mobile_install_update');
      status = result.status;
    } catch (error) { status = String(error); }
    finally {
      for (const control of controls) control.disabled = false;
      busy = false; byId('update-progress').hidden = true; render();
    }
  });
  try {
    await event.listen('mobile-update-progress', ({ payload }) => {
      const progress = byId('update-progress');
      progress.hidden = false;
      if (payload.total > 0) { progress.max = payload.total; progress.value = payload.downloaded; }
      else progress.removeAttribute('value');
    });
    current = await app.getVersion();
  } catch { status = 'update_unavailable'; }
  if (window.__CLIENT_TARGET__) {
    notices = setupNotices(getLocale,current,() => { generation++; info = null; status = 'update_ready'; render(); });
    render.notices = notices;
  }
  document.querySelector('.updates').hidden = false;
  render();
  return render;
}


function parseVersion(value) {
  if (typeof value !== 'string' || value.length > 39) return null;
  const match = /^v?(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})(?:-(alpha|beta))?$/.exec(value);
  if (!match || match[0] !== value) return null;
  const numbers = match.slice(1, 4).map(Number);
  if (numbers.some(n => n > 2147483647)) return null;
  const channel = match[4] || 'stable';
  return { value: value.replace(/^v/, ''), channel, parts: [...numbers, ['alpha','beta','stable'].indexOf(channel)] };
}
function compare(a, b) {
  for (let i = 0; i < 4; i++) if (a.parts[i] !== b.parts[i]) return a.parts[i] - b.parts[i];
  return 0;
}

function validate({ status, body, retry }, target, channel, current) {
  if (!body || body.schema !== 1 || body.channel !== channel ||
      !['kind','os','arch','package'].every(k => body.target?.[k] === target[k]) ||
      !['state','server_version','latest','build','notes','action','url'].every(k => body[k] !== undefined)) throw 'legacy';
  const server = parseVersion(body.server_version);
  if (body.server_version !== null && !server) throw 'legacy';
  if (body.state !== 'ok') {
    if (['latest','build','notes','action','url'].some(k => body[k] !== null)) throw 'legacy';
    const key = ({ '200 disabled':'disabled', '200 unsupported':'unsupported', '400 invalid_request':'invalidRequest',
      '429 rate_limited':'limited', '503 unavailable':'offline' })[status + ' ' + body.state];
    if (!key || (key === 'limited' && (!Number.isSafeInteger(retry) || retry < 1))) throw 'legacy';
    return { key, server, retry };
  }
  const next = parseVersion(body.latest);
  if (status !== 200 || !next || next.channel !== channel ||
      (body.build !== null && (typeof body.build !== 'string' || !/^[A-Za-z0-9._-]{1,64}$/.test(body.build))) ||
      (body.notes !== null && (typeof body.notes !== 'string' || [...body.notes].length > 2000))) throw 'legacy';
  const desktop = target.kind === 'desktop';
  const url = desktop ? null : 'https://github.com/7link-team/ferry/releases/tag/v' + next.value;
  if (target.kind === 'ios' || body.action !== (desktop ? 'desktop_updater' : 'release_page') || body.url !== url) throw 'legacy';
  const androidCode = ({ parts: [major, minor, patch] }) => major * 1_000_000 + minor * 1_000 + patch;
  return compare(next,current) > 0 && (target.kind !== 'android' || androidCode(next) > androidCode(current))
    ? { key:'available', server, version:next.value, notes:body.notes }
    : { key:'latest', server };
}

// Only the bundled launcher owns this UI. The native command reads the saved
// service and constructs the target itself, never accepting a URL from the form.
export function setupNotices(getLocale, version, reset, openUpdater) {
  const target = window.__CLIENT_TARGET__;
  const current = parseVersion(version);
  const mobile = !!window.__MOBILE_CLIENT__;
  const el = id => document.getElementById(id);
  const text = () => noticeCopy[getLocale()] || noticeCopy['en-US'];
  const invoke = window.__TAURI__.core.invoke;
  const selector = el('notice-channel');
  let base, channel, key, result = {}, pending, generation = 0, started = false;
  let until = 0, timer;
  const storage = (method, ...args) => {
    try { return localStorage[method](...args); } catch { return null; }
  };
  function render() {
    const copy = text();
    el('notice').hidden = false;
    if (!mobile) {
      el('check-update').hidden = true;
      el('release-page').hidden = true;
    } else { el('check-update').textContent = copy.direct; el('check-update').hidden = !current && !/-alpha\.\d+$/.test(version); }
    el('version').textContent = copy.version + ' · ' + (current?.value || copy.unknown);
    const server = result.server;
    const diff = current && server ? compare(server,current) : 0;
    el('notice-details').textContent = [copy.build + ' · ' + (window.__CLIENT_BUILD__ || '—'),
      copy.server + ' · ' + (server?.value || copy.unknown), diff ? copy[diff > 0 ? 'newer' : 'older'] : ''].filter(Boolean).join('   ');
    el('notice-label').textContent = copy.channel;
    selector.value = channel || '';
    el('notice-check').textContent = copy.check;
    const seconds = Math.max(0, Math.ceil((until - Date.now()) / 1000));
    if (!seconds && result.key === 'limited') result = { server:result.server };
    el('notice-status').textContent = [result.key ? copy[result.key].replace('{s}',seconds) : '',
      result.version && copy.target + ' · ' + result.version].filter(Boolean).join(' · ');
    el('notice-notes').hidden = !result.version;
    el('notice-notes').textContent = result.version ? result.notes || copy.notes : '';
    for (const id of ['action','later','skip']) {
      const button = el('notice-' + id);
      button.hidden = !result.version;
      button.textContent = copy[id === 'action' ? mobile ? 'release' : 'updater' : id];
    }
    if (seconds) {
      clearTimeout(timer);
      timer = setTimeout(render, 1000);
    }
  }
  function clear(invalidate = true) {
    generation++;
    pending = null;
    result = {};
    reset();
    if (invalidate) void invoke('clear_update').catch(() => {});
    render();
  }
  function scope() {
    key = JSON.stringify([base,target.kind,target.os,target.arch,target.package]);
    channel = storage('getItem','channel:' + key) || current?.channel;
    if (!['alpha','beta','stable'].includes(channel)) channel = current?.channel;
  }
  const skipKey = () => 'skip:' + key + ':' + channel;
  function check(auto) {
    if (pending) { if (!auto) pending.manual = true; return; }
    if (!base || !current || until > Date.now()) {
      reset();
      result = { key: !base ? 'connect' : !current ? 'unknown' : 'limited' };
      render();
      return;
    }
    const task = pending = { manual: !auto };
    const id = ++generation;
    reset();
    result = { key:'checking' };
    render();
    const args = mobile && auto ? { channel, startup:true } : { channel };
    void invoke('client_updates',args).then(reply => {
      if (generation !== id) return;
      result = validate(reply,target,channel,current);
      if (result.key === 'limited') until = Date.now() + result.retry * 1000;
      if (!task.manual) {
        if (!result.version || result.version === storage('getItem',skipKey())) result = { server:result.server };
        else if (!mobile) void invoke('show_update').catch(() => {});
      }
    }).catch(error => {
      if (generation === id) result = task.manual ? { key: ['connect','legacy','unsupported','invalidRequest'].includes(error) ? error : 'offline' } : {};
    }).finally(() => {
      if (generation === id) { pending = null; render(); }
    });
  }
  selector.addEventListener('change', () => {
    const next = selector.value;
    if (!base || !current || !confirm(text().switch)) { render(); return; }
    clear();
    storage('setItem','channel:' + key,next);
    channel = next;
    check(false);
  });
  el('notice-check').onclick = () => check(false);
  el('notice-later').onclick = () => clear();
  el('notice-skip').onclick = () => { storage('setItem',skipKey(),result.version); clear(); };
  el('notice-action').onclick = async () => {
    if (!result.version) return;
    const id = generation;
    const { version } = result;
    result = { key:'checking', server:result.server };
    render();
    try {
      if (mobile) {
        await invoke('mobile_open_release_page', { version });
      } else await openUpdater(channel,version,() => generation === id);
      if (generation === id) result = { server:result.server };
    } catch {
      if (generation === id) { reset(); result = {key:'recheck'}; }
    }
    render();
  };
  if (mobile) el('url').addEventListener('input', () => {
    base = null; clear(); channel = current?.channel; render();
  });
  channel = current?.channel;
  render();
  return {
    render,
    startup(address) {
      this.select(address,false);
      return current ? { channel, skip:storage('getItem',skipKey()), label:text().available } : null;
    },
    selection: () => ({ selected:channel, expected:result.version }),
    select(address, auto = true, replaced = false) {
      const url = new URL(address || 'http://127.0.0.1:4290');
      const next = url.origin + url.pathname.replace(/\/+$/, '');
      if (!mobile && (replaced || (base && base !== next))) clear(false);
      if (base !== next) {
        base = next;
        scope();
      }
      render();
      if (auto && !started) { started = true; check(true); }
    },
  };
}
