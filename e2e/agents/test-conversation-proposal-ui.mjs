/** Submit feedback from Chromium to the original Runner Agent in a real group. */
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { acceptance, wait } from '../lib/conversation-stream.mjs';
import { evidence } from '../lib/env.mjs';

const feedback = 'Invite only the incident coordinator.';
const output = await evidence('conversation-proposal-ui');

await acceptance(async ({ api, root, origin, agent, addAgent, member, room, pageFor }) => {
  const observer = await addAgent('Observer agent');
  const role = await api(`${root}/roles`, { name: 'Proposal reader', permissions: ['conversations.read'] });
  const viewer = await member('proposal-reader', role.id);
  const path = await room([viewer.id], [agent.id, observer.id]);
  const roomId = path.split('/').at(-1);
  await api(`${path}/messages`, {
    prompt: `group-proposal-fixture ${roomId} ${agent.id}`,
    targets: [agent.id], client_id: crypto.randomUUID(),
  });
  const proposal = await wait('group proposal and original turn completion', async () => {
    const state = await api(path);
    const card = state.action_cards.find(card => card.title === 'Incident coordination');
    return card && state.turns.find(turn => turn.id === card.turn_id)?.state === 'completed' && card;
  }, 30000);
  assert.equal(proposal.state, 'pending');
  assert.deepEqual(proposal.targets.map(target => target.id), [agent.id]);

  const viewerHeaders = await viewer.login();
  const viewerRoom = await fetch(`${origin}/api${path}`, { headers: viewerHeaders });
  assert.equal(viewerRoom.status, 200);
  assert.deepEqual((await viewerRoom.json()).action_cards, []);

  const page = await pageFor();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(`${origin}/en-US${path}`);
  const card = page.locator(`[data-inbox-target="card:${proposal.id}"]`);
  const answer = card.getByRole('textbox', { name: 'Or type your own' });
  const send = card.getByRole('button', { name: 'Send feedback to the agent' });
  await card.waitFor();
  assert(await card.getByText('Incident coordination', { exact: true }).isVisible());
  assert(await card.getByRole('button', { name: 'Create group chat', exact: true }).isEnabled());
  assert(await card.getByRole('button', { name: 'Decline', exact: true }).isEnabled());
  assert(await send.isDisabled());
  for (const width of [1440, 900, 320]) {
    await page.setViewportSize({ width, height: 900 });
    await answer.scrollIntoViewIfNeeded();
    assert(await answer.isVisible());
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.screenshot({ path: join(output, `${width}-proposal.png`) });
  }
  await answer.fill(`  ${feedback}  `);
  await send.click();
  await card.getByText('Feedback submitted.', { exact: true }).waitFor();

  const state = await wait('original Agent completes feedback turn', async () => {
    const current = await api(path);
    return current.turns.some(turn => turn.prompt === feedback && turn.state === 'completed') && current;
  }, 30000);
  const original = state.turns.find(turn => turn.id === proposal.turn_id);
  const replies = state.turns.filter(turn => turn.prompt === feedback);
  assert.equal(replies.length, 1);
  assert.equal(replies[0].agent_id, agent.id);
  assert.equal(replies[0].room_agent_id, original.room_agent_id);
  assert(state.messages.some(message => message.prompt === feedback && message.reply_to === original.message_id));
  assert.equal(state.action_cards.find(card => card.id === proposal.id).state, 'pending');
  assert.deepEqual(errors, []);
  console.log('PASS group proposal feedback reaches only the original Agent, leaves the proposal pending, and stays hidden from other members.');
}, {}, {
  codexFixture: { file: 'result-review-codex.mjs', version: 'codex-cli 0.0.0-review-fixture' },
  registrationEnabled: true,
});
