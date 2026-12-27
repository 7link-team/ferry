/** Off by default, settings CAS, no credential echo, and versioned unsubscribe without delivery. */
import assert from 'node:assert/strict';
import { randomUUID, generateKeyPairSync } from 'node:crypto';
import { notificationService } from '../lib/notification-service.mjs';
await notificationService(async ({ request, w }) => {
  const settings = '/platform/settings/1',
    cap = w + '/push-capabilities';
  const { push, version, registration_enabled } = await request(settings);
  assert.deepEqual(push, {
    enabled: false,
    fcm: { enabled: false, configured: false, paused: false },
    apns: { enabled: false, configured: false, paused: false },
    unifiedpush: { enabled: false },
  });
  const off = { enabled: false, providers: [] };
  assert.deepEqual(await request(cap), off);
  const patch = (version, push, status = 200) =>
    request(settings, 'PATCH', { version, registration_enabled, push }, status);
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
  const safe = (value) => {
    const s = JSON.stringify(value);
    assert(
      ![key.split('\n')[1], apns.team_id, apns.bundle_id, 'token_hash', 'token_sealed', 'PRIVATE KEY'].some((k) =>
        s.includes(k),
      ),
      'sensitive response',
    );
  };
  for (const invalid of [
    null,
    push,
    { enabled: true },
    { apns: { ...apns, clear: true } },
    { apns: { key } },
    { extra: true },
  ])
    safe(await patch(version, invalid, 400));
  const saved = await patch(version, { apns });
  safe(saved);
  safe(await patch(version, { enabled: false }, 409));
  const legacy = await patch(saved.version, undefined);
  safe(legacy);
  const current = await request(settings);
  safe(current);
  assert.equal(current.push.apns.configured, true);
  // This isolated workspace has no event sources. No notification is published.
  const enabled = await patch(legacy.version, { enabled: true, apns: { enabled: true } });
  safe(enabled);
  assert.deepEqual(await request(cap), { enabled: true, providers: ['apns'] });
  const installation = w + '/push-devices/' + randomUUID();
  const token = randomUUID().replaceAll('-', '');
  const registration = {
    version: (await request(installation)).version,
    platform: 'ios',
    provider: 'apns',
    token,
    locale: 'en-US',
    timezone: 'UTC',
    quiet_start: 1439,
    quiet_end: 0,
    categories: ['approval'],
  };
  const redacted = (value) => {
    safe(value);
    assert(!('token' in value) && !JSON.stringify(value).includes(token), 'device response not redacted');
  };
  for (const change of [
    { version: undefined },
    { categories: [] },
    { quiet_start: 1440 },
    { quiet_end: -1 },
    { quiet_end: 1439 },
    { quiet_end: null },
    { token: 'a'.repeat(4097) },
    { user_id: '1' },
  ]) {
    redacted(await request(installation, 'PUT', { ...registration, ...change }, 400));
  }
  const active = await request(installation, 'PUT', registration);
  redacted(active);
  assert(active.state === 'active' && /^[0-9a-f]{32}$/.test(active.binding_id));
  redacted(await request(installation, 'PUT', registration, 409));
  const update = { ...registration, version: active.version, binding_id: active.binding_id, categories: [] };
  const muted = await request(installation, 'PUT', update);
  redacted(muted);
  assert(muted.binding_id === active.binding_id && muted.version !== active.version && muted.categories.length === 0);
  const disabled = await patch(enabled.version, { enabled: false });
  safe(disabled);
  assert.deepEqual(await request(cap), off);
  const kept = await request(installation);
  redacted(kept);
  assert(kept.binding_id === muted.binding_id);
  redacted(await request(installation, 'PUT', { ...update, version: muted.version }, 503));
  safe(await patch(disabled.version, { apns: { enabled: false, clear: true } }));
  const revoked = await request(installation);
  redacted(revoked);
  assert(revoked.state === 'none' && revoked.version !== muted.version);
  const cleared = await request(settings);
  safe(cleared);
  assert.deepEqual(cleared.push, push);
  assert.deepEqual(await request(cap), off);
  const device = w + '/push-devices/' + randomUUID();
  const initial = await request(device);
  assert.equal(initial.state, 'none');
  assert.match(initial.version, /^[1-9]\d*$/);
  const revoke = (v) => device + '?version=' + v;
  const next = await request(revoke(initial.version), 'DELETE');
  assert.notEqual(initial.version, next.version);
  await request(revoke(initial.version), 'DELETE', undefined, 409);
  const last = await request(revoke(next.version), 'DELETE');
  assert.equal(last.state, 'none');
  assert.notEqual(last.version, next.version);
  assert.deepEqual(await request(device), last);
});
