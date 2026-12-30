import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { readFile, readdir, realpath } from 'node:fs/promises';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { chromium } from 'playwright';
import { wait } from '../lib/conversation-stream.mjs';

const exec = promisify(execFile);
const config = JSON.parse(await readFile(new URL('../../desktop/tauri.conf.json', import.meta.url), 'utf8'));
const actions = page => page.getByRole('button', { name: 'Conversation actions', exact: true });
const offlineNotice = 'Offline. Showing the last available data while reconnecting.';
const chatReasons = new Set(['unsupported', 'unknown', 'waiting', 'busy', 'draft', 'occupied', 'alternate',
  'pending', 'stopped', 'slash', 'invalid_text', 'echo', 'limit']);
const receiptStatuses = new Set(['sending', 'sent', 'not_sent', 'unconfirmed', 'never_admitted', 'dismissed']);
const inputStatuses = new Set(['applied', 'rejected', 'unknown']);
const safeReason = reason => reason === null || chatReasons.has(reason) ? reason : undefined;
const receiptEvidence = ({ status, reason }) => ({
  status: receiptStatuses.has(status) ? status : undefined, reason: safeReason(reason),
});

export async function androidTerminalSmoke({ serial, apk, origin, roomPath, endpoint, credentials, generation,
  api, disconnect, reconnect, report, stage }) {
  stage('preflight the selected Android device and debug APK');
  const hostOrigin = new URL(origin);
  assert(hostOrigin.protocol === 'http:' && hostOrigin.hostname === '127.0.0.1' && hostOrigin.port,
    'Android smoke only runs against the isolated loopback fixture');
  const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
  const adbPath = process.env.ADB || (sdk ? join(sdk, 'platform-tools', 'adb.exe') : 'adb');
  const adb = async (...args) => (await exec(adbPath, ['-s', serial, ...args], {
    windowsHide: true, timeout: 60_000,
  })).stdout.trim();
  assert.equal(await adb('get-state'), 'device');
  const apkPath = await realpath(apk);
  const buildTools = sdk ? (await readdir(join(sdk, 'build-tools')))
    .filter(version => /^\d+(?:\.\d+)+$/.test(version)).sort((a, b) => b.localeCompare(a, 'en', { numeric: true })) : [];
  const aapt = process.env.AAPT || (buildTools.length ? join(sdk, 'build-tools', buildTools[0], 'aapt.exe') : 'aapt');
  const { stdout: apkInfo } = await exec(aapt, ['dump', 'badging', apkPath], { windowsHide: true, timeout: 15_000 });
  const packageId = /^package: name='([^']+)'/m.exec(apkInfo)?.[1];
  assert([config.identifier, `${config.identifier}.acceptance`].includes(packageId), 'APK is not a Ferry Tauri acceptance package');
  assert.match(apkInfo, /^application-debuggable\s*$/m, 'The acceptance APK must be debuggable');
  const activity = /^launchable-activity: name='([^']+)'/m.exec(apkInfo)?.[1];
  assert([`${config.identifier}.MainActivity`, `${packageId}.MainActivity`].includes(activity), 'Expected the Ferry launcher activity');
  const installedPackages = await adb('shell', 'pm', 'list', 'packages', packageId);
  assert(!installedPackages.split(/\r?\n/).includes(`package:${packageId}`),
    'The selected device already has this Ferry package installed');
  const deviceAbis = (await adb('shell', 'getprop', 'ro.product.cpu.abilist')).split(',');
  const apkAbis = /^native-code: (.*)$/m.exec(apkInfo)?.[1].match(/[^'\s]+/g) ?? [];
  assert(apkAbis.length === 1 && deviceAbis.includes(apkAbis[0]), 'Supply a debug split APK for the selected device ABI');
  const emulated = await adb('shell', 'getprop', 'ro.kernel.qemu') === '1';
  assert(emulated || !serial.startsWith('emulator-'), 'The Android emulator could not be identified');
  // The stock emulator maps 10.0.2.2 to the host loopback. Keep app traffic
  // independent of the ADB transport used to observe its WebView.
  const appOrigin = new URL(hostOrigin);
  if (emulated) appOrigin.hostname = '10.0.2.2';
  Object.assign(report, { device: emulated ? 'emulator' : 'physical',
    transport: emulated ? 'emulator-host-loopback' : 'adb-reverse', abi: apkAbis[0], packageId,
    apkSha256: createHash('sha256').update(await readFile(apkPath)).digest('hex'),
    apkVersion: /\bversionName='([^']+)'/.exec(apkInfo)?.[1] });

  const reverse = `tcp:${hostOrigin.port}`;
  let reversed = false, installed = false, forward, browser, page, failure, appSocket;
  const streamPath = '/api' + endpoint + '/stream';
  const sockets = [];
  const posts = [];
  const marker = randomUUID();
  const staleMarker = randomUUID();
  try {
    stage('install the Ferry Android fixture APK');
    if (!emulated) {
      await adb('reverse', '--no-rebind', reverse, reverse);
      reversed = true;
    }
    await adb('install', '-R', apkPath);
    installed = true;
    stage('start the Ferry Android launcher activity');
    await adb('shell', 'am', 'start', '-W', '-n', `${packageId}/${activity}`);
    const pid = await wait('Ferry Android PID', async () => {
      const result = await adb('shell', 'pidof', packageId).catch(() => '');
      return /^\d+$/.test(result) && result;
    });
    stage('connect to the isolated Android WebView');
    const port = await adb('forward', 'tcp:0', `localabstract:webview_devtools_remote_${pid}`);
    assert(/^\d+$/.test(port), 'ADB did not allocate a CDP port');
    forward = `tcp:${port}`;
    browser = await wait('debug Ferry WebView', () => chromium.connectOverCDP(`http://127.0.0.1:${port}`,
      { noDefaults: true, timeout: 1500 }).catch(() => null));
    const pages = await wait('Ferry WebView page', () => {
      const candidates = browser.contexts().flatMap(context => context.pages());
      return candidates.length > 0 && candidates;
    });
    assert.equal(pages.length, 1, 'Expected one Ferry Android WebView page');
    [page] = pages;
    stage('select the fixture Server through the Android launcher');
    await page.waitForFunction(() => document.getElementById('url')?.placeholder === 'https://');
    const address = page.locator('#url');
    assert.equal(await address.inputValue(), '', 'Installed fixture should not have a saved server');
    await address.fill(appOrigin.origin);
    await page.locator('#open').click();
    await page.waitForURL(url => url.origin === appOrigin.origin, { timeout: 45_000 });
    stage('log in through the Android WebView');
    const login = page.locator('form').filter({ has: page.locator('input[autocomplete=current-password]') });
    await login.locator('input[name=email]').fill(credentials.email);
    await login.locator('input[name=password]').fill(credentials.password);
    const [signedIn] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST' && new URL(response.url()).pathname === '/api/sessions'),
      login.locator('button[type=submit]').click(),
    ]);
    assert(signedIn.ok(), 'Android login failed');

    stage('open the real Android terminal view and wait for its subscription');
    // Retain the actual application socket only so we can test rejection of a
    // retired writer epoch on the replacement connection, without substituting a viewer.
    await page.addInitScript(path => {
      const NativeSocket = window.WebSocket;
      window.WebSocket = class extends NativeSocket {
        constructor(...args) {
          super(...args);
          if (new URL(this.url).pathname === path &&
            (!window.ferrySmokeSocket || window.ferrySmokeSocket.readyState >= NativeSocket.CLOSING)) {
            window.ferrySmokeSocket = this;
          }
        }
      };
    }, streamPath);
    page.on('request', request => {
      if (request.method() === 'POST' && new URL(request.url()).pathname === '/api' + endpoint + '/messages') posts.push(request);
    });
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== streamPath) return;
      const state = { closed: false, epoch: null, writerUpdates: 0, acquires: 0, inputCount: 0, inputs: new Map() };
      sockets.push(state);
      socket.on('close', () => { state.closed = true; });
      socket.on('framesent', ({ payload }) => {
        if (typeof payload !== 'string') return;
        const frame = JSON.parse(payload);
        if (frame.type === 'ack') state.ack = frame.seq;
        if (frame.type === 'acquire') state.acquires++;
        if (frame.type === 'input') {
          state.inputCount++;
          state.inputs.set(`${frame.epoch}:${frame.seq}`, null);
        }
      });
      socket.on('framereceived', ({ payload }) => {
        if (typeof payload !== 'string') return;
        const frame = JSON.parse(payload);
        if (frame.type === 'chat_state') {
          state.reason = safeReason(frame.chat.reason);
          state.connection = frame.connection_id;
          if (state === appSocket) report.lastChatReason = state.reason;
        }
        if (frame.type === 'writer_state') {
          state.epoch = frame.epoch;
          state.occupied = frame.occupied;
          state.writerUpdates++;
        }
        if (frame.type === 'snapshot' && frame.part === frame.parts - 1 || frame.type === 'output' || frame.type === 'resize') {
          state.output = frame.seq;
          state.outputAt = Date.now();
        }
        if (frame.type === 'input_result') {
          const key = `${frame.epoch}:${frame.seq}`;
          if (state.inputs.has(key)) state.inputs.set(key, inputStatuses.has(frame.status) ? frame.status : null);
        }
      });
    });
    await page.goto(appOrigin.origin + roomPath, { waitUntil: 'domcontentloaded' });
    const view = page.locator('[data-terminal-conversation]');
    await view.getByRole('button', { name: 'Terminal', exact: true }).click();
    const first = await wait('Android terminal subscription', () => sockets.at(-1)?.connection && sockets.at(-1), 45_000)
      .catch(async error => {
        report.initialSubscription = {
          sockets: sockets.length,
          terminalVisible: await view.locator('.xterm').isVisible(),
          offlineNotice: await view.getByText(offlineNotice, { exact: true }).first().isVisible(),
        };
        throw error;
      });
    appSocket = first;
    report.lastChatReason = first.reason;
    await view.locator('.xterm').waitFor();
    stage('connect the fixture writer for the Android read-only check');
    // Hold the writer in a second subscriber so typing in the App cannot
    // acquire control implicitly while we exercise its view-only UI.
    await page.evaluate(({ path, generation }) => {
      const url = new URL(path, location.href);
      url.protocol = 'ws:';
      const socket = window.ferrySmokeWriter = new WebSocket(url);
      const send = (type, body = {}) => socket.send(JSON.stringify({ type, generation, ...body }));
      let acknowledged = false, acquiring = false, releasing = false, epoch = null;
      const acquire = () => {
        if (!acknowledged || acquiring || epoch !== null) return;
        acquiring = true;
        send('acquire');
      };
      const keep = setInterval(() => {
        if (socket.readyState !== WebSocket.OPEN || releasing) return;
        if (epoch === null) acquire();
        else send('renew', { epoch });
      }, 750);
      socket.onclose = () => clearInterval(keep);
      window.ferrySmokeRelease = () => {
        releasing = true;
        send('release', { epoch });
      };
      socket.onopen = () => send('subscribe', { after: null });
      socket.onmessage = ({ data }) => {
        const frame = JSON.parse(data);
        if (frame.type === 'writer_state') {
          epoch = frame.epoch;
          acquiring = false;
        }
        if (frame.type === 'snapshot' && frame.part === frame.parts - 1 || frame.type === 'output' || frame.type === 'resize') {
          send('ack', { seq: frame.seq });
          acknowledged = true;
          if (!releasing) acquire();
        }
      };
    }, { path: streamPath, generation });
    let holder;
    try {
      holder = await wait('separate terminal writer', () => {
        const latest = sockets.at(-1);
        return latest !== first && latest.epoch != null && latest;
      });
      stage('type in Android while the fixture writer holds control');
      await wait('Android viewer sees the other writer', () => first.occupied === true);
      await view.locator('.xterm-helper-textarea').focus();
      await page.keyboard.type('read-only');
      stage('release the fixture writer and observe Android become writable');
      await page.evaluate(() => window.ferrySmokeRelease());
      await wait('separate writer released and Android can take control', () =>
        !first.closed && holder.epoch === null && first.occupied === false);
    } finally {
      await page.evaluate(() => window.ferrySmokeWriter.close());
    }
    await wait('the released fixture writer connection closed', () => holder.closed);
    assert.equal(first.inputCount, 0, 'A viewer typed into Claude while another connection held the writer');
    report.readOnlyInputCount = first.inputCount;
    const activeView = () => sockets.findLast(socket => socket !== holder && !socket.closed && socket.connection);
    const selectAction = async label => {
      const trigger = actions(page);
      if (await trigger.getAttribute('aria-expanded') !== 'true') await trigger.click({ timeout: 5000 });
      try {
        await page.getByRole('menuitem', { name: label, exact: true }).click({ timeout: 5000 });
      } catch (error) {
        report.menuFailure = {
          action: label,
          expanded: await trigger.getAttribute('aria-expanded'),
          takeVisible: await page.getByRole('menuitem', { name: 'Take control', exact: true }).isVisible(),
          releaseVisible: await page.getByRole('menuitem', { name: 'Release control', exact: true }).isVisible(),
          viewerClosed: first.closed,
          viewerOwnsWriter: first.epoch != null,
          viewerCount: sockets.length,
        };
        throw error;
      }
      await wait('Android actions menu closed', async () => await trigger.getAttribute('aria-expanded') === 'false', 5000);
    };
    const control = async (label, state, expected) => {
      if (!expected) {
        await selectAction(label);
        await wait(label, () => state.epoch === null);
        return null;
      }
      for (let attempt = 0; state.epoch === null && attempt < 3; attempt++) {
        const before = state.acquires;
        try {
          // The Runner grants a lease only to a viewer caught up to its last
          // frame. An explicit null grant can race a forced redraw.
          await wait('Android caught up to terminal output', () => !state.closed && !state.occupied &&
            state.ack !== undefined && state.ack === state.output && Date.now() - state.outputAt >= 150, 30_000);
          const beforeUpdate = state.writerUpdates;
          await selectAction(label);
          await wait('Android writer reply from the actions menu', () =>
            !state.closed && state.acquires > before && state.writerUpdates > beforeUpdate);
        } catch (error) {
          report.writerGrantFailure = { viewerClosed: state.closed, occupied: state.occupied === true,
            caughtUp: state.ack !== undefined && state.ack === state.output,
            acquireSent: state.acquires > before, writerUpdates: state.writerUpdates };
          throw error;
        }
      }
      assert.notEqual(state.epoch, null, 'Android terminal writer request was denied');
      return state.epoch;
    };
    const pressTerminalKey = async (state, epoch) => {
      const textarea = view.locator('.xterm-helper-textarea');
      const previous = new Set(state.inputs.keys());
      try {
        // End sends a cursor movement without submitting or backgrounding the Claude session.
        await textarea.press('End');
        await wait('Android writer input reached Claude', () =>
          [...state.inputs].some(([key, status]) => !previous.has(key) && key.startsWith(`${epoch}:`) && status === 'applied'));
      } catch (error) {
        report.writerInputFailure = {
          viewerClosed: state.closed, holdsWriter: state.epoch === epoch,
          newInputResults: [...state.inputs].filter(([key]) => !previous.has(key)).map(([, status]) => status),
        };
        throw error;
      }
    };
    stage('take terminal control through the Android menu');
    const menuViewer = await wait('active Android terminal viewer', activeView);
    await control('Take control', menuViewer, true);
    stage('release terminal control through the Android menu');
    await control('Release control', menuViewer, false);
    await view.getByRole('button', { name: 'Chat', exact: true }).click();

    stage('wait for Claude to allow Android chat');
    const message = `Reply with exactly ${marker} and use no tools.`;
    const reply = view.locator('[data-message-bubble]').getByText(marker, { exact: true });
    const composer = view.locator('form').filter({ has: page.locator('#terminal-chat-message') });
    await wait('Android chat is ready to send', () => activeView()?.reason === null, 45_000);
    stage('fill and submit once through Android chat');
    await composer.locator('#terminal-chat-message').fill(message);
    const [sent] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST' &&
        new URL(response.url()).pathname === '/api' + endpoint + '/messages'),
      composer.locator('button[type=submit]').click(),
    ]);
    report.chatHttpStatus = sent.status();
    assert(sent.ok(), 'Android chat send failed');
    const sendId = sent.request().postDataJSON().request_id;
    const initial = await sent.json();
    report.initialReceipt = receiptEvidence(initial.result);
    assert.equal(initial.send_id, sendId);
    assert(['sent', 'unconfirmed'].includes(initial.result.status));
    stage('wait for the Android send receipt and native line offset');
    const receiptPath = `${endpoint}/message-receipts/${sendId}?generation=${generation}`;
    const receipt = await wait('Android confirmed receipt', async () => {
      const value = await api(receiptPath, undefined, { transient: true });
      if (!value) return null;
      report.lastReceipt = receiptEvidence(value.result);
      assert.equal(value.send_id, sendId);
      return value.result.status === 'sent' && value.result.line_offset != null && value.result;
    }, 45_000);
    stage('verify one Android user prompt and the Claude reply in history');
    await wait('one matching native record and Claude reply', async () => {
      const { items } = await api(endpoint + '/messages?limit=100');
      const users = items.filter(row => row.role === 'user' && row.body.includes(marker));
      report.nativeUserMatches = users.length;
      report.nativeAssistantMatches = items.filter(row => row.role === 'assistant' && row.body.includes(marker)).length;
      assert(users.length <= 1, 'Android chat was duplicated in terminal history');
      if (!users.length) return false;
      assert(users[0].body === message && users[0].line_offset === receipt.line_offset,
        'Android receipt points at a different record');
      return report.nativeAssistantMatches > 0;
    }, 120_000);
    stage('verify the Claude reply is visible in Android chat');
    await reply.waitFor({ timeout: 20_000 });

    // The terminal conservatively treats a cursor key as a possible draft or
    // history edit. Exercise real writable input after the chat receipt.
    stage('verify granted terminal input reaches Claude from Android');
    await view.getByRole('button', { name: 'Terminal', exact: true }).click();
    const beforeDisconnect = await wait('active Android terminal viewer after chatting', activeView);
    appSocket = beforeDisconnect;
    const oldEpoch = await control('Take control', beforeDisconnect, true);
    await pressTerminalKey(beforeDisconnect, oldEpoch);
    report.writerInputApplied = true;

    stage('stop or disconnect the original Server');
    await disconnect();
    stage('observe the original Android terminal viewer close');
    await wait('old Android terminal viewer closed', () => beforeDisconnect.closed, 15_000);
    stage('observe Android show the offline state');
    await view.getByText(offlineNotice, { exact: true }).first().waitFor({ timeout: 20_000 });
    stage('reconnect Android and refresh terminal history');
    const historyRequests = new WeakSet();
    const observeHistory = request => {
      const url = new URL(request.url());
      if (request.method() === 'GET' && url.origin === appOrigin.origin && url.pathname === '/api' + endpoint + '/messages') {
        historyRequests.add(request);
      }
    };
    page.on('request', observeHistory);
    try {
      const [refreshedHistory] = await Promise.all([
        page.waitForResponse(response => response.status() === 200 && historyRequests.has(response.request()), { timeout: 120_000 }),
        reconnect(),
      ]);
      report.historyStatusAfterReconnect = refreshedHistory.status();
    } finally {
      page.off('request', observeHistory);
    }
    stage('observe the replacement Android terminal subscription');
    const current = await wait('replacement Android terminal subscribed', () => {
      const latest = activeView();
      return latest && latest !== beforeDisconnect && latest;
    }, 45_000);
    appSocket = current;
    report.lastChatReason = current.reason;
    report.replacementConnectionChanged = current.connection !== beforeDisconnect.connection;
    assert.notEqual(current.connection, beforeDisconnect.connection);
    stage('verify the replacement Android terminal starts without writer control');
    report.replacementStartedReadOnly = current.epoch === null;
    assert.equal(current.epoch, null, 'Android unexpectedly kept its old writer grant');
    stage('take a new writer epoch through the Android menu');
    const newEpoch = await control('Take control', current, true);
    report.replacementWriterEpochChanged = newEpoch !== oldEpoch;
    assert.notEqual(newEpoch, oldEpoch, 'The old writer epoch was reused');
    stage('verify Android cannot use the retired writer epoch');
    await page.evaluate(frame => window.ferrySmokeSocket.send(JSON.stringify(frame)),
      { type: 'input', generation, epoch: oldEpoch, seq: 1, text: `stale-${staleMarker}` });
    const staleInput = await wait('rejection of the Android old writer epoch', () =>
      current.inputs.get(`${oldEpoch}:1`));
    report.staleInput = staleInput;
    assert(['unknown', 'rejected'].includes(staleInput), 'The old Android writer epoch could still submit input');
    stage('verify Android can write with the replacement epoch');
    await pressTerminalKey(current, newEpoch);
    report.writerInputAppliedAfterReconnect = true;
    await view.getByRole('button', { name: 'Chat', exact: true }).click();
    await reply.waitFor({ timeout: 20_000 });
    assert.equal((await api(receiptPath)).result.line_offset, receipt.line_offset);
    assert.equal(posts.length, 1, 'Android retried the chat send after reconnecting');

    stage('stop the Claude Job using the Android session actions');
    await actions(page).click();
    await page.getByRole('menuitem', { name: 'End session', exact: true }).click();
    const [stopped] = await Promise.all([
      page.waitForResponse(response => response.request().method() === 'POST' &&
        new URL(response.url()).pathname === '/api' + endpoint + '/stops'),
      page.getByRole('alertdialog').getByRole('button', { name: 'End session', exact: true }).click(),
    ]);
    assert(stopped.ok(), 'Android failed to stop the terminal');
    Object.assign(report, { receipt: 'sent', lineOffset: receipt.line_offset, posts: posts.length,
      oldViewerClosed: beforeDisconnect.closed, staleInput });
    return { marker, staleMarker };
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    const cleanupFailures = [];
    const cleanup = async (name, action) => {
      try { await action(); } catch { cleanupFailures.push(name); }
    };
    if (browser) await cleanup('CDP connection', () => browser.close());
    if (forward) await cleanup('ADB forward', () => adb('forward', '--remove', forward));
    if (reversed) await cleanup('ADB reverse', () => adb('reverse', '--remove', reverse));
    if (installed) await cleanup('fixture APK', () => adb('uninstall', packageId));
    if (cleanupFailures.length) report.cleanupFailures = cleanupFailures;
    if (!failure) assert.equal(cleanupFailures.length, 0, 'Android fixture cleanup failed');
  }
}
