/** A platform admin outside a workspace cannot use its personal notification APIs. */
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { notificationService } from '../lib/notification-service.mjs';

await notificationService(async ({ request, session }) => {
  const ordinary = session();
  const settings = '/platform/settings/1';
  const { version, registration_enabled } = await request(settings);
  if (!registration_enabled) await request(settings, 'PATCH', { version, registration_enabled: true });
  await ordinary(
    '/users',
    'POST',
    { name: 'Ordinary', email: 'ordinary@example.invalid', password: 'temporary-ordinary-password' },
    0,
  );
  await ordinary(settings, 'PATCH', { version, registration_enabled: false, push: { enabled: false } }, 403);
  const { id } = await ordinary('/workspaces', 'POST', { name: 'Personal', slug: 'personal' }, 0);
  const w = '/workspaces/' + id;
  const pref = '/notification-preferences/1',
    box = '/notification-inbox',
    device = '/push-devices/' + randomUUID();
  const stored = await ordinary(w + pref, 'PUT', { version: 0, categories: ['approval'] });
  const initial = await ordinary(w + device);
  for (const [path, method, body] of [
    [pref],
    [pref, 'PUT', { version: stored.version, categories: [] }],
    [box],
    [box + '/101'],
    [box + '/101', 'DELETE'],
    [box + '-count/1'],
    [box + '-reads', 'POST', { all: true }],
    ['/push-capabilities'],
    [device],
    [device + '?version=' + initial.version, 'DELETE'],
    [
      device,
      'PUT',
      {
        version: initial.version,
        platform: 'ios',
        provider: 'apns',
        token: 'ab12',
        locale: 'en-US',
        timezone: 'UTC',
        categories: ['approval'],
        quiet_start: null,
        quiet_end: null,
      },
    ],
    ['/push-events/' + randomUUID().replaceAll('-', '')],
  ]) {
    const denied = await request(w + path, method, body, [403, 404]);
    assert(Object.keys(denied).length === 1 && typeof denied.error === 'string', 'personal data exposed');
  }
  assert.deepEqual(await ordinary(w + device), initial);
  assert.deepEqual(await ordinary(w + pref), stored);
});
