/** Inspect whether signed-in native Claude emits parent-attributed Agent deltas and close frames.
 * npm run e2e -- claude-substream -- --project-parent <trusted Ferry fixture parent>
 * Add --no-forward to omit Claude's explicit final-block forwarding option. Only anonymous counts are stored.
 */
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtemp, realpath, rmdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { parseArgs } from 'node:util';
import { evidence } from '../lib/env.mjs';

const { values } = parseArgs({ options: {
  'project-parent': { type: 'string' },
  'no-forward': { type: 'boolean' },
} });
assert(values['project-parent'], '--project-parent must name a trusted Ferry fixture parent');
const binary = process.env.CLAUDE_BINARY || (process.platform === 'win32' ? 'claude.exe' : 'claude');
const version = spawnSync(binary, ['--version'], { encoding: 'utf8', windowsHide: true }).stdout;
const cliVersion = version?.match(/^\d+\.\d+\.\d+/)?.[0];
assert(cliVersion, 'Claude Code is required');
const forward = !values['no-forward'];
if (forward) {
  const help = spawnSync(binary, ['--help'], { encoding: 'utf8', windowsHide: true }).stdout;
  assert(help?.includes('--forward-subagent-text'), 'Claude Code does not support --forward-subagent-text');
}
const output = await evidence('claude-substream');
const cwd = await mkdtemp(join(await realpath(values['project-parent']), 'ferry-claude-substream-'));
const marker = 'FERRY_SUBSTREAM_CHILD';
const prompt = 'Call the Agent tool exactly once. Use the general-purpose subagent in the foreground. ' +
  'Ask it to write a short fictional paragraph of 90 words about a lighthouse, beginning with ' +
  marker + '. The subagent must use no tools and access no files. Wait for it to finish. ' +
  'Then reply exactly FERRY_SUBSTREAM_ROOT_DONE.';
const args = [
  '--print', prompt, '--output-format', 'stream-json', '--verbose', '--include-partial-messages',
  '--no-session-persistence', '--safe-mode', '--strict-mcp-config', '--permission-mode', 'dontAsk',
  '--tools', 'Agent', '--allowedTools', 'Agent',
];
if (forward) args.push('--forward-subagent-text');

const streamKeys = new Set([
  'message_start', 'content_block_start', 'content_block_delta',
  'content_block_stop', 'message_delta', 'message_stop',
]);
const deltaKeys = new Set(['text_delta', 'thinking_delta', 'signature_delta', 'input_json_delta']);
const closeStates = new Set(['completed', 'failed', 'stopped']);
const root = {};
const parents = new Map();
const calls = new Set();
const taskParents = new Map();
const taskClosures = new Map();
const report = { cli_version: cliVersion, forward_subagent_text: forward, root, invalid_json: 0 };
const increment = (series, key) => { series[key] = (series[key] ?? 0) + 1; };
const getParent = id => {
  if (!parents.has(id)) parents.set(id, { stream: {}, assistant: 0, tool_results: 0, child_marker: false });
  return parents.get(id);
};
try {
  const cli = spawn(binary, args, {
    cwd, stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: 120_000,
  });
  const exit = new Promise(resolve => {
    cli.once('error', () => resolve(null));
    cli.once('close', resolve);
  });
  for await (const line of createInterface({ input: cli.stdout, crlfDelay: Infinity })) {
    if (!line.trim()) continue;
    let frame;
    try { frame = JSON.parse(line); } catch { report.invalid_json++; continue; }
    const parent = frame.parent_tool_use_id;
    if (frame.type === 'stream_event') {
      const key = streamKeys.has(frame.event?.type) ? frame.event.type : 'other';
      const counts = parent ? getParent(parent).stream : root;
      increment(counts, key);
      if (key === 'content_block_delta' && deltaKeys.has(frame.event?.delta?.type)) {
        increment(counts, frame.event.delta.type);
      }
    }
    if (frame.type === 'assistant' && parent) getParent(parent).assistant++;
    for (const block of Array.isArray(frame.message?.content) ? frame.message.content : []) {
      if (!parent && block.type === 'tool_use' && block.name === 'Agent') calls.add(block.id);
      if (parent && block.type === 'text' && block.text?.includes(marker)) getParent(parent).child_marker = true;
      if (block.type === 'tool_result' && block.tool_use_id) {
        const summary = getParent(block.tool_use_id);
        summary.tool_results++;
        if (JSON.stringify(block.content)?.includes(marker)) summary.child_marker = true;
      }
    }
    if (frame.type === 'system' && frame.subtype === 'task_started' && frame.task_id && (frame.tool_use_id || parent)) {
      taskParents.set(frame.task_id, frame.tool_use_id || parent);
    }
    if (frame.type === 'system' && frame.subtype === 'task_notification') {
      const id = frame.tool_use_id || parent || taskParents.get(frame.task_id);
      if (id && closeStates.has(frame.status)) taskClosures.set(id, frame.status);
    }
    if (frame.type === 'result' && !parent) {
      report.root_succeeded = frame.subtype === 'success' && frame.is_error === false;
    }
  }
  report.exit = await exit;
} finally {
  try { await rmdir(cwd); report.cleaned = true; } catch { report.cleaned = false; }
  report.agent_calls = [...calls].map(id => ({
    ...getParent(id), task_close: taskClosures.get(id) ?? null,
  }));
  report.other_parents = [...parents.keys()].filter(id => !calls.has(id)).length;
  report.attributed_child_stream = report.agent_calls.some(call =>
    call.stream.message_start > 0 &&
    (call.stream.text_delta > 0 || call.stream.thinking_delta > 0) &&
    call.stream.content_block_stop > 0 && call.stream.message_stop > 0);
  await writeFile(join(output, forward ? 'with-forward.json' : 'without-forward.json'),
    JSON.stringify(report, null, 2) + '\n');
}
assert(report.cleaned, 'temporary Claude project was not empty at cleanup');
assert.equal(report.invalid_json, 0, 'Claude emitted invalid JSON lines');
assert.equal(report.exit, 0, 'Claude did not exit successfully');
assert(report.root_succeeded, 'Claude root result did not succeed');
assert.equal(report.agent_calls.length, 1, 'Claude did not call exactly one Agent');
assert(report.agent_calls[0].child_marker, 'Agent task did not return the synthetic marker');
console.log(report.attributed_child_stream ? 'Observed attributed child deltas and stream close' :
  'No attributed child delta and stream close pair was observed');
console.log(output);
