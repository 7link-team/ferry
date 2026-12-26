// Sign-in places on the profile and platform pages, and the state of the location databases
// on nodes of different versions; the API is stubbed, the server side has its own Rust tests.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const out = await evidence('login-location');
const { origin, close } = await servePage(process.env.FERRY_E2E_ORIGIN);
const DAY = 86_400_000, now = Date.now();
const agent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36';
const places = [{ country: 'MY', region: 'Penang', city: 'George Town' }, { country: 'SG', region: 'Singapore', city: 'Singapore' }, null];
const ips = ['198.51.100.9', '2001:db8:85a3:8d3:1319:8a2e:370:7348', '192.168.1.20'];
const user = { id: '2', name: 'Ada', email: 'ada@example.invalid', email_verified: true, active: true, is_superadmin: true, created_at: now - 90 * DAY, last_login_at: now, last_login_ip: ips[0], last_login_location: places[0], version: 1 };
const records = Array.from({ length: 12 }, (_, n) => ({
  id: String(100 + n), user_id: '2', user_name: 'Ada', user_email: user.email, result: n % 3 === 1 ? 'failed' : 'success', method: n % 3 === 2 ? 'otp' : 'password',
  reason: n % 3 === 1 ? 'password' : '', ip: ips[n % 3], user_agent: agent, location: places[n % 3], created_at: now - n * DAY,
}));
const sessions = ips.map((ip, n) => ({ id: String(n + 1), ip, user_agent: agent, created_at: now - DAY, seen_at: now, current: !n, location: places[n] }));
const location_sources = ['dbip', 'ip2region'];
const settings = { id: '1', version: 1, registration_enabled: true, geoip_enabled: true, geoip_update_hours: 8, login_history_days: 90, geoip_maxmind_account: '42', geoip_has_maxmind_key: true, geoip_has_ip2location_token: false, mail_code_valid_minutes: 10, session_access_minutes: 30, session_refresh_days: 14, storage_status: { ok: true }, resource_limits: {} };
const database = (name, more = {}) => ({ name, loaded: true, built_at: now - 3 * DAY, updated_at: now - 2 * DAY, checked_at: now - 3_600_000, next_at: now + 82_800_000, size: 131_000_000, error: '', outdated: false, ...more });
const all = more => ['dbip', 'ip2region-v4', 'ip2region-v6'].map(name => database(name, more));

let browser;
try {
  browser = await launchBrowser();
  for (const { name, width, height, locale, texts } of [
    { name: 'desktop', width: 1280, height: 900, locale: 'zh-CN', texts: { place: '马来西亚 · Penang · George Town', city: '新加坡', next: '下一页', check: '检查更新', done: '检查完成', mixed: '服务版本不一致', behind: '落后于其他节点' } },
    { name: 'tablet', width: 768, height: 900, locale: 'zh-CN', texts: { place: '马来西亚 · Penang · George Town', city: '新加坡', next: '下一页', check: '检查更新', done: '检查完成', mixed: '服务版本不一致', behind: '落后于其他节点' } },
    { name: 'phone', width: 375, height: 760, locale: 'en-US', texts: { place: 'Malaysia · Penang · George Town', city: 'Singapore', next: 'Next', check: 'Check for updates', done: 'Check finished', mixed: 'different server versions', behind: 'Behind other nodes' } },
    { name: 'small-phone', width: 320, height: 640, locale: 'ms-MY', texts: { place: 'Malaysia · Penang · George Town', city: 'Singapura', next: 'Seterusnya', check: 'Semak kemas kini', done: 'Semakan selesai', mixed: 'versi pelayan berbeza', behind: 'Ketinggalan daripada nod lain' } },
  ]) {
    const page = await browser.newPage({ locale, viewport: { width, height } });
    const errors = [], unknown = new Set(), logins = [];
    let asked = 0, polls = 0;
    page.on('pageerror', error => errors.push(error.message));
    await page.route(url => url.pathname.startsWith('/api/'), async route => {
      const url = new URL(route.request().url()), path = url.pathname.replace('/api', '');
      const json = (body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
      if (path === '/me') return json({ user, workspaces: [] });
      if (path === '/setup') return json({ required: false });
      if (path === '/me/preferences') return json({ default_page_size: 20 });
      if (path === '/profile/1') return json({ ...user, id: '1' });
      if (path === '/profile/otp') return json({ enabled: false, available: true, recovery_remaining: 0 });
      if (path === '/profile/tokens') return json({ items: [] });
      if (path === '/profile/sessions') return json({ items: sessions, location_sources });
      if (path === '/platform/users') return json({ items: [user], total: 1, page: 1, page_size: 20, location_sources });
      if (path === '/platform/users/2') return json(user);
      if (path === '/platform/users/2/security') return json({ otp_enabled: true, sessions, tokens: [], location_sources });
      if (path === '/platform/settings/1') return json(settings);
      if (path === '/profile/logins' || path === '/platform/monitor/logins') {
        logins.push(path + url.search);
        const items = records.filter(row => !url.searchParams.get('result') || row.result === url.searchParams.get('result'));
        const at = Number(url.searchParams.get('page') ?? 1), size = Number(url.searchParams.get('page_size') ?? 20);
        return json({ items: items.slice((at - 1) * size, at * size), total: items.length, page: at, page_size: size, location_sources });
      }
      if (path === '/platform/monitor/geoip/updates' && route.request().method() === 'GET') {
        const update = (id, more) => ({ id: String(id), worker_id: 1, hostname: 'ferry-a', name: 'dbip', origin: 'schedule', result: 'unchanged', built_before: now - 3 * DAY, built_at: now - 3 * DAY, source: 'cdn.jsdelivr.net', detail: '', duration_ms: 420, created_at: now - id * 3_600_000, ...more });
        const items = [
          update(1, { result: 'updated', origin: 'manual', built_before: now - 33 * DAY, duration_ms: 18_400, detail: 'download.db-ip.com: HTTP 503' }),
          update(2, { result: 'failed', hostname: 'ferry-b', worker_id: 2, name: 'geolite2', built_at: 0, source: '', detail: 'download.maxmind.com: HTTP 401' }),
          ...Array.from({ length: 10 }, (_, n) => update(n + 3)),
        ];
        const at = Number(url.searchParams.get('page') ?? 1);
        return json({ items: items.slice((at - 1) * 10, at * 10), total: items.length, page: at, page_size: 10 });
      }
      if (path === '/platform/monitor/geoip/updates') { asked = Date.now(); return json({}, 202); }
      if (path === '/platform/monitor/geoip') {
        // The second node answers two reads after the request.
        const done = asked && ++polls > 2;
        const node = (worker_id, hostname, version, more) => ({ worker_id, hostname, instance_id: `instance-${worker_id}`, version, online: true, current: false, reported_at: Date.now(), updating: false, databases: all(), ...more });
        return json({ enabled: true, update_hours: 8, requested_at: asked, nodes: [
          node(1, 'ferry-a', '0.20.1-alpha', { current: true, updating: !!asked && !done }),
          node(2, 'ferry-b', '0.20.1-alpha', done || !asked ? { databases: [database('geolite2', { loaded: false, built_at: 0, updated_at: 0, size: null, error: 'download.maxmind.com: HTTP 401' }), ...all(done ? {} : { outdated: true, built_at: now - 33 * DAY })] } : { reported_at: asked - 20_000 }),
          node(3, 'ferry-c', '0.20.0-alpha', { databases: null }),
        ] });
      }
      unknown.add(path);
      return json({ items: [], total: 0, page: 1, page_size: 20 });
    });
    const fits = async label => {
      const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      assert(wide <= 1, `${name} ${label}: the page scrolls sideways by ${wide}px`);
      await page.screenshot({ path: join(out, `${name}-${label}.png`) });
    };
    const shown = text => page.getByText(text).first();

    await page.goto(`${origin}/${locale}/account?section=${encodeURIComponent('security')}`);
    const history = page.locator('li').filter({ has: page.locator('time') });
    await history.first().scrollIntoViewIfNeeded();
    assert.equal(await history.count(), 10);
    assert((await history.first().innerText()).includes(texts.place));
    assert((await history.nth(1).innerText()).endsWith(` · ${texts.city}`), 'a city state is named once');
    await fits('history');
    await page.getByRole('button', { name: texts.next, exact: true }).click();
    await page.waitForFunction(() => document.querySelectorAll('li time').length === 2);
    await page.locator('li').filter({ hasText: ips[1] }).first().scrollIntoViewIfNeeded();
    await fits('devices');

    await page.goto(`${origin}/${locale}/platform/users`);
    // A phone row has room for the name, email and state only; the detail page shows the place.
    await shown(width < 768 ? user.email : texts.place).waitFor({ state: 'attached' });
    await fits('users');
    await page.goto(`${origin}/${locale}/platform/users/2`);
    await history.first().waitFor();
    await history.first().scrollIntoViewIfNeeded();
    assert(logins.some(url => url.startsWith('/platform/monitor/logins?user_id=2')));
    await fits('user');
    await shown(`${ips[0]} · ${texts.place}`).waitFor({ state: 'attached' });

    await page.goto(`${origin}/${locale}/platform/monitor/logins`);
    await shown(texts.place).waitFor({ state: 'attached' });
    await fits('logins');

    await page.goto(`${origin}/${locale}/platform/monitor/geoip`);
    await shown(texts.mixed).waitFor();
    assert.equal(await page.getByText(texts.behind, { exact: true }).count(), 3);
    for (const title of ['ferry-a', 'ferry-b', 'ferry-c']) assert.equal(await page.getByRole('region', { name: title }).count(), 1);
    await fits('databases');
    await page.getByRole('region', { name: 'ferry-c' }).scrollIntoViewIfNeeded();
    await fits('databases-end');
    const updates = page.locator('li').filter({ has: page.locator('time') });
    assert.equal(await updates.count(), 10);
    assert.match(await updates.first().innerText(), /ferry-a[\s\S]* → [\s\S]*cdn\.jsdelivr\.net[\s\S]*HTTP 503/);
    assert.match(await updates.nth(1).innerText(), /ferry-b[\s\S]*HTTP 401/);
    await updates.first().scrollIntoViewIfNeeded();
    await fits('updates');
    await page.getByRole('button', { name: texts.next, exact: true }).click();
    await page.waitForFunction(() => document.querySelectorAll('li time').length === 2);
    await page.getByRole('button', { name: texts.check }).click();
    await page.getByText(texts.done).waitFor({ timeout: 20_000 });
    assert.equal(await page.getByText(texts.behind, { exact: true }).count(), 0);

    await page.goto(`${origin}/${locale}/platform/settings/1/edit?section=geoip`);
    await page.locator('input[name="geoip_update_hours"]').waitFor();
    assert.equal(await page.locator('input[name="geoip_update_hours"]').inputValue(), '8');
    await page.locator('a[href*="/platform/monitor/geoip"]').first().waitFor();
    await fits('settings');
    assert.deepEqual(errors, []);
    console.log('PASS', name, [...unknown].join(' '));
    await page.close();
  }
  console.log('Screenshots:', out);
} finally {
  await browser?.close();
  await close();
}
