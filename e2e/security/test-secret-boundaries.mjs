// Stored secrets reach only the addresses and people they were saved for; tag values are safe to display.
// A local listener records every credential the server sends out.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, open, readFile } from 'node:fs/promises';
import http from 'node:http';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { request } from 'playwright';
import { builtBinary, evidence } from '../lib/env.mjs';

const out = await evidence('secret-boundaries');
const received = [];
const sink = http.createServer((req, res) => {
  received.push(`${req.url} ${JSON.stringify(req.headers)}`);
  res.writeHead(200, { 'content-type': 'application/json' });
  res.end(JSON.stringify(/\/(models|user)$/.test(req.url) ? { data: [{ id: 'fixture-model' }], login: 'fixture' } : []));
});
await new Promise(done => sink.listen(0, '127.0.0.1', done));
const sinkOrigin = `http://127.0.0.1:${sink.address().port}`;
const saved = `${sinkOrigin}/saved/v1`, chosen = `${sinkOrigin}/chosen/v1`;

const probe = createServer(); await new Promise(done => probe.listen(0, '127.0.0.1', done));
const bind = `127.0.0.1:${probe.address().port}`; await new Promise(done => probe.close(done));
const work = await mkdtemp(join(tmpdir(), 'ferry-secret-boundaries-'));
const env = { ...process.env, FERRY_DATA_DIR: work, FERRY_BIND: bind };
for (const key of ['FERRY_DATABASE_URL', 'FERRY_NATS_URL', 'FERRY_CLUSTER_NAMESPACE']) delete env[key];
const log = await open(join(out, 'server.log'), 'w');
const server = spawn(builtBinary('ferry-server'), [], { env, windowsHide: true, stdio: ['ignore', log.fd, log.fd] });
const person = () => request.newContext({ baseURL: `http://${bind}`, extraHTTPHeaders: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US' } });
async function call(who, method, path, data, expected) {
  const response = await who.fetch('/api' + path, { method, ...(data === undefined ? {} : { data }) });
  const text = await response.text();
  if (expected) assert.equal(response.status(), expected, `${method} ${path}: ${text.slice(0, 300)}`);
  else assert.ok(response.ok(), `${method} ${path}: ${response.status()} ${text.slice(0, 300)}`);
  return text ? JSON.parse(text) : null;
}
const pass = text => console.log('PASS', text);

try {
  for (let i = 0; !(await fetch(`http://${bind}/api/status`).then(r => r.ok, () => false)); i++) {
    assert(server.exitCode === null && i < 300, 'server did not start'); await new Promise(done => setTimeout(done, 200));
  }
  const owner = await person(), member = await person(), password = 'temporary-boundary-password';
  await call(owner, 'POST', '/setup', { name: 'Owner', email: 'owner@example.invalid', password, token: (await readFile(join(work, 'setup-token'), 'utf8')).trim() });
  const root = `/workspaces/${(await call(owner, 'POST', '/workspaces', { name: 'Boundaries', slug: 'boundaries', timezone: 'UTC' })).id}`;
  await call(member, 'POST', '/users', { name: 'Member', email: 'member@example.invalid', password });
  await call(member, 'POST', '/workspace-memberships', { code: (await call(owner, 'GET', root + '/members/invitation')).code });
  const assign = async role_id => {
    const row = (await call(owner, 'GET', root + '/members')).items.find(item => item.email === 'member@example.invalid');
    await call(owner, 'PATCH', `${root}/members/${row.id}`, { role_id, version: row.version });
  };
  const grant = async permissions => assign((await call(owner, 'POST', root + '/roles', { name: 'Role ' + permissions.length + Date.now(), permissions })).id);
  const unsent = async (label, action) => {
    received.length = 0; await action();
    assert.deepEqual(received, [], `${label}: nothing may be sent`); pass(label);
  };

  const connection = base_url => ({ name: 'Company AI', base_url, protocol: 'openai' });
  const profile = { name: 'Company AI', kind: 'api', models: ['fixture-model'], default_model: 'fixture-model', state: 'enabled' };
  const model = await call(owner, 'POST', root + '/ai-models', { ...profile, connection: { ...connection(saved), api_key: 'stored-ai-key' } }, 201);
  const aiCredential = (await call(owner, 'GET', root + '/credentials?scope=ai')).items[0];

  await grant(['ai-models.read', 'ai-models.create', 'ai-models.update']);
  await unsent('a model editor cannot send the stored key to another address by creating a model', () =>
    call(member, 'POST', root + '/ai-models', { ...profile, name: 'Other', provider_id: model.provider_id, connection: connection(chosen) }, 403));
  await unsent('nor by editing one', () =>
    call(member, 'PATCH', `${root}/ai-models/${model.id}`, { ...profile, version: model.version, provider_id: model.provider_id, connection: connection(chosen) }, 403));

  await grant(['ai-models.read', 'ai-models.update', 'credentials.read', 'credentials.use']);
  const discover = (who, base_url, status) => call(who, 'POST', root + '/ai-models/model-discoveries', { provider_id: model.provider_id, connection: { ...connection(base_url), credential_id: aiCredential.id } }, status);
  await unsent('loading a model list cannot redirect the stored key', () => discover(member, chosen, 403));
  await discover(member, saved, 200);
  assert(received.at(-1).includes('stored-ai-key')); pass('the saved address still works for people who may use the connection');
  await discover(owner, chosen, 200); pass('people who may edit the connection can try a new address');

  await grant(['repositories.read', 'repositories.create', 'credentials.read']);
  const token = await call(owner, 'POST', root + '/credentials', { scope: 'build', name: 'Repository token', kind: 'token', username: 'fixture', secret: 'stored-repository-token' }, 201);
  const repository = credential_id => ({ name: 'Repository', description: '', provider: 'gitea', credential_id, base_url: sinkOrigin, api_url: `${sinkOrigin}/api/v1`, organization: '', url: '' });
  await unsent('a repository connection needs the right to use its credential', () => call(member, 'POST', root + '/code-connections', repository(token.id), 403));
  const developer = (await call(owner, 'GET', root + '/roles')).items.find(role => role.builtin && role.permissions.includes('repositories.create') && !role.permissions.includes('credentials.use'));
  await assign(developer.id);
  await call(member, 'POST', root + '/code-connections', repository(token.id), 201);
  pass('built-in developers keep connecting repositories');
  await unsent('an AI key cannot be used as a repository credential', async () => {
    const response = await owner.fetch(`/api${root}/code-connections`, { method: 'POST', data: repository(aiCredential.id) });
    assert.equal(response.status(), 400, await response.text());
  });

  await grant(['hosts.read', 'hosts.create']);
  const login = await call(owner, 'POST', root + '/credentials', { scope: 'host', name: 'Host login', kind: 'password', username: 'root', secret: 'stored-host-password' }, 201);
  const host = { name: 'Host', connection: 'ssh', address: '127.0.0.1', port: 22, username: 'root', credential_id: login.id };
  await call(member, 'POST', root + '/nodes', host, 403);
  const operator = (await call(owner, 'GET', root + '/roles')).items.find(role => role.builtin && role.permissions.includes('hosts.create') && !role.permissions.includes('credentials.update'));
  await assign(operator.id);
  await call(member, 'POST', root + '/nodes', host, 201);
  pass('an SSH host needs the right to use its credential; built-in operators have it');

  await grant(['credentials.read', 'credentials.update']);
  const edit = async (who, secret, status) => {
    const row = await call(owner, 'GET', `${root}/credentials/${aiCredential.id}`);
    return call(who, 'PATCH', `${root}/credentials/${aiCredential.id}`, { name: row.name, kind: row.kind, username: row.username, description: '', secret, version: row.version }, status);
  };
  await edit(member, 'replaced-key', 403);
  received.length = 0; await discover(owner, saved, 200); assert(received[0].includes('stored-ai-key'));
  await edit(owner, 'rotated-key', 200);
  pass('replacing an AI key takes the same rights on every route');
  const small = await call(owner, 'GET', `${root}/credentials/${token.id}`);
  await call(member, 'PATCH', `${root}/credentials/${token.id}`, { name: small.name, kind: 'token', username: 'fixture', secret: 'x'.repeat(64 * 1024 + 1), version: small.version }, 400);
  pass('the secret size limit also holds on update');

  const tag = await call(owner, 'POST', root + '/tags', { name: 'one', color: '#336699' }, 201);
  await call(owner, 'POST', root + '/tags', { name: 'two', color: 'red' }, 201);
  for (const color of ['url(https://example.invalid/pixel.png)', 'red;position:fixed', '#12', 'var(--x)']) await call(owner, 'POST', root + '/tags', { name: 'bad', color }, 400);
  await call(owner, 'PATCH', `${root}/tags/${tag.id}`, { name: 'one', color: 'url(//example.invalid)', version: 1 }, 400);
  const duplicate = await call(owner, 'POST', root + '/tags', { name: 'one', color: '' }, 409);
  assert.match(duplicate.error, /already exists/);
  await call(owner, 'PATCH', `${root}/tags/${tag.id}`, { name: 'two', color: '', version: 1 }, 409);
  pass('tags take only real colors, and a duplicate name is explained');
} finally { server.kill(); sink.close(); await log.close(); }
