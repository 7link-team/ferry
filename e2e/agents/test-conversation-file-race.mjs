/** Real HTTP coverage for cancelling a draft upload while another group member sends it. */
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { acceptance } from '../lib/conversation-stream.mjs';

await acceptance(async ({ api, auth, member, origin, room }) => {
  const viewer = await member('file-race-reader');
  const path = await room([viewer.id]);
  const other = await room();
  const text = 'draft contents';
  const call = (actor, route, method = 'GET', body) => {
    const json = body !== undefined && !(body instanceof FormData);
    return fetch(origin + '/api' + route, {
      method,
      headers: { ...actor, Origin: origin, 'X-Ferry-Request': '1',
        ...(json ? { 'Content-Type': 'application/json' } : {}) },
      ...(body === undefined ? {} : { body: json ? JSON.stringify(body) : body }),
      signal: AbortSignal.timeout(20_000),
    });
  };
  async function upload() {
    const form = new FormData();
    form.append('file', new Blob([text], { type: 'text/plain' }), 'draft.txt');
    const response = await call(auth, path + '/files', 'POST', form);
    assert.equal(response.status, 201);
    return response.json();
  }
  const send = (path, attachment, marker, actor = viewer.headers) => call(actor, path + '/messages', 'POST', {
    prompt: marker, client_id: randomUUID(), targets: [], attachments: [attachment],
  });

  function uploadBody(contents = text) {
    const body = new FormData();
    body.append('file', new Blob([contents], { type: 'text/plain' }), 'draft.txt');
    return body;
  }
  const receipt = path + '/file-uploads/' + randomUUID();
  const first = await call(auth, receipt, 'POST', uploadBody());
  assert.equal(first.status, 201);
  // Simulate losing the response body after the server commits.
  await first.body.cancel();
  const recovered = await (await call(auth, receipt)).json();
  assert.equal(recovered.state, 'uploaded');
  const replay = await call(auth, receipt, 'POST', uploadBody());
  assert.equal(replay.status, 200);
  assert.deepEqual(await replay.json(), recovered.attachment);
  assert.equal((await call(auth, receipt, 'POST', uploadBody('different bytes'))).status, 409);
  assert.deepEqual(await (await call(viewer.headers, receipt)).json(), { state: 'missing' });
  assert.deepEqual(await (await call(auth, other + receipt.slice(path.length))).json(), { state: 'missing' });
  assert.equal((await call(viewer.headers, receipt, 'DELETE')).status, 200);
  assert.equal((await (await call(auth, receipt)).json()).state, 'uploaded');

  const competing = path + '/file-uploads/' + randomUUID();
  const simultaneous = await Promise.all([
    call(auth, competing, 'POST', uploadBody()),
    call(auth, competing, 'POST', uploadBody()),
  ]);
  assert.deepEqual(simultaneous.map(response => response.status).sort(), [200, 201]);
  const [one, two] = await Promise.all(simultaneous.map(response => response.json()));
  assert.deepEqual(one, two);
  assert.notEqual(one.file_id, recovered.attachment.file_id);
  const selected = await call(viewer.headers, path + '/draft', 'PUT', {
    version: 0, body: { prompt: 'keep upload', attachments: [one] },
  });
  assert(selected.ok);
  const draftVersion = (await selected.json()).version;
  assert.equal((await call(auth, competing, 'DELETE')).status, 409);
  assert((await call(viewer.headers, path + '/draft', 'PUT', { version: draftVersion, body: {} })).ok);
  assert((await call(auth, competing, 'DELETE')).ok);
  assert((await call(auth, competing, 'DELETE')).ok);
  assert.equal((await (await call(auth, competing)).json()).state, 'cancelled');
  assert.equal((await call(auth, competing, 'POST', uploadBody())).status, 409);

  const cancelledEarly = path + '/file-uploads/' + randomUUID();
  assert((await call(auth, cancelledEarly, 'DELETE')).ok);
  assert.equal((await call(auth, cancelledEarly, 'POST', uploadBody())).status, 409);
  assert((await send(path, recovered.attachment, 'recovered attachment committed')).ok);
  assert.equal((await call(auth, receipt, 'DELETE')).status, 409);

  const committed = await upload();
  const committedPath = path + '/files/' + committed.file_id;
  assert.equal((await call(viewer.headers, committedPath, 'DELETE')).status, 404);
  assert.equal((await send(other, committed, 'cross-conversation reference', auth)).status, 404);
  assert((await send(path, committed, 'already committed')).ok);
  assert.equal((await call(auth, committedPath, 'DELETE')).status, 409);
  assert.equal(await (await call(viewer.headers, committedPath)).text(), text);

  const cancelled = await upload();
  const cancelledPath = path + '/files/' + cancelled.file_id;
  assert((await call(auth, cancelledPath, 'DELETE')).ok);
  assert.equal((await send(path, cancelled, 'already cancelled')).status, 404);

  let sends = 0;
  for (let index = 0; index < 8; index++) {
    const attachment = await upload();
    const href = path + '/files/' + attachment.file_id;
    const marker = 'upload race ' + index;
    const post = () => send(path, attachment, marker);
    const remove = () => call(auth, href, 'DELETE');
    let sent, removed;
    if (index % 2 === 0) [sent, removed] = await Promise.all([post(), remove()]);
    else [removed, sent] = await Promise.all([remove(), post()]);
    const message = (await api(path)).messages.find(entry => entry.prompt === marker);
    const file = await call(viewer.headers, href);
    if (sent.ok) {
      sends++;
      assert.equal(removed.status, 409);
      assert.equal(message?.attachments[0]?.file_id, attachment.file_id);
      assert.equal(file.status, 200);
      assert.equal(await file.text(), text);
    } else {
      assert.equal(sent.status, 404);
      assert(removed.ok);
      assert.equal(message, undefined);
      assert.equal(file.status, 404);
    }
  }
  console.log('PASS file reference and cancellation stay consistent', { sent: sends, deleted: 8 - sends });
}, {}, { registrationEnabled: true, agentPermissions: ['conversations.read', 'conversations.run'] });
