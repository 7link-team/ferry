/** Verify proposal feedback and approval instructions in the Windows Tauri WebView. */
// Run npm run build:launcher, then cargo build --manifest-path desktop/Cargo.toml
// with TAURI_CONFIG={"identifier":"com.aspeed.ferry.verification.conversation","bundle":{"externalBin":[]}}.
// Set FERRY_DESKTOP_VERIFICATION_EXE to the resulting isolated executable.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const identifier = 'com.aspeed.ferry.verification.conversation';
const executable = process.env.FERRY_DESKTOP_VERIFICATION_EXE;
assert.equal(process.platform, 'win32');
assert(executable && (await readFile(executable)).includes(identifier), 'isolated desktop executable required');
assert(!process.env.FERRY_TEST_DATABASE_URL, 'this test uses an isolated temporary SQLite database');
const output = await evidence('desktop-conversation-decisions-ui');
const data = join(process.env.LOCALAPPDATA, identifier);

async function nativePage({ freeBind, login, origin }, run) {
  const debug = `http://${await freeBind()}`;
  const profile = await mkdtemp(join(output, 'webview-'));
  let app, browser, createdData;
  try {
    // A previous or concurrent instance must never have its settings removed.
    await mkdir(data);
    createdData = true;
    app = spawn(executable, [], {
      stdio: 'ignore', windowsHide: true,
      env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: profile,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${new URL(debug).port}` },
    });
    await once(app, 'spawn');
    await wait('WebView2 endpoint', async () => {
      assert.equal(app.exitCode, null, 'desktop application exited');
      return (await fetch(`${debug}/json/version`, { signal: AbortSignal.timeout(1000) }).catch(() => null))?.ok;
    });
    browser = await chromium.connectOverCDP(debug);
    const pages = () => browser.contexts().flatMap(context => context.pages());
    const launcher = await wait('native launcher', async () => {
      for (const page of pages()) if (await page.locator('#open').count()) return page;
    });
    // The HTML button exists before the launcher reads its version and wires the click handler.
    await launcher.waitForFunction(() => /\d+\.\d+\.\d+/.test(document.querySelector('#version')?.textContent));
    await launcher.locator('#url').fill(origin);
    await launcher.locator('#open').click();
    const page = await wait('native workspace', async () => {
      const workspace = pages().find(page => page.url().startsWith(`${origin}/`));
      if (workspace) return workspace;
      const error = await launcher.locator('#connection-error').textContent();
      assert(!error, `native launcher: ${error}`);
    });
    assert.equal(await page.evaluate(() => window.__CLIENT_SHELL__?.kind), 'desktop');
    await page.context().addCookies((await login()).storageState.cookies);
    await run(page);
  } finally {
    await browser?.close().catch(() => {});
    if (app?.pid && app.exitCode === null && app.signalCode === null) {
      const exited = once(app, 'exit', { signal: AbortSignal.timeout(6000) });
      app.kill();
      await exited;
    }
    await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    if (createdData) await rm(data, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
}

const evidenceData = {};
const feedback = 'Invite only the incident coordinator.';
await acceptance(async fixture => {
  const { api, agent, origin, room, member, addAgent } = fixture;
  const observer = await addAgent('Observer agent');
  const viewer = await member('native-proposal-reader');
  const path = await room([viewer.id], [agent.id, observer.id]);
  const roomId = path.split('/').at(-1);
  await api(`${path}/messages`, { prompt: `group-proposal-fixture ${roomId} ${agent.id}`,
    targets: [agent.id], client_id: crypto.randomUUID() });
  const proposal = await wait('group proposal', async () => {
    const state = await api(path);
    const card = state.action_cards.find(item => item.title === 'Incident coordination');
    return card && state.turns.some(turn => turn.id === card.turn_id && turn.state === 'completed') && card;
  }, 30000);
  await nativePage(fixture, async page => {
    await page.goto(`${origin}/en-US${path}`);
    const card = page.locator(`[data-inbox-target="card:${proposal.id}"]`);
    const answer = card.getByRole('textbox', { name: 'Or type your own' });
    const send = card.getByRole('button', { name: 'Send feedback to the agent' });
    await answer.waitFor();
    assert.equal(await answer.inputValue(), '');
    assert(await send.isDisabled());
    assert(await card.getByRole('button', { name: 'Create group chat', exact: true }).isEnabled());
    assert(await card.getByRole('button', { name: 'Decline', exact: true }).isEnabled());
    await answer.fill(`  ${feedback}  `);
    await send.click();
    await card.getByText('Feedback submitted.', { exact: true }).waitFor();
    const state = await wait('original Agent receives native feedback', async () => {
      const current = await api(path);
      return current.turns.some(turn => turn.prompt === feedback && turn.state === 'completed') && current;
    }, 30000);
    const original = state.turns.find(turn => turn.id === proposal.turn_id);
    const replies = state.turns.filter(turn => turn.prompt === feedback);
    assert.equal(replies.length, 1);
    assert.equal(replies[0].agent_id, agent.id);
    assert.equal(replies[0].room_agent_id, original.room_agent_id);
    assert(state.messages.some(message => message.prompt === feedback && message.reply_to === original.message_id));
    assert.equal(state.action_cards.find(item => item.id === proposal.id).state, 'pending');
    await card.screenshot({ path: join(output, 'proposal-feedback.png') });
    evidenceData.proposal = { web: `/en-US${path}`, api: `/api${path}/action-cards/${proposal.id}/feedback`,
      proposal: proposal.id, originalTurn: original.id, replyTurn: replies[0].id, feedback };
  });
}, {}, { codexFixture: { file: 'result-review-codex.mjs', version: 'codex-cli 0.0.0-review-fixture' },
  registrationEnabled: true });
await writeFile(join(output, 'result.json'), JSON.stringify(evidenceData, null, 2) + '\n');
console.log('PASS native proposal feedback reached the original Agent and left the proposal pending.');

await acceptance(async fixture => {
  const { api, origin, room, send, record } = fixture;
  evidenceData.approvals = [];
  await nativePage(fixture, async page => {
    for (const [index, choice] of ['Allow', 'Deny'].entries()) {
      const path = await room();
      const marker = `native-${choice.toLowerCase()}`;
      const instruction = `Operator instruction for ${marker}.`;
      await page.goto(`${origin}/en-US${path}`);
      const initial = await send(path, { approvals: [{ marker, gap_ms: 0, recordInstruction: true }] });
      const turn = await wait(`${choice} pending approval`, async () => {
        const state = await api(path);
        return state.turns.find(item => item.id === initial.id && Object.keys(item.decisions ?? {}).length === 1);
      });
      const [requestId] = Object.keys(turn.decisions);
      const card = page.locator(`[data-pending-decision="${requestId}"]`);
      await card.waitFor();
      assert((await card.textContent()).includes(marker));
      const answer = card.getByRole('textbox', { name: 'Or type your own' });
      await answer.fill(`  ${instruction}  `);
      await card.screenshot({ path: join(output, `${marker}.png`) });
      const decisionApi = `/api${path}/turns/${turn.id}/decisions`;
      const [decision] = await Promise.all([
        page.waitForResponse(response => new URL(response.url()).pathname === decisionApi && response.request().method() === 'POST'),
        card.getByRole('button', { name: choice, exact: true }).click(),
      ]);
      const allow = choice === 'Allow';
      assert(decision.ok(), `decision HTTP status ${decision.status()}`);
      assert.deepEqual(decision.request().postDataJSON(), { request_id: requestId, allow });
      const final = await wait(`${choice} native turn completion`, async () => {
        const state = await api(path);
        return state.turns.find(item => item.id === turn.id && item.state === 'completed');
      });
      assert.equal(final.decisions[requestId].decision, allow);
      const native = await record(index + 1);
      assert.deepEqual(native.approvals, [{ marker, turnId: 'latency-turn', instruction, decision: allow ? 'accept' : 'decline' }]);
      evidenceData.approvals.push({ web: `/en-US${path}`, api: decisionApi, turn: turn.id, requestId, ...native.approvals[0] });
      await writeFile(join(output, 'result.json'), JSON.stringify(evidenceData, null, 2) + '\n');
      console.log(`PASS native ${choice} delivered the instruction and disposition to the same Runner turn.`);
    }
  });
});
