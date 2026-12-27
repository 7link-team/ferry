/** Personal zero state, preference CAS, isolation and read/delete contracts. */
import assert from 'node:assert/strict';
import { notificationService } from '../lib/notification-service.mjs';
await notificationService(async ({ request, w }) => {
  const pref = w + '/notification-preferences/1',
    box = w + '/notification-inbox';
  const other = (await request('/workspaces', 'POST', { name: 'Second', slug: 'second' }, 0)).id;
  const empty = { version: 0, categories: [] };
  assert.deepEqual(await request(pref), empty);
  const update = { version: 0, categories: ['approval', 'alert'] };
  const first = await request(pref, 'PUT', update);
  assert.deepEqual(first, { ...update, version: 1 });
  await request(pref, 'PUT', update, 409);
  assert.deepEqual(await request('/workspaces/' + other + '/notification-preferences/1'), empty);
  for (const body of [
    { ...first, categories: ['other'] },
    { ...first, user_id: '1' },
    { ...first, app_id: 'default' },
  ])
    await request(pref, 'PUT', body, 400);
  assert.deepEqual(await request(pref, 'PUT', { ...first, categories: [] }), { version: 2, categories: [] });
  assert.deepEqual(await request(box + '?category=alert&unread=true'), { items: [], total: 0, page: 1, page_size: 20 });
  assert.deepEqual(await request(box + '-count/1'), { unread: 0 });
  for (const body of [{ ids: [] }, { ids: Array(101).fill('101') }, { ids: ['101'], all: true }])
    await request(box + '-reads', 'POST', body, 400);
  for (const body of [{ ids: Array(100).fill('101') }, { all: true }])
    assert.deepEqual(await request(box + '-reads', 'POST', body), { updated: 0, unread: 0 });
  await request(box + '/101', 'GET', undefined, 404);
  for (let i = 0; i < 2; i++) await request(box + '/101', 'DELETE', undefined, 204);
  assert.deepEqual(
    (await request(w + '/notification-push-deliveries?provider=fcm&state=sent&kind=approval&notification_id=101'))
      .items,
    [],
  );
});
