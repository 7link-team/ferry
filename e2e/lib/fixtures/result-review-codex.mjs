/** Codex app-server stand-in. Uses the Runner's real Ferry MCP transport for every write. */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const [command, ...args] = process.argv.slice(2);
if (command === '--version') { console.log('codex-cli 0.0.0-review-fixture'); process.exit(0); }
if (command === 'login' && args[0] === 'status') { console.log('Logged in using a stand-in'); process.exit(0); }
assert.equal(command, 'app-server', 'unsupported stand-in command');

// Use the command a real Codex client would launch, with only its forwarded environment.
function config(key) {
  const prefix = `mcp_servers.ferry.${key}=`;
  return JSON.parse(args.find(arg => arg.startsWith(prefix))?.slice(prefix.length) ?? 'null');
}

function mcp() {
  const executable = config('command');
  assert(executable, 'Runner did not supply its Ferry MCP command');
  const env = Object.fromEntries(config('env_vars').map(key => [key, process.env[key]]));
  if (process.platform === 'win32') env.SystemRoot = process.env.SystemRoot;
  const child = spawn(executable, config('args'), { env, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = createInterface({ input: child.stdout });
  let id = 0;
  let pending;
  const reject = error => pending?.reject(error);
  child.on('error', reject);
  child.stdin.on('error', reject);
  lines.on('close', () => reject(new Error('Ferry MCP closed before answering')));
  lines.on('line', line => {
    const message = JSON.parse(line);
    if (pending && message.id === pending.id) pending.resolve(message);
  });
  const send = message => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
  async function request(method, params, label = method) {
    const rpcId = ++id;
    let timer;
    try {
      const response = await new Promise((resolve, reject) => {
        pending = { id: rpcId, resolve, reject };
        timer = setTimeout(() => reject(new Error(`Timed out waiting for Ferry MCP ${label}`)), 45000);
        send({ id: rpcId, method, params });
      });
      assert(!response.error, `${label}: ${JSON.stringify(response.error)}`);
      return response.result;
    } finally { clearTimeout(timer); pending = undefined; }
  }
  return {
    async start() {
      await request('initialize', { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'review-fixture', version: '1' } });
      send({ method: 'notifications/initialized' });
      const { tools } = await request('tools/list', {});
      assert(tools.some(tool => tool.name === 'ferry_request'), 'Ferry MCP did not expose ferry_request');
    },
    async call(method, path, body, status = 200) {
      const result = await request('tools/call', { name: 'ferry_request', arguments: { method, path, body } }, `${method} ${path}`);
      const value = JSON.parse(result.content[0].text);
      assert.equal(value.status, status, `${method} ${path}: ${JSON.stringify(value)}`);
      assert.equal(value.ok, status < 400, `${method} ${path}: tool result does not match HTTP status`);
      return value.data;
    },
    close() { child.stdin.end(); lines.close(); child.kill(); },
  };
}

function reviewReplyTarget(prompt) {
  const path = /POST (\/conversations\/\d+\/review-replies)/.exec(prompt)?.[1];
  const roundId = /"round_id":"(\d+)"/.exec(prompt)?.[1];
  assert(path && roundId, 'Review prompt omitted the reply route or round ID');
  const numbers = [...prompt.matchAll(/^### Comment (\d+) · /gm)].map(match => Number(match[1]));
  return { path, roundId, numbers };
}

async function work(prompt, call) {
  if (prompt.includes('Invite only the incident coordinator.')) {
    return 'Received the revised group instructions.';
  }
  const group = /group-proposal-fixture (\d+) (\d+)/.exec(prompt);
  if (group) {
    const [, room, agent] = group;
    const card = await call('POST', `/conversations/${room}/action-cards`, {
      title: 'Incident coordination', agent_ids: [agent],
    });
    assert.equal(card.state, 'pending');
    return 'Proposed an incident coordination group.';
  }
  const setup = /review-fixture-setup (\d+) (\d+) (\d+)/.exec(prompt);
  if (setup) {
    const [, room, document, width] = setup;
    await call('GET', `/result-reviews?subject_kind=knowledge_doc&subject_id=${document}`, undefined, 403);
    await call('POST', '/result-reviews', { subject_kind: 'knowledge_doc', subject_id: document }, 403);
    const item = await call('POST', `/conversations/${room}/work-items`, { title: `Review shipment notes ${width}`, status: 'in_progress' });
    assert(item.id, 'Agent did not create a work item for the conversation');
    return 'Review collection refused both Agent requests. Work item created.';
  }

  const document = /GET (\/knowledge-docs\/\d+)/.exec(prompt)?.[1];
  const { path: repliesPath, roundId, numbers } = reviewReplyTarget(prompt);
  assert(document, 'Review prompt omitted the document');
  const { body } = await call('GET', document);
  let edited;
  let replies;
  if (numbers.length === 3) {
    assert.deepEqual(numbers, [1, 2, 3]);
    assert(body.includes('Shipment takes three days.') && body.includes('Pickup details follow.'), 'Unexpected first document version');
    edited = body.replace('# Shipment notes\n\n', '# Shipment notes\n\nOverview: collect the order after confirmation.\n\n')
      .replace('Shipment takes three days.', 'Shipment takes two business days.');
    replies = [
      { comment: 1, outcome: 'fixed', note: 'Changed delivery to two business days.' },
      { comment: 2, outcome: 'fixed', note: 'Added the requested overview above the pickup section.' },
      { comment: 3, outcome: 'question', note: 'What is the Saturday closing time?' },
    ];
  } else {
    assert.deepEqual(numbers, [3]);
    assert(prompt.includes('Saturday pickup closes at noon.'), 'Second round omitted the clarification');
    assert(body.includes('Weekend pickup requires a reservation.'), 'Unexpected second document version');
    edited = body.replace('Weekend pickup requires a reservation.', 'Saturday pickup closes at noon and requires a reservation.');
    replies = [{ comment: 3, outcome: 'fixed', note: 'Added the Saturday noon cutoff.' }];
  }
  const saved = await call('PATCH', document, { body: edited });
  assert.equal(saved.body, edited, 'Agent PATCH did not save the revised document');
  await call('POST', repliesPath, { round_id: roundId, replies });
  return 'Saved the document and submitted the review replies.';
}

const send = message => process.stdout.write(JSON.stringify(message) + '\n');
let threadId = `review-${process.pid}`;
const turnId = 'review-turn';
let tools;
async function turn(prompt) {
  const event = (method, params) => send({ method, params: { threadId, turnId, ...params } });
  event('turn/started', { turn: { id: turnId, status: 'inProgress', items: [] } });
  let status = 'completed';
  let message;
  try {
    tools = mcp();
    await tools.start();
    message = await work(prompt, tools.call);
  } catch (error) {
    status = 'failed';
    message = error.message;
  } finally { tools?.close(); tools = undefined; }
  event('item/completed', { item: { id: 'response', type: 'agentMessage', text: message } });
  event('turn/completed', { turn: { id: turnId, status, items: [], ...(status === 'failed' ? { error: { message } } : {}) } });
}

const input = createInterface({ input: process.stdin });
input.on('line', line => {
  const { id, method, params } = JSON.parse(line);
  if (method === 'initialize') send({ id, result: { userAgent: 'review-fixture' } });
  else if (method === 'model/list') send({ id, result: { data: [], nextCursor: null } });
  else if (method === 'thread/start' || method === 'thread/resume') {
    threadId = params.threadId ?? threadId;
    send({ id, result: { thread: { id: threadId } } });
  } else if (method === 'turn/start') {
    send({ id, result: { turn: { id: turnId, status: 'inProgress', items: [] } } });
    void turn(params.input.map(item => item.text ?? '').join('\n'));
  }
});
input.on('close', () => { tools?.close(); process.exit(0); });
