// Check system health, maintenance forms and machine replacement at desktop, tablet and phone widths.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, open, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { builtBinary, evidence, launchBrowser } from '../lib/env.mjs';

const work = await mkdtemp(join(tmpdir(), 'ferry-system-ui-'));
const free = createServer();
await new Promise(resolve => free.listen(0, '127.0.0.1', resolve));
const port = free.address().port;
await new Promise(resolve => free.close(resolve));
const origin = `http://127.0.0.1:${port}`;
const log = await open(join(work, 'server.log'), 'w');
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: `127.0.0.1:${port}` };
delete env.FERRY_DATABASE_URL;
const server = spawn(builtBinary('ferry-server'), [], { env, stdio: ['ignore', log.fd, log.fd], windowsHide: true });
const machine = {
  id: '20', name: 'Machine B', state: 'online', role: 'standby', database_role: 'copy',
  health: { clock_offset_ms: 31001, disks: { database: { available: 2 ** 30, total: 20 * 2 ** 30 } } },
  share: null, telemetry: { version: '1.0.0', installation: 'service' },
};
const verdict = { level: 'amber', conditions: ['switch', 'backup'] };
const overview = { verdict, machines: [{ ...machine, online: true, verdict, disk_warning: true, clock_skewed: true }],
  stopped_apps: [], details: {}, certificate_warning: true,
  upgrade: { version: '2.0.0', phase: 'backup', failed: true, next_command: 'ferry cluster upgrade --continue' } };
const certificate = { domain: 'ferry.example.invalid', phase: 'failed', active_domain: 'old.example.invalid',
  valid_until: 1893456000000, entries: 3, confirmed: 2, error: 'validation', automatic: true };
const backup = {
  target: 's3://test-bucket/backup', last_backup: 1700000000, last_test_restore: null,
  outside_machine: true, available: true, configured_s3: true,
};
const labels = {
  'en-US': ['Ferry system', 'Machines', 'Backups', 'Remove machine', 'Download recovery file', 'Edit backup target'],
  'zh-CN': ['Ferry 系统', '机器', '备份', '移除机器', '下载恢复文件', '修改备份位置'],
  'ms-MY': ['Sistem Ferry', 'Mesin', 'Sandaran', 'Alih keluar mesin', 'Muat turun fail pemulihan', 'Edit sasaran sandaran'],
};
const screenshots = await evidence('ferry-system');
let browser;
try {
  for (let attempt = 0; ; attempt++) {
    assert.equal(server.exitCode, null, 'server exited');
    try { if ((await fetch(`${origin}/api/status`)).ok) break; } catch {}
    assert(attempt < 200, 'server startup timed out');
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  browser = await launchBrowser();
  const headers = { 'X-Ferry-Request': '1' };
  const account = { name: 'System tester', email: 'system@example.invalid', password: 'temporary-system-test-password' };
  const setup = await browser.newContext();
  const initialized = await setup.request.post(`${origin}/api/setup`, {
    headers, data: { ...account, token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() },
  });
  assert(initialized.ok(), await initialized.text());
  await setup.close();
  const ordinary = await browser.newContext();
  const member = { name: 'Member', email: 'member@example.invalid', password: 'temporary-member-test-password' };
  const registered = await ordinary.request.post(`${origin}/api/users`, { headers, data: member });
  assert(registered.ok(), await registered.text());
  const memberLogin = await ordinary.request.post(`${origin}/api/sessions`, { headers, data: member });
  assert(memberLogin.ok(), await memberLogin.text());
  for (const [method, path] of [
    ['GET', 'ferry-system/overview'], ['GET', 'ferry-system/backups'], ['GET', 'machines'],
    ['GET', 'machines/20'], ['POST', 'machines/20/remove'], ['POST', 'machines/20/share'],
    ['POST', 'machines/20/unshare'], ['POST', 'ferry-system/backups/recovery'],
    ['POST', 'ferry-system/backups/run'], ['PUT', 'ferry-system/backups/target'],
    ['GET', 'machines/20/remove'], ['GET', 'machines/20/unshare'],
    ['GET', 'machine-join-credentials/30'], ['POST', 'machine-join-credentials'],
    ['GET', 'workspaces/1/machine-controllers'],
    ['GET', 'ferry-system/protection'], ['POST', 'ferry-system/protection/protect'], ['POST', 'ferry-system/protection/switch/20'],
    ['GET', 'domain-certificate'], ['PUT', 'domain-certificate'],
  ]) {
    const answer = await ordinary.request.fetch(`${origin}/api/platform/${path}`, {
      headers, method, ...(method === 'GET' ? {} : { data: {} }),
    });
    assert.equal(answer.status(), 404, path);
  }
  const forbidden = await ordinary.newPage();
  await forbidden.goto(`${origin}/en-US/platform/ferry-system`);
  assert.equal(await forbidden.getByRole('link', { name: 'Ferry system', exact: true }).count(), 0);
  await ordinary.close();

  for (const [locale, names] of Object.entries(labels)) {
    const context = await browser.newContext({ locale, viewport: { width: 1280, height: 800 } });
    const login = await context.request.post(`${origin}/api/sessions`, { headers, data: account });
    assert(login.ok(), await login.text());
    await context.route('**/api/me', async route => {
      const response = await route.fetch();
      const identity = await response.json();
      await route.fulfill({ response, json: { ...identity, cluster_machine_alerts: true } });
    });
    await context.route('**/api/platform/ferry-system/overview', route => route.fulfill({ json: overview }));
    await context.route('**/api/platform/ferry-system/backups', route => route.fulfill({ json: backup }));
    await context.route(/\/api\/platform\/machines(?:\?.*)?$/, route => route.fulfill({
      json: { items: [machine], total: 1, page: 1, page_size: 20, removed: [{ id: '40', name: 'Old machine', state: 'removed' }] },
    }));
    await context.route('**/api/platform/machines/20/remove', route => route.fulfill({ json: { files_lost: 3, connected: false, database: false } }));
    const mutations = [];
    let protectedDatabase = false;
    await context.route('**/api/platform/reauth', route => {
      const body = route.request().postDataJSON();
      assert.equal(body.password, account.password);
      mutations.push([body.operation, body.target_id]);
      return route.fulfill({ json: { proof: 'test-proof' } });
    });
    await context.route('**/api/platform/ferry-system/protection', route => route.fulfill({
      json: { primary: '10', protected: protectedDatabase, maintenance: false, can_protect: !protectedDatabase,
        switch_targets: protectedDatabase ? ['20'] : [], pending: null, failed: false },
    }));
    await context.route('**/api/platform/ferry-system/protection/*', route => {
      assert.equal(route.request().headers()['x-ferry-reauth'], 'test-proof');
      protectedDatabase = true;
      return route.fulfill({ status: 202 });
    });
    await context.route('**/api/platform/ferry-system/protection/switch/20', route => {
      assert.equal(route.request().headers()['x-ferry-reauth'], 'test-proof');
      return route.fulfill({ status: 202 });
    });
    let savedCertificate;
    await context.route('**/api/platform/domain-certificate', route => {
      if (route.request().method() === 'PUT') {
        assert.equal(route.request().headers()['x-ferry-reauth'], 'test-proof');
        savedCertificate = route.request().postDataJSON();
      }
      return route.fulfill({ json: certificate });
    });
    await context.route('**/api/platform/machines/20', route => route.fulfill({
      json: { ...machine, state: 'offline', protected: protectedDatabase, can_replace: true },
    }));
    await context.route('**/api/platform/machine-join-credentials', route => {
      assert.equal(route.request().headers()['x-ferry-reauth'], 'test-proof');
      assert.deepEqual(route.request().postDataJSON(), { replace: '20' });
      return route.fulfill({ json: { credential_id: '60', secret: 'test.replacement', addresses: ['10.0.0.1:7443'] } });
    });
    await context.route('**/api/platform/machine-join-credentials/60', route => route.fulfill({ json: { stage: 'waiting' } }));
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    for (const width of [1280, 900, 390]) {
      protectedDatabase = false;
      mutations.length = 0;
      savedCertificate = undefined;
      await page.setViewportSize({ width, height: 800 });
      await page.goto(`${origin}/${locale}/platform/ferry-system`);
      await page.locator('[data-verdict="amber"]').waitFor();
      if (width < 768) {
        assert.equal(await page.locator('[data-mobile-navigation] a').first().textContent(), names[0]);
      }
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: join(screenshots, `${locale}-${width}-overview.png`) });
      const upgrade = page.locator('[data-system-upgrade]');
      await upgrade.getByText('2.0.0', { exact: true }).waitFor();
      assert.equal(await upgrade.locator('code').textContent(), 'ferry cluster upgrade --continue');
      assert.equal(await page.locator('[data-system-warnings] li').count(), 3);
      const protection = page.locator('[data-database-protection]');
      await protection.locator('button[aria-expanded=false]').click();
      const protectionForm = protection.locator('form');
      await protectionForm.locator('details summary').click();
      assert.equal(await protectionForm.locator('code').textContent(), 'ferry cluster protect');
      await protectionForm.locator('input[name=password]').fill(account.password);
      await protectionForm.locator('button:not([type=button])').click();
      await protection.locator('button[aria-expanded=false]').waitFor();
      assert.deepEqual(mutations.at(-1), ['protect_database', undefined]);
      await protection.locator('button[aria-expanded=false]').click();
      await protectionForm.locator('select').selectOption('20');
      await protectionForm.locator('details summary').click();
      assert.equal(await protectionForm.locator('code').textContent(), 'ferry cluster failover 20');
      await protectionForm.locator('input[name=password]').fill(account.password);
      await protectionForm.locator('button:not([type=button])').click();
      await protectionForm.waitFor({ state: 'hidden' });
      assert.deepEqual(mutations.at(-1), ['switch_database', '20']);
      const domain = page.locator('[data-domain-certificate]');
      await domain.getByText(certificate.active_domain, { exact: true }).waitFor();
      if (locale === 'en-US') {
        await domain.getByText('The issuer could not verify the domain.', { exact: true }).waitFor();
      }
      await domain.locator('button[aria-expanded=false]').click();
      await domain.locator('select').selectOption('upload');
      await domain.locator('input[name=certificate]').setInputFiles({ name: 'chain.pem', mimeType: 'text/plain', buffer: Buffer.from('test-chain') });
      await domain.locator('input[name=private_key]').setInputFiles({ name: 'key.pem', mimeType: 'text/plain', buffer: Buffer.from('test-private-key') });
      await domain.locator('input[name=password]').fill(account.password);
      await domain.locator('details summary').click();
      assert.match(await domain.locator('code').textContent(), /--rawfile private_key/);
      await domain.locator('form button:not([type=button])').click();
      await domain.locator('form').waitFor({ state: 'hidden' });
      assert.deepEqual(mutations.at(-1), ['change_domain_certificate', undefined]);
      assert.deepEqual(savedCertificate, { mode: 'upload', domain: certificate.domain, certificate: 'test-chain', private_key: 'test-private-key' });
      assert(!((await domain.textContent()).includes('test-private-key')));
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      const tabs = page.getByRole('navigation', { name: names[0], exact: true });
      await tabs.getByRole('link', { name: names[1], exact: true }).click();
      const row = page.locator('[data-resource-list]').getByText(machine.name, { exact: true });
      await row.waitFor();
      await page.locator('[data-removed-machines] summary').click();
      await page.getByRole('link', { name: 'Old machine', exact: true }).waitFor();
      await page.locator('[data-removed-machines] summary').click();
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: join(screenshots, `${locale}-${width}-machines.png`) });
      await row.click();
      assert.match(page.url(), /\/platform\/ferry-system-machines\/20$/);
      await page.locator('[data-machine-disks]').getByText('1 GiB / 20 GiB', { exact: true }).waitFor();
      await page.locator('button[aria-expanded=false]').filter({ hasText: /^(Replace machine|更换机器|Gantikan mesin)$/ }).click();
      const replacement = page.locator('[data-machine-replacement]');
      await replacement.locator('a[href$="/ferry-system-machines/new"]').waitFor();
      await replacement.getByRole('button', { name: names[3] }).waitFor();
      protectedDatabase = false;
      await page.reload();
      await page.locator('button[aria-expanded=false]').filter({ hasText: /^(Replace machine|更换机器|Gantikan mesin)$/ }).click();
      await replacement.locator('input[name=password]').fill(account.password);
      await replacement.locator('form button:not([type=button])').click();
      await replacement.locator('code').waitFor();
      assert.match(await replacement.locator('code').textContent(), /cluster replace '20' --join/);
      assert.deepEqual(mutations.at(-1), ['join_credential', undefined]);
      await page.getByRole('button', { name: names[3] }).click();
      await page.getByRole('dialog').locator('input[name=lost]').waitFor();
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: join(screenshots, `${locale}-${width}-remove.png`) });
      await page.keyboard.press('Escape');
      await tabs.getByRole('link', { name: names[2], exact: true }).click();
      await page.getByRole('button', { name: names[4], exact: true }).click();
      await page.getByRole('dialog').locator('input[name=repeat]').waitFor();
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: join(screenshots, `${locale}-${width}-recovery.png`) });
      await page.keyboard.press('Escape');
      await page.getByRole('link', { name: names[5], exact: true }).click();
      await page.locator('input[name=secret_key]').waitFor();
      assert.equal(await page.locator('input[name=secret_key]').inputValue(), '');
      assert.match(page.url(), /\/platform\/ferry-system-backups\/target\/edit$/);
    }
    assert.deepEqual(errors, []);
    await context.close();
  }
  console.log('PASS Ferry system at three widths and in three languages');
} finally {
  await browser?.close();
  server.kill();
  if (server.exitCode === null && server.signalCode === null) await new Promise(resolve => server.once('exit', resolve));
  await log.close();
  await rm(work, { recursive: true, force: true });
}
