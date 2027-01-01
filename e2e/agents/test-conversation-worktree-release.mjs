/**
 * Linux shipped-binary acceptance using isolated SQLite and Runner state.
 * Set FERRY_BINARY and FERRY_RUNNER_BINARY to the candidate executables.
 * Pass the exact previous release executables after the E2E argument separator:
 * npm run e2e -- conversation-worktree-release -- --old-server /path/to/server --old-runner /path/to/runner
 * Pass --require-default-enabled to exercise a standard release without a feature override.
 * Also run the package/service installer and signed updater gates for the release.
 * Server rollback restores the pre-upgrade data backup. Runner state and the
 * source and protected checkouts stay on disk throughout.
 */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { constants, createReadStream } from 'node:fs';
import { access, cp, mkdir, readFile, realpath, rename, writeFile } from 'node:fs/promises';
import { isAbsolute, join } from 'node:path';
import { parseArgs } from 'node:util';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';
import { pathCheck } from '../lib/result-review.mjs';

const tracked = 'manifest.txt';
const conflict = 'conflict.txt';
const untracked = 'draft.txt';
const before = 'Original manifest\n';
const edited = 'Edited manifest\n';
const gitEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));

function git(cwd, args, input) {
  return execFileSync('git', ['-c', 'core.hooksPath=disabled', '-c', 'gc.auto=0',
    '-c', 'user.name=Release acceptance', '-c', 'user.email=release@example.invalid', ...args], {
    cwd, input, encoding: 'utf8', windowsHide: true,
    env: { ...gitEnv, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_OPTIONAL_LOCKS: '0' },
  }).trimEnd();
}

async function snapshot(cwd) {
  const index = git(cwd, ['rev-parse', '--path-format=absolute', '--git-path', 'index']);
  return {
    index: await readFile(index),
    head: git(cwd, ['rev-parse', 'HEAD']),
    refs: git(cwd, ['for-each-ref', '--format=%(refname) %(objectname)']),
    tracked: await readFile(join(cwd, tracked), 'utf8'),
    untracked: await readFile(join(cwd, untracked), 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return null;
    }),
  };
}

async function artifact(path, label) {
  assert(path && isAbsolute(path), label + ' must be an absolute path to a shipped executable');
  const filename = await realpath(path);
  await access(filename, constants.X_OK);
  const hash = createHash('sha256');
  for await (const bytes of createReadStream(filename)) hash.update(bytes);
  return { filename, sha256: hash.digest('hex') };
}

async function stop(child) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, 'exit', { signal: AbortSignal.timeout(7000) });
  child.kill();
  await exited;
}

function statusOf(origin) {
  return fetch(origin + '/api/status', { signal: AbortSignal.timeout(5000) }).then(async response => {
    assert.equal(response.status, 200, 'server status');
    return response.json();
  });
}

async function repoAt(work) {
  const source = join(await realpath(work), 'source');
  await mkdir(source);
  git(source, ['init', '-q', '--object-format=sha1']);
  await writeFile(join(source, tracked), before);
  git(source, ['add', '--', tracked]);
  git(source, ['commit', '-qm', 'Release acceptance base']);
  return source;
}

async function worktreeAt(stage, source) {
  const { agent, api, host, member, origin, root, work } = stage;
  const permissions = ['conversations.create', 'conversations.read', 'conversations.run',
    'ai-agents.read', 'ai-agents.use', 'hosts.files', 'hosts.update'];
  const sponsorRole = await api(root + '/roles', { name: 'Worktree sponsor', permissions });
  const readerRole = await api(root + '/roles', { name: 'Worktree reader',
    permissions: permissions.filter(permission => permission !== 'hosts.files') });
  const sponsor = await member('worktree-sponsor', sponsorRole.id);
  const reader = await member('worktree-reader', readerRole.id);
  const foreign = await api('/workspaces', { name: 'Different workspace', slug: 'different-workspace' });
  let noPaths = pathCheck(work, source);
  async function request(path, { actor = sponsor, method = 'GET', body } = {}) {
    let response, raw;
    try {
      response = await fetch(origin + '/api' + path, { method,
        headers: { ...actor.headers, 'X-Ferry-Request': '1', 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(10000) });
      raw = await response.text();
    } catch (error) {
      throw new Error(`Worktree acceptance: ${method} ${path} failed (${error.name})`, { cause: error });
    }
    const data = response.headers.get('content-type')?.startsWith('application/json') ? JSON.parse(raw) : raw;
    return { status: response.status, data: noPaths(data, method + ' ' + path) };
  }
  const start = { host_id: host.id, agent_ids: [agent.id], cwd: source, start_ref: 'HEAD' };
  const probePath = root + '/conversations/worktrees/probe';
  const denied = await request(probePath, { actor: reader, method: 'POST', body: start });
  assert.equal(denied.status, 403, 'probe without hosts.files');
  const probe = await request(probePath, { method: 'POST', body: start });
  assert.equal(probe.status, 200, 'ordinary member probe');
  assert.equal(probe.data.supported, true, JSON.stringify(probe.data));
  assert.equal(probe.data.head_oid, git(source, ['rev-parse', 'HEAD']));
  assert(probe.data.probe_token, 'probe returned no proof');
  const created = await request(root + '/conversations/worktrees', { method: 'POST', body: {
    request_id: randomUUID(), title: 'Release worktree', kind: 'group', host_id: host.id, cwd: source,
    agent_ids: [agent.id], member_ids: [reader.id],
    worktree: { probe_token: probe.data.probe_token, start_ref: 'HEAD', start_oid: probe.data.head_oid },
  } });
  assert.equal(created.status, 201, JSON.stringify(created.data));
  const conversation = '/conversations/' + created.data.id + '/worktrees';
  const tree = await wait('ordinary member worktree ready', async () => {
    const response = await request(root + conversation);
    assert.equal(response.status, 200, 'list worktrees');
    assert(response.data.items.every(item => item.state !== 'failed'), JSON.stringify(response.data));
    return response.data.items.find(item => item.current && item.state === 'ready');
  }, 30000);
  assert.equal(tree.head_oid, probe.data.head_oid);
  const entry = git(source, ['worktree', 'list', '--porcelain', '-z']).split('\0\0')
    .find(row => row.split('\0').includes('branch refs/heads/' + tree.branch));
  assert(entry, 'Git did not register the conversation branch');
  const cwd = await realpath(entry.split('\0')[0].slice('worktree '.length));
  assert.notEqual(cwd, source, 'conversation edits must be isolated');
  noPaths = pathCheck(work, source, cwd);
  const diffPath = root + conversation + '/' + tree.id + '/diff';
  assert.equal((await request(diffPath, { actor: reader })).status, 403, 'diff without hosts.files');
  const otherRoot = '/workspaces/' + foreign.id;
  const otherRole = await api(otherRoot + '/roles', { name: 'Other workspace sponsor', permissions });
  const invite = await api(otherRoot + '/members/invitation');
  const joinOther = await request('/workspace-memberships', { method: 'POST', body: { code: invite.code } });
  assert(joinOther.status >= 200 && joinOther.status < 300, 'join the second workspace');
  const otherMember = (await api(otherRoot + '/members')).items.find(row => row.user_id === sponsor.id);
  assert(otherMember, 'missing second workspace membership');
  await api(otherRoot + '/members/' + otherMember.id, { role_id: otherRole.id, version: otherMember.version }, 'PATCH');
  const crossWorkspace = await request(otherRoot + conversation + '/' + tree.id + '/diff');
  assert.equal(crossWorkspace.status, 404, 'cross-workspace worktree identifiers');
  return { cwd, request, diffPath, reader, id: tree.id, list: root + conversation };
}

async function checkLayer(tree, head, kind, { draft = false } = {}) {
  const original = await snapshot(tree.cwd);
  const { status, data } = await tree.request(tree.diffPath);
  assert.equal(status, 200, 'get layered diff');
  assert.equal(data.head_oid, head);
  assert.equal(data.truncated, false);
  assert(data.index_token, 'layered diff returned no index token');
  assert.deepEqual(data.files.map(file => [file.path, file.kind]).sort(),
    [...(kind ? [[tracked, kind]] : []), ...(draft ? [[untracked, 'untracked']] : [])].sort());
  if (kind) {
    const file = data.files.find(row => row.path === tracked);
    assert(file.patch.includes('-' + before) && file.patch.includes('+' + edited), 'wrong diff patch');
  }
  assert.deepEqual(await snapshot(tree.cwd), original, 'layered diff changed the real checkout');
  return data.index_token;
}

async function selectIndexPath(tree, kind, path = tracked) {
  const diff = await tree.request(tree.diffPath);
  assert.equal(diff.status, 200);
  assert.equal(diff.data.supports_index, true);
  const list = await tree.request(tree.list);
  assert.equal(list.status, 200);
  const row = list.data.items.find(item => item.id === tree.id);
  assert.equal(row.head_oid, diff.data.head_oid);
  return {
    version: row.version, head_oid: diff.data.head_oid, index_token: diff.data.index_token, kind, path,
  };
}

async function previewIndex(tree, body, actor) {
  return tree.request(tree.diffPath.replace(/diff$/, 'index-preview'), { actor, method: 'POST', body });
}

async function submitIndex(tree, body) {
  return tree.request(tree.diffPath.replace(/diff$/, 'index'), { method: 'POST', body });
}

async function operateIndex(tree, kind, path) {
  const selection = await selectIndexPath(tree, kind, path);
  const original = await snapshot(tree.cwd);
  const preview = await previewIndex(tree, selection);
  assert.equal(preview.status, 200, JSON.stringify(preview.data));
  assert.match(preview.data.path_token, /^[0-9a-f]{64}$/);
  assert.deepEqual(await snapshot(tree.cwd), original, 'index preview changed the checkout');
  const body = { ...selection, path_token: preview.data.path_token, request_id: randomUUID() };
  const accepted = await submitIndex(tree, body);
  assert.equal(accepted.status, 202, JSON.stringify(accepted.data));
  const receipt = await wait('index operation completed', async () => {
    const response = await tree.request(tree.diffPath.replace(/diff$/, 'operations/' + accepted.data.operation_id));
    assert.equal(response.status, 200);
    return ['succeeded', 'failed'].includes(response.data.state) && response.data;
  }, 30000);
  assert.equal(receipt.state, 'succeeded', JSON.stringify(receipt));
  assert.equal(receipt.index_kind, kind);
  assert.equal(receipt.index_outcome, 'applied');
  assert.equal(receipt.commit_oid, undefined);
  const replay = await submitIndex(tree, body);
  assert.equal(replay.status, 200, JSON.stringify(replay.data));
  assert.equal(replay.data.operation_id, receipt.operation_id);
  assert.equal(replay.data.index_outcome, 'applied');
  const stale = await submitIndex(tree, { ...body, request_id: randomUUID() });
  assert.equal(stale.status, 409, 'a stale version was admitted');
  const after = await snapshot(tree.cwd);
  assert.equal(after.head, original.head, 'index operation moved HEAD');
  assert.equal(after.refs, original.refs, 'index operation moved a ref');
  assert.equal(after.tracked, original.tracked);
  assert.equal(after.untracked, original.untracked);
}

async function indexRoundTrip(tree, source) {
  const sourceBefore = await snapshot(source);
  const { cwd } = tree;
  const base = git(cwd, ['rev-parse', 'HEAD']);
  await checkLayer(tree, base);
  await writeFile(join(cwd, tracked), edited);
  const unstaged = await checkLayer(tree, base, 'unstaged');
  const result = await tree.request(tree.diffPath + '?view=result');
  assert.equal(result.status, 200, 'result diff before staging');
  assert.equal(result.data.base_oid, base);
  assert.deepEqual(result.data.files.map(file => [file.path, file.status]), [[tracked, 'modified']]);
  assert(result.data.files[0].patch.includes('+' + edited), 'wrong result diff patch');

  const selection = await selectIndexPath(tree, 'stage');
  assert.equal((await previewIndex(tree, selection, tree.reader)).status, 403, 'preview without hosts.files');
  await operateIndex(tree, 'stage');
  assert.equal(git(cwd, ['diff', '--cached', '--name-only']), tracked);
  const staged = await checkLayer(tree, base, 'staged');
  assert.notEqual(staged, unstaged, 'staging did not invalidate the previous proof');
  await operateIndex(tree, 'unstage');
  assert.equal(git(cwd, ['diff', '--cached', '--name-only']), '');
  assert.notEqual(await checkLayer(tree, base, 'unstaged'), staged, 'unstaging did not invalidate the staged proof');
  assert.deepEqual(await tree.request(tree.diffPath + '?view=result'), result, 'index-only writes changed the result diff');
  assert.equal(await readFile(join(cwd, tracked), 'utf8'), edited);
  assert.deepEqual(await snapshot(source), sourceBefore, 'the source checkout changed');
}

async function checkFallback(tree, head) {
  const { cwd } = tree;
  const blob = git(cwd, ['rev-parse', 'HEAD:' + tracked]);
  git(cwd, ['update-index', '--index-info'], `100644 ${blob} 2\t${conflict}\n100644 ${blob} 3\t${conflict}\n`);
  const original = await snapshot(cwd);
  const full = await tree.request(tree.diffPath);
  assert(full.status >= 400 && full.status < 500, 'full diff did not reject the unmerged index');
  const fallback = await tree.request(tree.diffPath + '?status_fallback=true');
  assert.equal(fallback.status, 200);
  assert.equal(fallback.data.head_oid, head);
  assert.deepEqual(fallback.data.worktree_status, {
    staged: { state: 'complete', paths: [tracked] },
    conflicts: { state: 'complete', paths: [conflict] },
    untracked: { state: 'complete', paths: [untracked] },
  });
  assert(!('files' in fallback.data) && !('index_token' in fallback.data), 'fallback returned commit evidence');
  assert.deepEqual(await snapshot(cwd), original, 'fallback changed the real checkout');
  git(cwd, ['update-index', '--force-remove', '--', conflict]);
}

async function runnerReady(stage, child, version) {
  const { api, root, host, agent } = stage;
  await wait('Runner ' + version + ' ready', async () => {
    assert.equal(child.exitCode, null, 'Runner exited');
    assert.equal(child.signalCode, null, 'Runner was killed');
    const node = await api(root + '/nodes/' + host.id);
    if (node.state !== 'online' || node.agent_version !== version) return false;
    // A probe confirms the live session is ready even if the node row is from
    // the preceding process. The harness provides an isolated stand-in CLI.
    const probe = await api(root + '/ai-agents/' + agent.id + '/probes', {}).catch(() => null);
    return probe?.status?.version === 'codex-cli 0.0.0-latency-probe' && !probe.status.error;
  }, 30000);
}

async function probeOldRunner(stage, source) {
  const { api, root, host, agent } = stage;
  const probe = await api(root + '/conversations/worktrees/probe', {
    host_id: host.id, agent_ids: [agent.id], cwd: source, start_ref: 'HEAD',
  });
  if (probe.supported) assert.equal(probe.head_oid, git(source, ['rev-parse', 'HEAD']));
  else assert.equal(probe.reason, 'unsupported', 'candidate rejected the previous Runner for a different reason');
  return probe.supported;
}

assert.equal(process.platform, 'linux', 'the release fixture needs a Linux Runner');
assert(!process.env.FERRY_TEST_DATABASE_URL, 'the release fixture needs its own disposable SQLite database');
const { values } = parseArgs({ options: {
  'old-server': { type: 'string' },
  'old-runner': { type: 'string' },
  'require-default-enabled': { type: 'boolean', default: false },
} });
const requireDefaultEnabled = values['require-default-enabled'];
if (requireDefaultEnabled) {
  assert.equal(process.env.CONVERSATION_WORKTREES, undefined,
    'default release acceptance must run without CONVERSATION_WORKTREES');
}
const [candidateServer, candidateRunner, previousServer, previousRunner] = await Promise.all([
  artifact(process.env.FERRY_BINARY, 'FERRY_BINARY'),
  artifact(process.env.FERRY_RUNNER_BINARY, 'FERRY_RUNNER_BINARY'),
  artifact(values['old-server'], '--old-server'),
  artifact(values['old-runner'], '--old-runner'),
]);
assert.notEqual(candidateServer.sha256, previousServer.sha256, 'server artifacts are identical');
assert.notEqual(candidateRunner.sha256, previousRunner.sha256, 'Runner artifacts are identical');
const output = join(await evidence('conversation-worktree-release'), 'matrix.json');
const reported = { candidateServer, candidateRunner, previousServer, previousRunner, requireDefaultEnabled, cases: [] };
const passed = name => {
  reported.cases.push(name);
  console.log('PASS', name);
};
const options = { baseline: true, registrationEnabled: true, inspectDatabase: false,
  serverEnv: requireDefaultEnabled ? {} : { CONVERSATION_WORKTREES: '1' },
  timeout: 300000 };
let candidateVersion;

try {
  await acceptance(async stage => {
    candidateVersion = (await statusOf(stage.origin)).version;
    assert(candidateVersion, 'candidate did not report its version');
    reported.candidateVersion = candidateVersion;
    await runnerReady(stage, stage.runner, candidateVersion);
    const source = await repoAt(stage.work);
    const tree = await worktreeAt(stage, source);
    await indexRoundTrip(tree, source);
    await operateIndex(tree, 'stage');
    await writeFile(join(tree.cwd, untracked), 'Untracked work\n');
    await checkFallback(tree, git(source, ['rev-parse', 'HEAD']));
    await checkLayer(tree, git(source, ['rev-parse', 'HEAD']), 'staged', { draft: true });
    passed('fresh candidate: ordinary member, auth boundaries, stage/unstage and status fallback');

    await stop(stage.server);
    await stage.restartServer(candidateServer.filename, { CONVERSATION_WORKTREES: '0' });
    const probe = await probeOldRunner(stage, source);
    assert.equal(probe, false, 'candidate server did not honor its disabled flag');
    passed('candidate server disabled: new worktree admission denied');
  }, {}, { ...options, legacyServer: candidateServer.filename, runnerBinary: candidateRunner.filename });

  await acceptance(async stage => {
    const { api, root, agent, origin, host, work, serverData } = stage;
    const previousVersion = (await statusOf(origin)).version;
    assert(previousVersion && previousVersion !== candidateVersion, 'expected distinct shipped versions');
    reported.previousVersion = previousVersion;
    const ordinary = await stage.room();
    const ordinaryId = ordinary.split('/').at(-1);
    await runnerReady(stage, stage.runner, previousVersion);
    const source = await repoAt(stage.work);
    const previousBackup = join(work, 'previous-server-data');
    const candidateBackup = join(work, 'candidate-server-data');
    let runningServer = stage.server;
    let runningRunner = stage.runner;
    async function switchServer(binary, version, prepareData) {
      await stop(runningServer);
      await prepareData?.();
      runningServer = await stage.restartServer(binary.filename);
      assert.equal((await statusOf(origin)).version, version);
      assert.equal((await api(ordinary)).id, ordinaryId, 'existing conversation disappeared');
    }
    async function switchRunner(binary, version) {
      await stop(runningRunner);
      runningRunner = await stage.startRunner([], binary.filename);
      await runnerReady(stage, runningRunner, version);
    }
    passed('previous release: existing authenticated conversation and Runner registration');

    await switchServer(candidateServer, candidateVersion,
      () => cp(serverData, previousBackup, { recursive: true, errorOnExist: true, force: false }));
    await runnerReady(stage, runningRunner, previousVersion);
    reported.previousRunnerWorktrees = await probeOldRunner(stage, source);
    passed('mixed version: candidate Server with previous Runner');

    await switchRunner(candidateRunner, candidateVersion);
    const tree = await worktreeAt(stage, source);
    await indexRoundTrip(tree, source);
    await operateIndex(tree, 'stage');
    await writeFile(join(tree.cwd, untracked), 'Untracked work\n');
    const head = git(source, ['rev-parse', 'HEAD']);
    const sourceBefore = await snapshot(source);
    const worktreeBefore = await snapshot(tree.cwd);
    const token = await checkLayer(tree, head, 'staged', { draft: true });
    passed('upgrade: both candidate binaries on the previous release data');

    await switchServer(previousServer, previousVersion, async () => {
      execFileSync(candidateServer.filename, ['admin', 'check-schema', '--require-drained-worktree-index'], {
        env: { ...process.env, FERRY_DATA_DIR: serverData }, encoding: 'utf8', windowsHide: true,
      });
      await rename(serverData, candidateBackup);
      await rename(previousBackup, serverData);
    });
    await runnerReady(stage, runningRunner, candidateVersion);
    assert.deepEqual(await snapshot(tree.cwd), worktreeBefore, 'mixed-version server changed the protected checkout');
    passed('mixed version: previous Server with candidate Runner');

    await switchRunner(previousRunner, previousVersion);
    assert.deepEqual(await snapshot(tree.cwd), worktreeBefore, 'rollback changed the protected checkout');
    assert.deepEqual(await snapshot(source), sourceBefore, 'rollback changed the source checkout');
    passed('rollback: previous pair with pre-upgrade backup preserves the old conversation and checkout');

    await switchServer(candidateServer, candidateVersion, async () => {
      await rename(serverData, previousBackup);
      await rename(candidateBackup, serverData);
    });
    await switchRunner(candidateRunner, candidateVersion);
    assert.equal(await checkLayer(tree, head, 'staged', { draft: true }), token, 'upgrade changed the index proof');
    assert.deepEqual(await snapshot(tree.cwd), worktreeBefore, 're-upgrade changed the protected checkout');
    assert.deepEqual(await snapshot(source), sourceBefore, 're-upgrade changed the source checkout');
    assert.equal((await api(root + '/nodes/' + host.id)).agent_version, candidateVersion);
    assert.equal((await api(root + '/ai-agents/' + agent.id)).id, agent.id);
    passed('re-upgrade: conversation, registration, Git index and working files survive');
  }, {}, { ...options, legacyServer: previousServer.filename, runnerBinary: previousRunner.filename });
} finally {
  await writeFile(output, JSON.stringify(reported, null, 2) + '\n');
}
