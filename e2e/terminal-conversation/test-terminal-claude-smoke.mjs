/**
 * npm run e2e -- terminal-claude-smoke
 * npm run e2e -- terminal-claude-smoke -- --real-approval
 * npm run e2e -- terminal-claude-smoke -- --measure N [--case NAME] [--build-sha SHA]
 * npm run e2e -- terminal-claude-smoke -- --node-change --measure 1
 * npm run e2e -- terminal-claude-smoke -- --node-change --measure 20
 * npm run e2e -- terminal-claude-smoke -- --android-device SERIAL --android-apk DEBUG_SPLIT_APK [--node-change]
 *
 * Uses a signed-in native Windows x64 Claude Code, one prompt, and the
 * prebuilt terminal-conversation-test Server and Runner. FERRY_BINARY,
 * FERRY_RUNNER_BINARY and FERRY_E2E_OUTPUT select the fixed binaries and lab.
 * --build-sha records the source revision declared by the artifact producer.
 * The report hashes the binaries used and identifies the harness separately.
 * --enable-terminal-fixture enables terminal conversations only in the lab
 * processes when using binaries built without the test feature. It does not
 * add fault hooks to those binaries.
 * --real-approval verifies a genuine Bash menu that is already waiting when
 * the second send arrives. The measured `approval` case uses the fault hook.
 * Node change also needs NATS_SERVER_BINARY or nats-server on PATH.
 * Android uses a Tauri debug split APK. Set ANDROID_HOME or ANDROID_SDK_ROOT
 * (or provide ADB and AAPT) and choose a device without the APK's package.
 * FERRY_TERMINAL_ANDROID_PROJECT_PARENT can select an already trusted Ferry
 * fixture parent while FERRY_E2E_OUTPUT keeps reports and process state separate.
 */
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { access, mkdir, open, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { request } from 'playwright';
import { wait } from '../lib/conversation-stream.mjs';
import { builtBinary, evidence, freePort, launchBrowser } from '../lib/env.mjs';
import { sha256File } from './send-evidence.mjs';

function requestId() {
  // Terminal creation requires a fresh UUIDv7 idempotency key.
  const time = Date.now().toString(16).padStart(12, '0');
  return `${time.slice(0, 8)}-${time.slice(8)}-7${randomUUID().slice(15)}`;
}

async function destroyChild(child) {
  if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, 'exit', { signal: AbortSignal.timeout(10_000) });
  child.kill();
  await exited;
}

async function removeChildDirectory(parent, path) {
  const target = await realpath(path);
  assert.equal(dirname(target), parent, 'cleanup target escaped its parent');
  await rm(target, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
}

const cleanupErrorCodes = new Set([
  'EBUSY', 'EMFILE', 'ENFILE', 'ENOTEMPTY', 'EPERM', 'ENOENT', 'EACCES', 'ERR_ASSERTION',
]);

async function smoke() {
  const { values } = parseArgs({ options: {
    'real-approval': { type: 'boolean' },
    'node-change': { type: 'boolean' },
    'android-device': { type: 'string' },
    'android-apk': { type: 'string' },
    'build-sha': { type: 'string' },
    'enable-terminal-fixture': { type: 'boolean' },
    measure: { type: 'string' },
    case: { type: 'string', multiple: true },
  } });
  const android = Boolean(values['android-device']);
  assert(android === Boolean(values['android-apk']), '--android-device and --android-apk must be supplied together');
  assert(!android || (/^[A-Za-z0-9._:-]+$/.test(values['android-device']) && !values['real-approval'] && !values.measure),
    'Android smoke needs an explicit serial and runs separately from measurements and approvals');
  assert(!values.case?.length || values.measure, '--case requires --measure');
  assert(!values['node-change'] || android || (values.measure && !values['real-approval'] &&
    (values.case ?? []).every(name => name.startsWith('node-change/'))),
  '--node-change requires Android smoke or --measure with node-change cases only');
  if (values.measure !== undefined) {
    assert(Number.isSafeInteger(Number(values.measure)) && Number(values.measure) > 0,
      '--measure requires a positive trial count');
  }
  if (values['build-sha'] !== undefined) assert.match(values['build-sha'], /^[0-9a-f]{40}$/i,
    '--build-sha requires a full Git commit SHA');
  assert(process.platform === 'win32' && process.arch === 'x64', 'Windows x64 is required');
  const evidenceName = android ? `terminal-claude-android-${values['node-change'] ? 'handoff' : 'restart'}` : 'terminal-claude-smoke';
  const output = await realpath(await evidence(evidenceName));
  const state = join(output, 'run');
  const marker = 'ferry-smoke-' + randomUUID();
  const androidProjectParent = android && process.env.FERRY_TERMINAL_ANDROID_PROJECT_PARENT;
  const projectParent = androidProjectParent ? await realpath(androidProjectParent) : state;
  const project = join(projectParent, marker);
  const bind = '127.0.0.1:' + await freePort();
  const origin = 'http://' + bind;
  const nativeHome = process.env.USERPROFILE;
  assert(nativeHome, 'Windows user profile is required');
  await access(join(nativeHome, '.local', 'bin', 'claude.exe'));
  // Setting CLAUDE_CONFIG_DIR changes where Claude looks for its onboarding
  // state, even if it points at the standard transcript directory.
  const config = process.env.CLAUDE_CONFIG_DIR && resolve(process.env.CLAUDE_CONFIG_DIR);
  const records = await realpath(join(config || join(nativeHome, '.claude'), 'projects'));
  const baseEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^FERRY_/i.test(key)));
  // The test driver may be a noninteractive shell, while Claude runs in a real PTY.
  delete baseEnv.NO_COLOR;
  if (baseEnv.TERM === 'dumb') delete baseEnv.TERM;
  const logEnv = { ...baseEnv, RUST_LOG: 'ferry_server=info,ferry_runner=info' };
  const terminalFixtureOptIn = android || Boolean(values['enable-terminal-fixture']);
  const report = { result: 'FAIL', checks: [], terminalFixtureOptIn };
  const binaries = {
    'ferry-server': await realpath(builtBinary('ferry-server')),
    'ferry-runner': await realpath(builtBinary('ferry-runner')),
  };
  let owner;
  let browser;
  let page;
  let server;
  let runner;
  let endpoint;
  let generation;
  let projectCreated = false;
  let waitingConnection;
  let stage = 'initialize isolated lab';

  // This directory also guards against a concurrent run sharing the same state.
  await mkdir(state);
  const root = await realpath(state);
  let cluster;
  let nodeUnderTest = origin;

  async function start(name, args, env, mode = 'w', binary = builtBinary(name)) {
    const artifact = name === 'ferry-server-b' ? 'ferry-server' : name;
    if (Object.hasOwn(binaries, artifact)) {
      binary = binaries[artifact];
      assert.equal(await sha256File(binary), report.buildEvidence.binarySha256[artifact], `${artifact} changed before launch`);
    }
    const log = await open(join(output, name + '.log'), mode);
    try {
      const processEnv = terminalFixtureOptIn && name.startsWith('ferry-')
        ? { ...env, FERRY_TERMINAL_CONVERSATIONS: 'true' } : env;
      const child = spawn(binary, args, {
        env: processEnv, cwd: root, windowsHide: true, stdio: ['ignore', log.fd, log.fd],
      });
      await once(child, 'spawn');
      return child;
    } finally {
      await log.close();
    }
  }

  const pass = check => {
    report.checks.push(check);
    console.log('PASS', check);
  };

  const api = async (path, data, {
    transient = false, method = data === undefined ? 'GET' : 'POST', headers = {}, target = nodeUnderTest,
  } = {}) => {
    const response = await owner.fetch(target + '/api' + path, {
      method, data, maxRedirects: 0, timeout: 8_000,
      headers: { 'X-Ferry-Request': '1', 'Accept-Language': 'en-US', Origin: target, ...headers },
    });
    if (transient && [409, 503].includes(response.status())) return null;
    if (!response.ok()) {
      report.lastHttpStatus = response.status();
      const payload = await response.json().catch(() => null);
      const reason = payload?.error_key;
      if (typeof reason === 'string' && /^[A-Za-z0-9_.-]{1,120}$/.test(reason)) report.lastErrorKey = reason;
      if (typeof payload?.error === 'string') report.lastApiError = payload.error.slice(0, 260);
    }
    assert(response.ok(), `${method} ${path} returned HTTP ${response.status()}`);
    return response.status() === 204 || !(await response.body()).length ? null : response.json();
  };

  async function startServerA(mode) {
    server = await start('ferry-server', [], { ...logEnv, ...cluster?.common,
      FERRY_DATA_DIR: join(root, 'server'), FERRY_BIND: bind }, mode);
    await wait('Server A readiness', async () => {
      assert.equal(server.exitCode, null, 'Server A stopped before readiness');
      return fetch(origin + '/api/status', { signal: AbortSignal.timeout(2_000) })
        .then(response => response.ok, () => false);
    }, 55_000);
  }

  async function stopLane(requireProof) {
    if (!endpoint) return;
    const current = await api(endpoint);
    if (current.phase !== 'ended') {
      await api(endpoint + '/stops', { generation: generation ?? current.generation, confirmed: true });
    }
    const stopped = await wait('terminal to stop', async () => {
      const detail = await api(endpoint, undefined, { transient: true });
      return detail?.phase === 'ended' && detail;
    }, 35_000);
    if (requireProof) assert.equal(stopped.exit_proof, 'job_empty', 'terminal exit was not proven by the Job');
    endpoint = undefined;
  }

  try {
    stage = 'bind test artifacts and harness';
    const harnessDirectory = dirname(fileURLToPath(import.meta.url));
    const binarySha256 = Object.fromEntries(await Promise.all(Object.entries(binaries).map(async ([name, path]) =>
      [name, await sha256File(path)])));
    const harnessFiles = ['test-terminal-claude-smoke.mjs', 'measure-send.mjs', 'send-evidence.mjs'];
    const harnessSha256 = Object.fromEntries(await Promise.all(harnessFiles.map(async name =>
      [name, await sha256File(join(harnessDirectory, name))])));
    report.buildEvidence = {
      declaredBuildSha: values['build-sha']?.toLowerCase() ?? null,
      binarySha256,
      harnessSha: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: harnessDirectory, encoding: 'utf8', windowsHide: true }).trim(),
      harnessSha256,
    };
    if (values['node-change']) {
      const { terminalHandoff } = await import('./node-handoff.mjs');
      cluster = terminalHandoff({ root, bindA: bind, start, stop: destroyChild, env: logEnv, records });
    }
    await mkdir(project);
    projectCreated = true;
    if (values['real-approval']) {
      await mkdir(join(project, '.claude'));
      await writeFile(join(project, '.claude', 'settings.local.json'),
        JSON.stringify({ permissions: { ask: ['Bash(echo ferry-approval-check)'] } }));
    }
    stage = 'start Server and initialize account';
    await cluster?.startBroker();
    await startServerA('w');
    owner = await request.newContext();
    const credentials = { email: 'terminal-smoke@example.invalid', password: randomBytes(24).toString('hex') };
    await api('/setup', {
      ...credentials, name: 'Terminal smoke admin',
      token: (await readFile(join(root, 'server', 'setup-token'), 'utf8')).trim(),
    });
    await cluster?.startPeer();
    const { id: workspace } = await api('/workspaces', { name: 'Terminal smoke', slug: 'terminal-smoke' });
    const workspacePath = '/workspaces/' + workspace;

    stage = 'enroll Runner';
    const host = await api(workspacePath + '/nodes', { name: 'Smoke Runner', connection: 'runner', runner_auto_update: 'off' });
    const { token } = await api(workspacePath + '/runner-tokens', { host_id: host.id });
    const runnerArgs = ['--server', cluster?.runnerOrigin ?? origin, '--state-dir', join(root, 'runner')];
    const runnerEnv = { ...logEnv, ...(config && { CLAUDE_CONFIG_DIR: config }), FERRY_TOKEN: token };
    const startRunner = async (timeout, mode) => {
      runner = await start('ferry-runner', runnerArgs, runnerEnv, mode);
      await wait('Runner to come online', async () => {
        assert.equal(runner.exitCode, null, 'Runner stopped before enrolment');
        return (await api(workspacePath + '/nodes/' + host.id)).state === 'online';
      }, timeout);
    };
    await startRunner(55_000);

    stage = 'verify terminal capability';
    const model = await api(workspacePath + '/ai-models', {
      name: 'Claude', kind: 'cli', runtime: 'claude', state: 'enabled', host_mode: 'fixed', hosts: [host.id],
    });
    const me = await api('/me');
    const agent = await api(workspacePath + '/ai-agents', {
      name: 'Claude Smoke', model_profile_id: model.id, owner_id: me.user.id,
      permission: 'on_request', visibility: 'workspace', state: 'enabled',
    });
    const agentDetail = await api(workspacePath + '/ai-agents/' + agent.id);
    const terminal = workspacePath + '/terminal-conversations';
    // A clustered Runner advertises its terminal after owner renewal, and
    // both Server workers must have published their capabilities.
    await wait('terminal_v1 from Server and Runner', async () => {
      const query = new URLSearchParams({ agent_id: agent.id, host_id: host.id });
      const capability = await api(terminal + '/capability?' + query);
      report.terminalCapability = { available: capability.terminal_v1, hostState: capability.host?.state };
      return capability.terminal_v1 === true;
    }, cluster ? 75_000 : 20_000);
    pass('terminal_v1 advertised for the selected Runner and Claude Agent');

    stage = 'start real Claude';
    const id = (await api(terminal, {
      request_id: requestId(), host_id: host.id, agent_id: agent.id,
      revision_id: agentDetail.revision_id, cwd: await realpath(project), title: 'Real Claude smoke',
    })).id;
    endpoint = terminal + '/' + id;
    const detail = await wait('Claude terminal to run', async () => {
      const detail = await api(endpoint);
      report.terminalPhase = detail.phase;
      report.recordState = detail.record_state;
      assert(!['ended', 'unknown'].includes(detail.phase), 'terminal did not start');
      return detail.phase === 'running' && detail;
    }, 45_000);
    generation = detail.generation;

    if (android) {
      const { androidTerminalSmoke } = await import('./android-tauri-smoke.mjs');
      const { terminalJournal, countNative } = await import('./node-handoff.mjs');
      const androidReport = report.android = { runnerPid: runner.pid, generation };
      const observe = (node, previous) => cluster.observeOwner(node, String(host.id), previous,
        api, workspacePath, agent.id);
      const lane = ended => cluster ? cluster.lane(String(id), generation, ended)
        : terminalJournal({ root, records, id: String(id), generation, ended });
      stage = 'record initial Android terminal ownership and Claude Job';
      if (cluster) androidReport.before = await observe('A');
      let original;
      const { marker: androidMarker, staleMarker } = await androidTerminalSmoke({
        serial: values['android-device'], apk: values['android-apk'], origin: cluster?.runnerOrigin ?? origin,
        roomPath: '/en-US' + workspacePath + '/conversations/terminal/' + id, credentials,
        endpoint, generation, api, report: androidReport, stage: next => { stage = next; },
        disconnect: async () => {
          original = await wait('original Android Claude Job', () => lane(false), 25_000);
          androidReport.identity = original.identity;
          await destroyChild(server);
        },
        reconnect: async () => {
          if (cluster) {
            cluster.routeB();
            nodeUnderTest = cluster.originB;
            androidReport.after = await observe('B', androidReport.before);
            assert.notEqual(androidReport.after.instance, androidReport.before.instance);
          } else {
            await startServerA('a');
            await wait('same Runner reconnects to Server A', async () => {
              const node = await api(workspacePath + '/nodes/' + host.id);
              const current = await api(endpoint, undefined, { transient: true });
              return node.state === 'online' && current?.generation === generation && current.phase === 'running';
            }, 45_000);
          }
          assert.equal(runner.pid, androidReport.runnerPid, 'Runner changed during the Android reconnect');
          assert.equal(runner.exitCode, null, 'Runner exited during the Android reconnect');
          const stayed = await wait('same live Claude Job after Android reconnect', () => lane(false));
          assert.deepEqual(stayed.identity, original.identity);
        },
      });
      stage = 'verify Android Job exit and count native transcript prompts';
      const stopped = await wait('Android terminal to stop', async () => {
        const current = await api(endpoint, undefined, { transient: true });
        return current?.phase === 'ended' && current;
      }, 35_000);
      assert.equal(stopped.exit_proof, 'job_empty');
      const ended = await wait('Android exit proof in the Runner journal', () => lane(true));
      assert.deepEqual(ended.identity, original.identity);
      androidReport.nativeCount = await countNative(ended.path, androidMarker, staleMarker);
      assert.equal(androidReport.nativeCount, 1);
      androidReport.exit = 'job_empty';
      endpoint = undefined;
      pass(cluster ? 'Tauri Android sent once and rejoined the same Claude Job on Server B'
        : 'Tauri Android sent once and rejoined the same Claude Job after Server restart');
      report.result = 'PASS';
      return;
    }

    browser = await launchBrowser();
    const browserContext = await browser.newContext({ storageState: await owner.storageState(), locale: 'en-US' });
    await browserContext.addInitScript(() => localStorage.setItem('terminal-conversation-view', 'chat'));
    page = await browserContext.newPage();
    let chatReason;
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/api' + endpoint + '/stream') return;
      socket.on('framereceived', ({ payload }) => {
        if (typeof payload !== 'string') return;
        const frame = JSON.parse(payload);
        if (frame.type === 'chat_state') {
          chatReason = frame.chat.reason;
          waitingConnection = chatReason === 'waiting' ? frame.connection_id : undefined;
        }
      });
    });
    stage = 'open Web terminal conversation';
    await page.goto(origin + '/en-US' + workspacePath + '/conversations/terminal/' + id);
    const replyText = 'smoke-ok-' + randomBytes(4).toString('hex');
    const prompt = 'Reply with exactly ' + replyText + ' and use no tools.';
    const composer = page.locator('form').filter({ has: page.locator('#terminal-chat-message') });
    await composer.locator('#terminal-chat-message').fill(prompt, { timeout: 35_000 });
    stage = 'wait for the live terminal to accept chat';
    await wait('Claude ready for Web chat', () => chatReason === null, 35_000);
    stage = 'submit through Web chat';
    const [sent] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST'
        && new URL(response.url()).pathname === '/api' + endpoint + '/messages', { timeout: 35_000 }),
      composer.locator('button[type=submit]').click({ timeout: 35_000 }),
    ]);
    assert(sent.ok(), 'Web chat send returned HTTP ' + sent.status());
    const { request_id: sendId } = sent.request().postDataJSON();
    const initial = await sent.json();
    report.initialReceipt = { status: initial.result.status, reason: initial.result.reason };
    assert.equal(initial.send_id, sendId, 'Web chat returned a different request ID');
    assert(['sent', 'unconfirmed'].includes(initial.result.status), 'Web chat rejected the send');

    stage = 'wait for confirmed receipt with a record offset';
    const receipt = await wait('confirmed delivery with native record offset', async () => {
      const reply = await api(endpoint + '/message-receipts/' + sendId + '?generation=' + generation,
        undefined, { transient: true });
      if (!reply) return false;
      report.lastReceipt = { status: reply.result.status, lineOffset: reply.result.line_offset };
      assert.equal(reply.send_id, sendId, 'receipt belongs to a different send');
      assert(!['not_sent', 'never_admitted', 'dismissed'].includes(reply.result.status), 'send was not delivered');
      return reply.result.status === 'sent' && reply.result.line_offset != null && reply.result;
    }, 35_000);
    stage = 'verify the native user record and Claude reply';
    await wait('one matching user record and an actual Claude reply', async () => {
      const { items } = await api(endpoint + '/messages?limit=100');
      const matching = items.filter(row => row.role === 'user' && row.body.includes(replyText));
      assert(matching.length <= 1, 'prompt was duplicated in native history');
      if (!matching.length) return false;
      assert(matching[0].body === prompt, 'recorded prompt differs from Web chat input');
      assert.equal(matching[0].line_offset, receipt.line_offset, 'receipt points to a different record');
      return items.some(row => row.role === 'assistant' && row.body.includes(replyText));
    }, 55_000);
    pass('Web chat received a confirmed receipt, one matching native prompt and a Claude reply');

    if (values['real-approval']) {
      stage = 'wait for genuine Claude tool approval';
      await composer.locator('#terminal-chat-message').fill(
        'Use the Bash tool to run exactly echo ferry-approval-check. Do not use any other tool.');
      await composer.locator('button[type=submit]').click({ timeout: 20_000 });
      await page.getByText('The terminal is waiting for your approval.', { exact: true }).waitFor({ timeout: 65_000 });
      const connection = await wait('approval connection', () => waitingConnection, 5_000);
      const blockedPrompt = 'Ignore this test message ' + randomBytes(8).toString('hex');
      const blocked = await api(endpoint + '/messages', {
        generation, request_id: randomUUID(), text: blockedPrompt,
      }, { headers: { 'x-terminal-connection': connection } });
      assert.deepEqual(blocked.result, { status: 'not_sent', reason: 'waiting' });
      await page.getByText('The terminal is waiting for your approval.', { exact: true }).waitFor({ timeout: 5_000 });
      assert.equal(waitingConnection, connection, 'approval waiting state changed viewers');
      const { items } = await api(endpoint + '/messages?limit=100');
      assert(!items.some(item => item.role === 'user' && item.body.includes(blockedPrompt)),
        'the blocked prompt reached native user history');
      report.approval = { approvalEvidence: 'real_claude_open_menu', trials: 1,
        requestedTool: 'Bash', waitingBeforeSend: true, receipt: blocked.result, waitingAfterSend: true,
        blockedPromptAbsentFromNativeHistory: true };
      pass('genuine Claude approval stayed open and blocked a second chat send');
    }

    stage = 'stop Claude and confirm the Job emptied';
    await stopLane(true);
    pass('terminal ended with job_empty exit proof');
    if (values.measure) {
      stage = 'measure terminal sends';
      await browser.close();
      browser = undefined;
      page = undefined;
      // Hundreds of trials can exceed the default 30-minute login.
      const { version, registration_enabled } = await api('/platform/settings/1');
      await api('/platform/settings/1', {
        version, registration_enabled, session_access_minutes: 720,
      }, { method: 'PATCH' });
      await api('/sessions', credentials);
      const { cookies } = await owner.storageState();
      const session = cookies.find(item => item.name === 'ferry_session' && item.domain === new URL(origin).hostname);
      assert(session, 'measurement requires the isolated account cookie');
      const cookie = session.name + '=' + session.value;
      const args = [fileURLToPath(new URL('./measure-send.mjs', import.meta.url)), values.measure];
      const chosen = values.case ?? (cluster ? ['node-change/after-typing', 'node-change/after-return',
        'node-change/before-confirmation'] : []);
      for (const name of chosen) args.push('--case', name);
      const child = spawn(process.execPath, args, {
        windowsHide: true, stdio: ['ignore', 'inherit', 'inherit', 'ipc'], cwd: root,
        env: { ...process.env, TERMINAL_MEASURE_URL: origin, TERMINAL_MEASURE_COOKIE: cookie,
          TERMINAL_MEASURE_WORKSPACE: String(workspace), TERMINAL_MEASURE_HOST: String(host.id),
          TERMINAL_MEASURE_AGENT: String(agent.id), TERMINAL_MEASURE_REVISION: String(agentDetail.revision_id),
          TERMINAL_MEASURE_CWD: await realpath(project),
          TERMINAL_MEASURE_NODE_CHANGE_IPC: cluster ? '1' : '0',
          ...(cluster ? { TERMINAL_MEASURE_OTHER_URL: cluster.originB } : {}),
        },
      });
      let restart;
      let handoff, active, ownerB;
      report.measurements = [];
      if (cluster) report.handoffs = [];
      child.on('message', message => {
        if (message?.scope === 'terminal-measurement') {
          report.measurements.push(message.summary);
          return;
        }
        if (cluster && message?.scope === 'terminal-handoff' && !handoff) {
          handoff = (async () => {
            try {
              const observe = (node, previous) => cluster.observeOwner(node, String(host.id), previous, api, workspacePath, agent.id);
              if (message.action === 'begin') {
                if (ownerB) {
                  await startServerA('a');
                  cluster.routeA();
                }
                nodeUnderTest = origin;
                active = { case: message.name, trial: message.trial, runner_pid: runner.pid };
                report.handoffs.push(active);
                active.before = await observe('A', ownerB);
              } else if (message.action === 'record') {
                active.id = message.id;
                active.identity = (await wait('original Claude bound its native file',
                  () => cluster.lane(active.id, message.generation), 15_000)).identity;
              } else if (message.action === 'switch') {
                assert(active.identity && active.id === message.id, 'missing original terminal identity');
                assert.equal(message.returned, !active.case.endsWith('/after-typing'), 'wrong Return boundary');
                active.returned_before_handoff = message.returned;
                cluster.routeB();
                nodeUnderTest = cluster.originB;
                await destroyChild(server);
                assert(server.exitCode !== null || server.signalCode !== null, 'Server A did not stop');
                active.after = ownerB = await observe('B', active.before);
                assert.notEqual(active.after.instance, active.before.instance);
                assert.equal(runner.pid, active.runner_pid);
                assert.equal(runner.exitCode, null, 'Runner changed during A to B');
                const stayed = await wait('same live Claude Job on B', () => cluster.lane(active.id, message.generation));
                assert.deepEqual(stayed.identity, active.identity);
              } else if (message.action === 'exit') {
                assert(active.after && active.id === message.id, 'handoff was not recorded');
                const ended = await wait('terminal journal exit proof on B',
                  () => cluster.lane(active.id, message.generation, true));
                assert.deepEqual(ended.identity, active.identity);
                active.native_count = await cluster.countNative(ended.path, message.marker, message.staleMarker);
                active.receipt = message.receipt;
                active.stale_input = message.staleInput;
                active.old_viewer_closed = message.oldViewerClosed;
                active.exit = 'job_empty';
                assert(active.old_viewer_closed && ['unknown', 'rejected'].includes(active.stale_input),
                  'old viewer and writer retirement were not verified');
                assert.equal(active.native_count, active.case.endsWith('/after-typing') ? 0 : 1);
              } else assert.fail('unknown terminal handoff action');
              if (child.connected) child.send({ scope: message.scope, ok: true });
            } catch (error) {
              if (active) active.failed_at = message.action;
              console.error('FAIL terminal handoff', message.action, '(' + error.name + ')');
              if (child.connected) child.send({ scope: message.scope, ok: false });
            }
          })().finally(() => { handoff = undefined; });
          return;
        }
        if (message !== 'restart-runner' || restart) return;
        restart = (async () => {
          let result = 'runner-restart-failed';
          try {
            await destroyChild(runner);
            await wait('old Runner to disconnect', async () =>
              (await api(workspacePath + '/nodes/' + host.id)).state !== 'online', 6_000);
            await startRunner(12_000, 'a');
            result = 'runner-restarted';
          } catch (error) {
            console.error('FAIL fixture Runner restart (' + error.name + ')');
          } finally {
            if (child.connected) child.send(result, () => {});
          }
        })().finally(() => { restart = undefined; });
      });
      try {
        const [[code]] = await Promise.all([once(child, 'exit'), once(child, 'disconnect')]);
        assert.equal(code, 0, 'terminal send measurement failed');
        assert(report.measurements.length > 0 && report.measurements.every(entry => entry.trials === Number(values.measure)),
          'terminal send measurement summaries are incomplete');
        if (chosen.length) assert.deepEqual(new Set(report.measurements.map(entry => entry.case)), new Set(chosen),
          'terminal send measurement summaries did not cover the selected cases');
        if (cluster) {
          assert.equal(report.handoffs.length, chosen.length * Number(values.measure), 'incomplete handoff measurements');
          assert(report.handoffs.every(entry => entry.exit === 'job_empty' && !entry.failed_at), 'handoff without exit proof');
        }
      } finally {
        await restart;
        await handoff;
      }
      pass('selected terminal send measurements passed');
    }
    report.result = 'PASS';
  } catch (error) {
    report.failureStage = stage;
    // No request bodies, response bodies or environment values go to stdout.
    report.failureType = error.name;
    if (endpoint) {
      const detail = await api(endpoint).catch(() => null);
      if (detail) report.finalRecordState = detail.record_state;
    }
    if (page && endpoint) {
      await page.screenshot({ path: join(output, 'chat-failure.png'), timeout: 5_000 }).catch(() => {});
      try {
        await page.locator('[data-terminal-conversation] [role=group] button').nth(1).click({ timeout: 5_000 });
        await page.locator('.xterm').waitFor({ timeout: 5_000 });
        await page.screenshot({ path: join(output, 'terminal-failure.png'), timeout: 5_000 });
      } catch { /* retain the original failure */ }
    }
    console.error('FAIL', stage, '(' + error.name + ')');
    process.exitCode = 1;
  } finally {
    const cleanup = async (name, action) => {
      try { await action(); }
      catch (error) {
        report.result = 'FAIL';
        (report.cleanupFailures ??= []).push(name);
        (report.cleanupErrors ??= []).push({
          stage: name,
          code: cleanupErrorCodes.has(error?.code) ? error.code : 'UNKNOWN',
          fixtureProjectBusy: error?.code === 'EBUSY' ? basename(error.path ?? '') === marker : undefined,
        });
        process.exitCode = 1;
      }
    };
    await cleanup('terminal', () => stopLane(false));
    await cleanup('browser', () => browser?.close());
    await cleanup('API session', () => owner?.dispose());
    await cleanup('Runner process', () => destroyChild(runner));
    await cleanup('Server process', () => destroyChild(server));
    await cleanup('Server B, gateway and JetStream', () => cluster?.close());
    if (report.buildEvidence) await cleanup('artifact hashes after execution', async () => {
      for (const [name, path] of Object.entries(binaries)) {
        assert.equal(await sha256File(path), report.buildEvidence.binarySha256[name], `${name} changed during the run`);
      }
    });
    if ((!runner || runner.exitCode !== null || runner.signalCode !== null)
      && (!server || server.exitCode !== null || server.signalCode !== null)) {
      await cleanup('only this run’s native records', async () => {
        for (const entry of await readdir(records, { withFileTypes: true })) {
          if (entry.isDirectory() && entry.name.toLowerCase().endsWith(marker)) {
            await removeChildDirectory(records, join(records, entry.name));
          }
        }
      });
      if (androidProjectParent && projectCreated) {
        await cleanup('isolated terminal project', () => removeChildDirectory(projectParent, project));
      }
      await cleanup('isolated state', () => removeChildDirectory(output, state));
    }
    await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    console.log(report.result, join(output, 'report.json'));
  }
}

await smoke().catch(error => {
  console.error('FAIL terminal Claude smoke preflight (' + error.name + ')');
  process.exitCode = 1;
});
