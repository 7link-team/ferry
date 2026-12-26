/** Six locales, three sizes, masked settings, preferences, inbox and redacted attempts. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { generateKeyPairSync } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { notificationService } from '../lib/notification-service.mjs';
import { launchBrowser, evidence, repo } from '../lib/env.mjs';
const output = await evidence('notification-center');
const messages = JSON.parse(await readFile(join(repo, 'src/shared/i18n/locales/notifications.json'), 'utf8'));
const common = JSON.parse(await readFile(join(repo, 'src/shared/i18n/locales/common-domain.json'), 'utf8'));
const labels = JSON.parse(await readFile(join(repo, 'src/shared/i18n/locales/resource-domain.json'), 'utf8'));
await notificationService(async ({ origin, w, login, request }) => {
  const browser = await launchBrowser();
  try {
    const context = await browser.newContext();
    await login(context);
    const page = await context.newPage();
    page.setDefaultTimeout(12000);
    const pref = w + '/notification-preferences/1';
    const settings = '/platform/settings/1';
    const key = generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey.export({
      format: 'pem',
      type: 'pkcs8',
    });
    const apns = {
      enabled: false,
      key,
      team_id: 'ABCDEFGHIJ',
      key_id: '0123456789',
      bundle_id: 'org.example.test',
      environment: 'sandbox',
    };
    let reads = 0;
    const mail = {
      id: '101',
      kind: 'approval',
      created_at: 1700000000000,
      read_at: null,
      title: 'Manual approval',
      body: 'Notification body',
      target: { conversation_id: '2', turn_id: '3', request_id: '4' },
    };
    const task = {
      id: '103',
      notification_id: '101',
      kind: 'approval',
      provider: 'fcm',
      state: 'sent',
      attempts: 1,
      last_code: 'accepted',
      created_at: mail.created_at,
      sent_at: mail.created_at,
    };
    const list = (item) => ({ items: [item], page: 1, total: 1, page_size: 20 });
    await page.route('**/api' + w + '/notification-**', (route) => {
      const req = route.request(),
        path = new URL(req.url()).pathname.split('/notification-')[1];
      if (path === 'inbox-reads') {
        assert.deepEqual(req.postDataJSON(), { ids: ['101'] });
        reads++;
        return route.fulfill({ json: { updated: 1, unread: 0 } });
      }
      const json = {
        inbox: list(mail),
        'inbox-count/1': { unread: 1 },
        'inbox/101': mail,
        'push-deliveries': list(task),
        'push-deliveries/103': {
          ...task,
          history: [
            {
              attempt_no: 1,
              outcome: 'accepted',
              http_status: 200,
              reason_code: 'accepted',
              duration_ms: 0,
              started_at: mail.created_at,
              finished_at: mail.created_at,
            },
          ],
          extra: 'hidden-marker',
        },
      }[path];
      return json ? route.fulfill({ json }) : route.continue();
    });
    for (const [i, locale] of ['en-US', 'zh-CN', 'zh-TW', 'ja-JP', 'ko-KR', 'ms-MY'].entries()) {
      const go = (path) => page.goto(origin + '/' + locale + path);
      const btn = (name) => page.getByRole('button', { name, exact: true }).first();
      for (const [width, height] of [
        [1280, 800],
        [900, 600],
        [320, 650],
      ]) {
        await page.setViewportSize({ width, height });
        const check = async (name) => {
          assert(
            await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1),
            'horizontal overflow',
          );
          assert(
            !/resource-domain:push\.|notification\.(inbox|readAll|attempts)/.test(
              await page.locator('body').innerText(),
            ),
          );
          await page.screenshot({ path: join(output, locale + '-' + width + '-' + name + '.png') });
        };
        await go('/platform/settings/1/edit?section=push');
        const secret = page.locator('form section textarea').first();
        await secret.waitFor();
        assert.equal(await secret.evaluate((el) => getComputedStyle(el).webkitTextSecurity), 'disc');
        await check('settings');
        await secret.fill('invalid-input');
        await btn(common[locale]['common.save']).click();
        await page.waitForFunction(() => [...document.querySelectorAll('form textarea')].every((el) => !el.value));
        assert(
          await page.evaluate(
            () => ![localStorage, sessionStorage].some((store) => JSON.stringify(store).includes('invalid-input')),
          ),
          'credential draft persisted',
        );
        if (width === 1280) {
          const { version, registration_enabled } = await request(settings);
          await request(settings, 'PATCH', { version, registration_enabled, push: { apns } });
          const conflict = page.waitForResponse((r) => r.url().endsWith(settings) && r.request().method() === 'PATCH');
          await btn(common[locale]['common.save']).click();
          assert.equal((await conflict).status(), 409);
          await btn(common[locale]['app.reload']).click();
          const clear = labels[locale]['push.clear'];
          await btn(clear).waitFor();
          page.once('dialog', (d) => d.accept());
          await btn(clear).click();
          const undo = btn(common[locale]['common.cancel'] + ' · ' + clear);
          await undo.click();
          page.once('dialog', (d) => d.accept());
          await btn(clear).click();
          const saving = page.waitForResponse((r) => r.url().endsWith(settings) && r.request().method() === 'PATCH');
          await btn(common[locale]['common.save']).click();
          const saved = await saving;
          assert.equal(saved.status(), 200);
          assert(
            JSON.stringify(saved.request().postDataJSON().push) ===
              JSON.stringify({ apns: { enabled: false, clear: true } }),
            'clear must only send the changed channel',
          );
          assert.equal((await request(settings)).push.apns.configured, false);
        }
        await go(w + '/notification-inbox');
        await page.getByText('Manual approval').filter({ visible: true }).first().waitFor();
        await check('inbox');
        const before = reads;
        const read = page.waitForResponse(
          (r) => r.url().endsWith('/notification-inbox-reads') && r.request().method() === 'POST',
        );
        await page.getByText('Manual approval').filter({ visible: true }).first().click();
        await read;
        await page.getByText(mail.body).waitFor();
        await check('message');
        assert.equal(reads, before + 1);
        await btn(common[locale]['common.close']).click();
        await btn(messages['notification.preferences'][i]).click();
        const preferences = page.locator('[data-inbox-preferences]');
        await preferences.waitFor();
        const choices = preferences.getByRole('switch');
        assert.equal(await choices.count(), 7);
        assert.equal(await preferences.locator('[role=switch][aria-checked=true]').count(), 0);
        await choices.last().click();
        if (width === 900) {
          await page.setViewportSize({ width: 768, height: 1024 });
          await page.evaluate(() => {
            document.documentElement.style.fontSize = '125%';
          });
          assert.equal(await choices.last().getAttribute('aria-checked'), 'true');
        }
        await check('preferences');
        const latest = await request(pref);
        await request(pref, 'PUT', latest);
        const conflict = page.waitForResponse((r) => r.url().endsWith(pref) && r.request().method() === 'PUT');
        await preferences.locator('button[type=submit]').click();
        assert.equal((await conflict).status(), 409);
        await btn(common[locale]['app.reload']).click();
        await preferences.waitFor();
        assert.equal(await choices.last().getAttribute('aria-checked'), 'false');
        await choices.last().click();
        const saved = page.waitForResponse((r) => r.url().endsWith(pref) && r.request().method() === 'PUT');
        await preferences.locator('button[type=submit]').click();
        assert.equal((await saved).status(), 200);
        const after = await request(pref);
        assert.deepEqual(after.categories, ['alert']);
        await request(pref, 'PUT', { ...after, categories: [] });
        await go(w + '/notification-push-deliveries');
        await page.getByText('FCM', { exact: true }).filter({ visible: true }).first().click();
        await page.getByText('HTTP 200', { exact: false }).filter({ visible: true }).first().waitFor();
        assert(!(await page.locator('body').innerText()).includes('hidden-marker'));
        await check('attempts');
      }
    }
  } finally {
    await browser.close();
  }
});
