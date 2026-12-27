/** Review a real Runner worktree through the production diff and review APIs (T128 R10). */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { constants } from 'node:fs';
import { access, mkdtemp, readFile, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { builtBinary } from '../lib/env.mjs';
import { diffFixture, extendResultReviewDiffCodex } from '../lib/fixtures/result-review-diff-codex.mjs';
import { pathCheck, reviewRequest } from '../lib/result-review.mjs';

const { tracked, deleted, added, oldLine, newLine, fixedLine, addedLine, question } = diffFixture;
const baseFile = ['Load schedule', 'Check order numbers.', 'Keep a copy.', 'Confirm each label.',
  oldLine, 'Save the manifest.', 'Close the dispatch desk.', 'File the receipts.'].join('\n') + '\n';
const fixture = { file: 'result-review-codex.mjs', version: 'codex-cli 0.0.0-review-fixture',
  extend: extendResultReviewDiffCodex };
const gitEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name)));
const oid = /^[0-9a-f]{40}$/;

function gitAt(cwd) {
  return (...args) => execFileSync('git', ['-c', 'core.hooksPath=disabled', '-c', 'gc.auto=0',
    '-c', 'core.excludesFile=',
    '-c', 'user.name=Review fixture', '-c', 'user.email=fixture@example.invalid', ...args], {
    cwd, encoding: 'utf8', windowsHide: true,
    env: { ...gitEnv, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(cwd, '.git', 'no-config'),
      GIT_OPTIONAL_LOCKS: '0' },
  }).trimEnd();
}

async function gitState(cwd) {
  const git = gitAt(cwd);
  const gitPath = path => git('rev-parse', '--path-format=absolute', '--git-path', path);
  return {
    objects: git('count-objects', '-v'),
    head: git('rev-parse', 'HEAD'),
    headFile: await readFile(gitPath('HEAD')),
    refs: git('for-each-ref', '--sort=refname', '--format=%(refname) %(objectname) %(symref)'),
    index: await readFile(gitPath('index')),
  };
}

async function preflight() {
  assert(!process.env.FERRY_TEST_DATABASE_URL, 'R10 requires its isolated SQLite database');
  const { request } = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
  assert.equal(typeof request.newContext, 'function');
  const source = await readFile(new URL('../lib/fixtures/' + fixture.file, import.meta.url), 'utf8');
  const cli = execFileSync(process.execPath, ['--input-type=module', '-', '--version'],
    { encoding: 'utf8', input: fixture.extend(source), windowsHide: true });
  assert.equal(cli.trim(), fixture.version);
  execFileSync(process.execPath, ['--disable-warning=ExperimentalWarning', '-e',
    "require('node:sqlite').DatabaseSync.prototype.open"], { windowsHide: true });
}

function assertDiff(diff, base, files) {
  assert.equal(diff.base_oid, base);
  assert.match(diff.result_oid, oid);
  assert.deepEqual(diff.files.map(({ path, status }) => [path, status]).sort(), files.sort());
}

/** The worktree's own records and the settings a CLI starts with must know the place; nothing else may. */
const PLACES = new Set(['ai_chat_worktrees.source_json', 'ai_chat_worktrees.binding_json', 'conversation_worktree_operations.intent_json',
  'ai_conversations.config', 'ai_conversations.binding', 'ai_chat_agents.config', 'ai_chat_agents.binding']);

function databasePaths(db, directories) {
  const quote = identifier => '"' + identifier.replaceAll('"', '""') + '"';
  const paths = directories.map(directory => Buffer.from(directory));
  const matches = [];
  for (const { name } of db.prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name").all()) {
    const rows = db.prepare(`SELECT * FROM ${quote(name)}`);
    rows.setReadBigInts(true);
    for (const row of rows.iterate()) {
      for (const [column, value] of Object.entries(row)) {
        if (typeof value !== 'string' && !(value instanceof Uint8Array)) continue;
        if (paths.some(path => Buffer.from(value).includes(path))) matches.push(`${name}.${column}`);
      }
    }
  }
  return [...new Set(matches)].filter(place => !PLACES.has(place));
}

async function worktreeFiles(cwd) {
  const paths = gitAt(cwd)('ls-files', '-z', '--cached', '--others', '--exclude-standard').split('\0').filter(Boolean);
  return Promise.all([...new Set(paths)].sort().map(async path => {
    const bytes = await readFile(join(cwd, path)).catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return null;
    });
    return [path, bytes];
  }));
}

async function run(source, base) {
  const { acceptance, wait } = await import('../lib/conversation-stream.mjs');
  const { finishTurn } = await import('../lib/result-review-browser.mjs');
  await acceptance(async ({ root, origin, auth, host, runner, startRunner, agent, db, work }) => {
    assert(db, 'R10 requires its isolated SQLite database');
    let directories = [source];
    let noPaths = pathCheck(work, source);
    const request = (path, method = 'GET', body, status) => reviewRequest(origin, noPaths, path, status,
      { ...auth, 'Accept-Language': 'en-US' }, { method, ...(body && {
        headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
      }) });
    const read = async (path, method, body, status) => {
      const before = await Promise.all(directories.map(gitState));
      try { return await request(path, method, body, status); }
      finally {
        assert.deepEqual(await Promise.all(directories.map(gitState)), before, `${path} changed Git state`);
      }
    };
    const conversations = root + '/conversations';
    const start = { host_id: host.id, cwd: source, start_ref: 'HEAD' };
    const probe = await read(conversations + '/worktrees/probe', 'POST', { ...start, agent_ids: [agent.id] });
    assert.equal(probe.supported, true, JSON.stringify(probe));
    assert.equal(probe.head_oid, base);
    assert(probe.probe_token);
    const created = await request(conversations + '/worktrees', 'POST', {
      request_id: randomUUID(), title: 'Dispatch worktree review', kind: 'group',
      host_id: host.id, cwd: source, agent_ids: [agent.id], member_ids: [],
      worktree: { probe_token: probe.probe_token, start_ref: start.start_ref, start_oid: base },
    });
    const conversation = `${conversations}/${created.id}`;
    const trees = `${conversation}/worktrees`;
    const tree = await wait('conversation worktree to be ready', async () => {
      const { items } = await request(trees);
      assert(items.every(item => item.state !== 'failed'), 'Worktree creation failed');
      return items.find(item => item.current && item.state === 'ready');
    }, 30000);
    assert.equal(tree.head_oid, base);
    const fields = gitAt(source)('worktree', 'list', '--porcelain', '-z').split('\0\0');
    const entry = fields.find(field => field.split('\0').includes(`branch refs/heads/${tree.branch}`));
    assert(entry, 'Runner did not register the conversation branch');
    const cwd = await realpath(entry.split('\0')[0].slice('worktree '.length));
    assert.notEqual(cwd, source);
    directories = [source, cwd];
    noPaths = pathCheck(work, ...directories);
    const originalGit = await gitState(source);
    const originalFiles = await worktreeFiles(source);
    const room = await read(conversation);
    assert.equal(room.kind, 'group');
    assert.equal(room.agents.find(row => row.id === agent.id)?.room_agent_id, tree.chat_agent_id);

    const first = await request(conversation + '/messages', 'POST', {
      prompt: 'Prepare the dispatch changes for review.', client_id: randomUUID(),
      agents: [tree.chat_agent_id], attachments: [],
    });
    const firstTurn = await wait('initial Agent turn', async () =>
      (await read(conversation)).turns.find(turn => turn.message_id === first.id));
    await finishTurn({ api: read, origin }, null, conversation, firstTurn.id);
    const git = gitAt(cwd);
    assert.equal(git('ls-files', '--others', '--exclude-standard'), added);
    assert.equal(git('diff', '--cached', '--name-only'), '');
    const diffPath = `${trees}/${tree.id}/diff?view=result`;
    const diff = await read(diffPath);
    const fileSet = [[tracked, 'modified'], [deleted, 'deleted'], [added, 'added']];
    assertDiff(diff, base, fileSet);
    assert.equal(diff.truncated, false);
    assert.notEqual(diff.result_oid, git('rev-parse', 'HEAD^{tree}'));
    assert(diff.files.every(file => !file.binary && file.patch && !file.omitted));
    const patchFor = (result, path) => result.files.find(file => file.path === path).patch;
    assert(patchFor(diff, tracked).includes(`\n-${oldLine}\n+${newLine}\n`));
    assert(patchFor(diff, deleted).includes('\n-Retire the previous dispatch schedule.\n'));
    assert(patchFor(diff, added).includes(`\n+${addedLine}\n`));

    const reviews = root + '/result-reviews';
    const createdReview = await read(reviews, 'POST', { subject_kind: 'worktree', subject_id: tree.id }, 201);
    const review = `${reviews}/${createdReview.id}`;
    const view = () => read(review);
    const revision = number => read(`${review}/revisions/${number}`);
    const load = async (status = 201) => read(`${review}/revisions`, 'POST', { version: (await view()).version }, status);
    const opened = await view();
    assert.equal(opened.subject_kind, 'worktree');
    assert.equal(opened.subject_id, tree.id);
    assert.equal(opened.conversation_id, created.id);
    assert.equal(opened.revisions.length, 1);
    assert.deepEqual(await revision(1), diff);
    const comments = [];
    for (const [path, side, line, quote, body] of [
      [tracked, 'old', 5, oldLine, 'Replace the old Monday schedule.'],
      [tracked, 'new', 5, newLine, 'Move dispatch to Thursday.'],
      // More than three lines from the top: a line added there moves the comment instead of losing it.
      [added, 'new', 5, addedLine, 'What hours can we publish for pickup?'],
    ]) {
      const anchor = { path, side, start: line, end: line };
      const comment = await request(review + '/comments', 'POST', {
        client_key: randomUUID(), revision_id: opened.revisions[0].id, body, anchor,
      }, 201);
      assert.deepEqual(comment.anchor, { v: 1, ...anchor, quote });
      assert.equal(comment.state, 'open');
      comments.push(comment);
    }
    const target = { version: (await view()).version, comment_ids: comments.map(comment => comment.id),
      conversation_id: created.id, chat_agent_id: tree.chat_agent_id };
    const preview = await read(review + '/rounds/preview', 'POST', target);
    assert.deepEqual(preview.blocked, []);
    for (const { body, anchor } of comments) {
      assert(preview.message.includes(`${anchor.path}, ${anchor.side} side`));
      assert(preview.message.includes(body) && preview.message.includes(anchor.quote));
    }
    const round = await request(review + '/rounds', 'POST', { ...target, request_id: randomUUID() }, 201);
    assert(round.turn_id && round.turn_id !== firstTurn.id);
    await finishTurn({ api: read, origin }, null, conversation, round.turn_id);
    const afterReply = await view();
    const replied = afterReply.rounds.find(item => item.id === round.id);
    assert.deepEqual(replied.items.map(item => [item.comment_id, item.outcome]),
      comments.map((comment, index) => [comment.id, ['fixed', 'fixed', 'question'][index]]));
    assert.equal(replied.items[2].reply, question);
    assert(replied.items.slice(0, 2).every(item => item.reply.includes(tracked)));
    const messages = (await read(conversation)).messages.filter(message => message.turn_id === round.turn_id);
    assert(messages.some(message => message.role === 'assistant' && JSON.stringify(message).includes('Updated the dispatch schedule')));
    const revised = await load();
    assert.equal(revised.revision.number, 2);
    const second = await revision(2);
    assertDiff(second, base, fileSet);
    assert.notEqual(second.result_oid, diff.result_oid);
    assert(patchFor(second, tracked).includes(`\n-${oldLine}\n+${fixedLine}\n`));
    assert(patchFor(second, added).includes('\n+Dispatch desk instructions\n'));
    assert.deepEqual(second, await read(diffPath));
    assert.deepEqual(await revision(1), diff);
    for (const [index, state, line, quote] of [[0, 'exact', 5, oldLine], [1, 'changed', 5, fixedLine], [2, 'moved', 6, addedLine]]) {
      const before = comments[index];
      const after = revised.comments.find(comment => comment.id === before.id);
      assert.deepEqual(after.anchor, before.anchor);
      assert.equal(after.anchor_revision_id, opened.revisions[0].id);
      assert.equal(after.position_revision_id, revised.revision.id);
      assert.equal(after.position_state, state);
      assert.deepEqual(after.position, { ...before.anchor, start: line, end: line, quote });
    }

    git('add', '-A');
    git('commit', '-qm', 'Revise dispatch schedule');
    assert.equal(git('rev-parse', 'HEAD^{tree}'), second.result_oid);
    assert.deepEqual(await load(200), { unchanged: true });
    assert.equal((await view()).revisions.length, 2);
    await rename(join(cwd, added), join(cwd, 'pickup.txt'));
    const renamed = await load();
    assert.equal(renamed.revision.number, 3);
    const lost = renamed.comments.find(comment => comment.id === comments[2].id);
    assert.equal(lost.position_revision_id, renamed.revision.id);
    assert.equal(lost.position_state, 'lost');
    assert.deepEqual(lost.position, { reason: 'removed' });
    const renameDiff = await revision(3);
    assertDiff(renameDiff, base, [[tracked, 'modified'], [deleted, 'deleted'], ['pickup.txt', 'added']]);
    await writeFile(join(cwd, 'image.bin'), Buffer.from([0, 255, 1, 2]));
    await writeFile(join(cwd, 'long.txt'), 'oversized line\n'.repeat(20000));
    const latest = await load();
    assert.equal(latest.revision.number, 4);
    const limited = await revision(4);
    assertDiff(limited, base, [[tracked, 'modified'], [deleted, 'deleted'], ['pickup.txt', 'added'],
      ['image.bin', 'added'], ['long.txt', 'added']]);
    for (const [path, omitted, binary] of [['image.bin', 'binary', true], ['long.txt', 'file_limit', false]]) {
      const file = limited.files.find(row => row.path === path);
      assert.deepEqual(file, { path, status: 'added', omitted, binary });
    }
    // Each file says why it has no text; `truncated` means that the total limit left something out.
    assert.equal(limited.truncated, false);
    assert.deepEqual(await read(diffPath), limited);

    let after = 0;
    let hasMore;
    let sawAgentText = false;
    do {
      const page = await read(`${conversation}/events?after=${after}`);
      sawAgentText ||= page.items.some(event => event.turn_id === round.turn_id
        && JSON.stringify(event).includes('Updated the dispatch schedule'));
      hasMore = page.has_more;
      if (hasMore) assert(page.next > after, 'Event pagination did not advance');
      after = page.next;
    } while (hasMore);
    assert(sawAgentText, 'Expected the Agent reply in the public event feed');

    for (const comment of latest.comments) {
      const resolved = await request(`${review}/comments/${comment.id}`, 'PATCH', { version: comment.version, state: 'resolved' });
      assert.equal(resolved.state, 'resolved');
    }
    const filesBefore = await worktreeFiles(cwd);
    const decision = { version: (await view()).version, decision: 'accept', revision_id: latest.revision.id, complete_item: false };
    await read(review + '/decisions', 'POST', decision);
    const accepted = await view();
    assert.equal(accepted.state, 'accepted');
    assert.equal(accepted.accepted_revision_id, latest.revision.id);
    assert(accepted.comments.every(comment => comment.state === 'resolved'));
    assert.deepEqual(await worktreeFiles(cwd), filesBefore);
    assert.deepEqual(await worktreeFiles(source), originalFiles);
    const finalGit = await gitState(source);
    assert.deepEqual(finalGit.index, originalGit.index);
    assert.equal(finalGit.head, originalGit.head);

    const failures = [];
    async function verify(label, check) {
      try { await check(); }
      catch (error) { failures.push(`${label}: ${error.message}`); }
    }
    await verify('Directory privacy in SQLite', () => {
      assert.deepEqual(databasePaths(db, directories), [], 'Absolute directories stored in database columns');
    });
    const stopped = once(runner, 'exit', { signal: AbortSignal.timeout(5000) });
    assert(runner.kill(), 'Could not stop Runner');
    await stopped;
    await wait('Runner offline', async () => (await read(`${root}/nodes/${host.id}`)).state !== 'online', 15000);
    assert.deepEqual(await revision(1), diff);
    assert.deepEqual(await revision(4), limited);
    await verify('Load a new version with the Runner offline', async () => {
      // An accepted review takes no new version, whatever the host does.
      await load(409);
      await read(review + '/decisions', 'POST', { version: (await view()).version, decision: 'reopen' });
      const offline = await load(503);
      assert.equal(offline.error, 'The worktree host is offline. Reconnect it to load a new review version.');
    });
    await verify('Delete the conversation and its review', async () => {
      // The work is protected: the worktree goes first, by the person's own hand, and its branch stays.
      await request(conversation, 'DELETE', undefined, 409);
      await startRunner();
      await wait('Runner back online', async () => (await read(`${root}/nodes/${host.id}`)).state === 'online', 15000);
      git('add', '-A');
      git('commit', '-qm', 'Finish the dispatch changes');
      directories = [source];
      const current = async query => (await request(trees + (query ?? ''))).items.find(item => item.id === tree.id);
      const settled = (label, state) => wait(label, async () => {
        const item = await current();
        assert.notEqual(item.operation?.state, 'failed', `${label}: ${JSON.stringify(item.operation)}`);
        return item.state === state && item;
      }, 30000);
      const change = async (path, method, query, extra = {}) => request(`${trees}/${tree.id}${path}`, method,
        { request_id: randomUUID(), version: (await current(query)).version, confirm: true, ...extra }, 202);
      await change('/recycle', 'POST', `?refresh_head=${tree.id}`);
      const recycled = await settled('worktree to be recycled', 'recycled');
      assert.equal(gitAt(source)('rev-parse', tree.branch), recycled.head_oid);
      assert.deepEqual(await revision(4), limited, 'Old versions stay readable without the worktree');
      const kept = gitAt(source)('worktree', 'list', '--porcelain', '-z').split('\0\0')
        .find(field => field.split('\0').includes(`branch refs/heads/${tree.branch}`)).split('\0')[0].slice('worktree '.length);
      gitAt(source)('worktree', 'remove', '--force', '--force', kept);
      await change('', 'DELETE', undefined, { recheck_only: true });
      await settled('worktree to be removed', 'removed');
      await request(conversation, 'DELETE');
      assert.equal(gitAt(source)('rev-parse', tree.branch), recycled.head_oid);
      await read(review, 'GET', undefined, 404);
      await read(`${review}/revisions/1`, 'GET', undefined, 404);
      assert.equal(Number(db.prepare('SELECT count(*) AS n FROM result_reviews WHERE id = CAST(? AS INTEGER)')
        .get(createdReview.id).n), 0);
    });
    assert.equal(failures.length, 0, failures.join('\n'));
  }, {}, { codexFixture: fixture, serverEnv: { CONVERSATION_WORKTREES: '1' }, timeout: 65000 });
  console.log('PASS result review worktree diff');
}

await preflight();
const temp = await mkdtemp(join(tmpdir(), 'result-review-diff-'));
try {
  const source = await realpath(temp);
  const git = gitAt(source);
  git('init', '-q', '--object-format=sha1');
  await writeFile(join(source, tracked), baseFile);
  await writeFile(join(source, deleted), 'Retire the previous dispatch schedule.\n');
  git('add', tracked, deleted);
  git('commit', '-qm', 'Dispatch base');
  const base = git('rev-parse', 'HEAD');
  assert.match(base, oid);
  await gitState(source);
  if (process.platform !== 'linux') {
    const message = 'SKIP: worktrees need Linux';
    assert.notEqual(process.env.FERRY_REQUIRE_WORKTREES, '1', message);
    console.log(message);
  } else {
    for (const name of ['ferry-server', 'ferry-runner']) await access(builtBinary(name), constants.X_OK);
    await run(source, base);
  }
} finally {
  await rm(temp, { recursive: true, force: true });
}
