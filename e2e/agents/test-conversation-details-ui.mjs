/** Exercise group Webhook and delete controls through Chromium and the real server. */
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const title = 'Webhook acceptance group';
const identityName = 'Fixture integration';
const event = { event_id: 'acceptance-ready', kind: 'status', text: 'Integration ready' };
const fileEvent = { event_id: 'acceptance-report', kind: 'message', text: '' };
const fileName = 'webhook-report.txt';
const fileContents = 'Webhook attachment acceptance sample.\n';
const output = await evidence('conversation-details-ui');

const button = (within, name) => within.getByRole('button', { name, exact: true });
const detailsButton = page => button(page, 'Conversation info');
const webhookButton = details => button(details, 'External Agent webhook');
const deleteButton = within => button(within, 'Delete conversation');

await acceptance(async ({ api, auth, root, origin, agent, member, pageFor }) => {
  const list = root + '/conversations';
  const identities = root + '/external-agents';
  const readerRole = await api(root + '/roles', { name: 'Group reader', permissions: ['conversations.read'] });
  const managerRole = await api(root + '/roles', { name: 'Workspace integration manager',
    permissions: ['conversations.read', 'conversations.update', 'members.update'] });
  const reader = await member('group-reader', readerRole.id);
  const manager = await member('integration-manager', managerRole.id);
  const outsider = await member('outside-group', readerRole.id);
  const [readerAuth, managerAuth, outsiderAuth] = await Promise.all([reader.login(), manager.login(), outsider.login()]);
  const privateTitle = 'Direct acceptance conversation';
  const privateChat = await api(list, { title: privateTitle, agent_id: agent.id });
  const group = await api(list, { title, kind: 'group', member_ids: [reader.id, manager.id], agent_ids: [agent.id] });
  const other = await api('/workspaces', { name: 'Webhook isolation', slug: 'webhook-isolation' });
  const privatePath = `${list}/${privateChat.id}`;
  const groupPath = `${list}/${group.id}`;
  const grants = groupPath + '/external-agents';
  const url = path => `${origin}/en-US${path}`;
  const groupLink = page => page.getByRole('navigation', { name: 'Conversation list' }).getByRole('link', { name: title });

  async function request(path, { headers, method = 'GET', data, expect = 200 } = {}) {
    const response = await fetch(`${origin}/api${path}`, {
      method, headers: { 'X-Ferry-Request': '1', ...(data ? { 'Content-Type': 'application/json' } : {}), ...headers },
      body: data ? JSON.stringify(data) : undefined, signal: AbortSignal.timeout(5000),
    });
    if (response.status !== expect || !response.ok) {
      await response.body?.cancel();
      assert.equal(response.status, expect, `${method} ${path}`);
      return;
    }
    return response.json();
  }

  async function openDetails(page, path, name) {
    await page.goto(url(path));
    await detailsButton(page).click();
    const details = page.getByRole('dialog', { name: 'Conversation info' });
    await details.getByText(name, { exact: true }).waitFor();
    return details;
  }

  async function memberPage(headers) {
    const page = await pageFor({ storageState: { cookies: [], origins: [] } });
    await page.context().addCookies(headers.Cookie.split('; ').map(cookie => {
      const at = cookie.indexOf('=');
      return { name: cookie.slice(0, at), value: cookie.slice(at + 1), url: origin };
    }));
    return page;
  }

  const page = await pageFor();
  page.setDefaultTimeout(10000);
  const privateDetails = await openDetails(page, privatePath, privateTitle);
  assert.equal(await webhookButton(privateDetails).count(), 0);

  const readerPage = await memberPage(readerAuth);
  readerPage.setDefaultTimeout(10000);
  const readerDetails = await openDetails(readerPage, groupPath, title);
  assert.equal(await webhookButton(readerDetails).count(), 0);
  assert.equal(await deleteButton(readerDetails).count(), 0);
  await request(grants, { headers: outsiderAuth, expect: 404 });
  await request(identities, { headers: readerAuth, expect: 403 });
  await request(identities, { headers: readerAuth, method: 'POST', data: { name: identityName }, expect: 403 });
  await request(groupPath, { headers: readerAuth, method: 'DELETE', expect: 403 });
  await request(groupPath, { headers: managerAuth, method: 'DELETE', expect: 404 });

  const details = await openDetails(page, groupPath, title);
  await details.getByText('group-reader', { exact: true }).waitFor();
  await details.getByText('integration-manager', { exact: true }).waitFor();
  await webhookButton(details).click();
  const integration = page.getByRole('dialog', { name: 'Connect an external Agent' });
  await integration.getByRole('textbox', { name: 'External Agent name', exact: true }).fill(identityName);
  await button(integration, 'Create identity').click();
  const tokenField = integration.getByRole('textbox', { name: 'Bearer token', exact: true });
  const select = integration.getByRole('combobox', { name: 'External Agents', exact: true });
  await tokenField.waitFor();
  let token = await tokenField.inputValue();
  assert(/^[a-f0-9]{64}$/.test(token), 'Creation did not issue a valid credential');
  const identity = await select.inputValue();
  assert(/^\d+$/.test(identity), 'Creation did not select its identity');
  const credentials = `${identities}/${identity}/credentials`;
  const grant = `${grants}/${identity}`;
  const ingress = `/external-agents/${identity}/rooms/${group.id}/events`;
  const fileIngress = `/external-agents/${identity}/rooms/${group.id}/files`;
  const deliver = (credential, expect, path = ingress, data = event) => request(path, {
    headers: { Authorization: `Bearer ${credential}` }, method: 'POST', data, expect,
  });
  async function deliverFile(credential, expect, contents = fileContents, path = fileIngress) {
    const body = new FormData();
    body.append('event', JSON.stringify(fileEvent));
    body.append('file', new Blob([contents], { type: 'text/plain' }), fileName);
    const response = await fetch(`${origin}/api${path}`, {
      method: 'POST', headers: { Authorization: `Bearer ${credential}`, 'X-Ferry-Request': '1' },
      body, signal: AbortSignal.timeout(5000),
    });
    assert.equal(response.status, expect, `POST ${path}`);
    if (response.ok) return response.json();
    await response.body?.cancel();
  }

  await request(grant, { headers: readerAuth, method: 'PUT', expect: 403 });
  await request(grant, { headers: managerAuth, method: 'PUT', expect: 404 });
  await request(credentials, { headers: readerAuth, method: 'POST', expect: 403 });
  await request(credentials, { headers: readerAuth, method: 'DELETE', expect: 403 });
  await request(`${privatePath}/external-agents/${identity}`, { headers: auth, method: 'PUT', expect: 404 });
  await request(`/workspaces/${other.id}/external-agents/${identity}/credentials`, { headers: auth, method: 'POST', expect: 404 });
  await deliver(token, 404);
  await deliverFile(token, 404);

  await button(integration, 'Allow in this chat').click();
  const removeAccess = button(integration, 'Remove from this chat');
  await removeAccess.waitFor();
  const allowed = (await request(grants, { headers: readerAuth })).items;
  assert.deepEqual(allowed.map(item => item.id), [identity]);
  assert.equal(allowed.some(item => 'token' in item || 'token_hash' in item), false);
  const workspaceIdentity = (await request(identities, { headers: managerAuth })).items.find(item => item.id === identity);
  assert.equal(workspaceIdentity?.name, identityName);
  assert.equal('token' in workspaceIdentity || 'token_hash' in workspaceIdentity, false);
  await request(grant, { headers: managerAuth, method: 'DELETE', expect: 404 });
  const received = await deliver(token, 200);
  assert.deepEqual(await deliver(token, 200), received);
  await deliver(token, 404, `/external-agents/${identity}/rooms/${privateChat.id}/events`);
  const file = await deliverFile(token, 200);
  assert.deepEqual(await deliverFile(token, 200), file);
  await deliverFile(token, 409, 'Different contents');
  await deliverFile(token, 404, fileContents, `/external-agents/${identity}/rooms/${privateChat.id}/files`);

  await button(integration, 'Issue a new token').click();
  const rotated = await wait('new Webhook credential displayed', async () => {
    const value = await tokenField.inputValue();
    return /^[a-f0-9]{64}$/.test(value) && value !== token && value;
  });
  await deliver(token, 401);
  await deliverFile(token, 401);
  await deliver(rotated, 200);
  token = rotated;

  await removeAccess.click();
  await button(integration, 'Allow in this chat').waitFor();
  assert.deepEqual((await api(grants)).items, []);
  assert.equal((await api(identities)).items.find(item => item.id === identity)?.active, true);
  await deliver(token, 404);
  await deliverFile(token, 404);

  await button(integration, 'Revoke token').click();
  await tokenField.waitFor({ state: 'detached' });
  await wait('revoked identity saved', async () => (await api(identities)).items.find(item => item.id === identity)?.active === false);
  await deliver(token, 401);

  await button(integration, 'Issue a new token').click();
  await tokenField.waitFor();
  token = await tokenField.inputValue();
  assert(/^[a-f0-9]{64}$/.test(token), 'Reissue did not supply a valid credential');
  await button(integration, 'Allow in this chat').click();
  await removeAccess.waitFor();
  assert.deepEqual(await deliver(token, 200), received);
  await button(integration, 'Cancel').click();
  await integration.waitFor({ state: 'detached' });

  const deleteRequests = [];
  page.on('request', outgoing => {
    if (outgoing.method() === 'DELETE' && new URL(outgoing.url()).pathname === `/api${groupPath}`) deleteRequests.push(outgoing.method());
  });
  await deleteButton(details).click();
  const confirm = page.getByRole('alertdialog', { name: 'Delete conversation' });
  await confirm.getByText(/for all participants/).waitFor();
  await page.screenshot({ path: join(output, 'delete-confirmation.png') });
  await button(confirm, 'Cancel').click();
  await confirm.waitFor({ state: 'detached' });
  await details.waitFor();
  assert.deepEqual(deleteRequests, []);
  const preserved = await request(groupPath, { headers: readerAuth });
  assert(preserved.members.some(person => person.id === reader.id));
  assert.equal(preserved.messages.filter(message => message.id === received.message_id && message.prompt === event.text).length, 1);
  const [fileMessage] = preserved.messages.filter(message => message.id === file.message_id);
  assert.equal(fileMessage?.attachments.length, 1);
  const [attachment] = fileMessage.attachments;
  assert.equal(attachment.name, fileName);
  const filePath = `${groupPath}/files/${attachment.file_id}`;
  await request(filePath, { headers: outsiderAuth, expect: 404 });
  await request(`${privatePath}/files/${attachment.file_id}`, { headers: auth, expect: 404 });
  await button(readerDetails, 'Cancel').click();
  const download = readerPage.waitForEvent('download');
  await readerPage.getByRole('link', { name: `Download ${fileName}`, exact: true }).click();
  const downloaded = await download;
  assert.equal(downloaded.suggestedFilename(), fileName);
  await downloaded.saveAs(join(output, fileName));
  assert.equal(await readFile(join(output, fileName), 'utf8'), fileContents);
  await readerPage.screenshot({ path: join(output, 'webhook-attachment.png') });
  assert.deepEqual((await api(grants)).items.map(item => item.id), [identity]);
  await button(details, 'Cancel').click();
  await groupLink(page).waitFor();
  await page.getByText(event.text, { exact: true }).waitFor();
  await page.screenshot({ path: join(output, 'webhook-event-after-cancel.png') });

  await detailsButton(page).click();
  await deleteButton(details).click();
  const deleted = page.waitForResponse(response => response.request().method() === 'DELETE' && new URL(response.url()).pathname === `/api${groupPath}`);
  await deleteButton(confirm).click();
  assert.equal((await deleted).status(), 200);
  await confirm.waitFor({ state: 'detached' });
  assert.deepEqual(deleteRequests, ['DELETE']);
  await groupLink(page).waitFor({ state: 'detached' });
  await request(groupPath, { headers: auth, expect: 404 });
  await request(groupPath, { headers: readerAuth, expect: 404 });
  assert(!(await api(list)).items.some(item => item.id === group.id));
  assert(!(await request(list, { headers: readerAuth })).items.some(item => item.id === group.id));
  await deliver(token, 404);
  assert.equal((await api(identities)).items.find(item => item.id === identity)?.active, true);

  await writeFile(join(output, 'report.json'), JSON.stringify({
    web_path: `/en-US${groupPath}`, api_path: `/api${groupPath}`, ingress_path: `/api${ingress}`,
    sample_event: event, message_id: received.message_id,
    file_ingress_path: `/api${fileIngress}`, file_path: `/api${filePath}`, sample_file: fileEvent,
    checks: ['private and read-only controls hidden', 'access scoped to owned groups', 'duplicate event deduplicated',
      'multipart replay deduplicated and changed bytes rejected',
      'member downloaded exact attachment bytes, outside member and wrong room rejected',
      'rotated and revoked credentials rejected', 'removed room access rejected', 'cancel preserved the group',
      'confirmation removed group and ingress for all members'],
  }, null, 2));
  console.log('PASS real Chromium Webhook permissions, event delivery, rotation, removal, revocation, and group delete cancellation and confirmation.');
}, {}, { registrationEnabled: true });
