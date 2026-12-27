/** Worktree edits performed by the shared Codex app-server stand-in. */
import assert from 'node:assert/strict';

export const diffFixture = {
  tracked: 'tracked.txt', deleted: 'retired.txt', added: 'dispatch.txt',
  oldLine: 'Dispatch runs on Monday.', newLine: 'Dispatch runs on Friday.',
  fixedLine: 'Dispatch runs on Thursday.', addedLine: 'Saturday pickup is available.',
  question: 'What is the Saturday pickup cutoff?',
};

async function work(prompt, call) {
  const { tracked, deleted, added, oldLine, newLine, fixedLine, addedLine, question } = diffFixture;
  const reviewStart = prompt.lastIndexOf('Edit the files in your working directory');
  const text = await readFile(tracked, 'utf8');
  if (reviewStart === -1) {
    assert(prompt.includes('Prepare the dispatch changes for review.'));
    assert(text.includes(oldLine));
    await writeFile(tracked, text.replace(oldLine, newLine));
    await unlink(deleted);
    await writeFile(added, `Pickup desk\nOpen from nine.\nBring your order number.\nShow your receipt.\n${addedLine}\nCollect at the main entrance.\nKeep the receipt.\n`);
    return 'Prepared the dispatch changes.';
  }

  const { path, roundId, numbers } = reviewReplyTarget(prompt.slice(reviewStart));
  assert.deepEqual(numbers, [1, 2, 3]);
  assert(text.includes(newLine));
  const schedule = await readFile(added, 'utf8');
  assert(schedule.includes(addedLine));
  await writeFile(tracked, text.replace(newLine, fixedLine));
  await writeFile(added, 'Dispatch desk instructions\n' + schedule);

  // Put both real paths through the reply and event projections.
  const cwd = process.cwd();
  const source = dirname(execFileSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'],
    { encoding: 'utf8', windowsHide: true }).trim());
  const saved = await call('POST', path, { round_id: roundId, replies: [
    { comment: 1, outcome: 'fixed', note: `Updated ${cwd}/${tracked}.` },
    { comment: 2, outcome: 'fixed', note: `Corrected dispatch in ${source}/${tracked}.` },
    { comment: 3, outcome: 'question', note: question },
  ] });
  assert.equal(saved.saved, 3);
  assert(![cwd, source].some(directory => JSON.stringify(saved).includes(directory)));
  return `Updated the dispatch schedule in ${cwd}, using ${source}.`;
}

export function extendResultReviewDiffCodex(source) {
  const handler = 'async function work(prompt, call) {';
  const start = source.indexOf(handler);
  const end = source.indexOf('\nconst send = ', start);
  assert(start >= 0 && end > start, 'The shared review fixture entry point changed');
  return "import { readFile, unlink, writeFile } from 'node:fs/promises';\n"
    + "import { execFileSync } from 'node:child_process';\nimport { dirname } from 'node:path';\n"
    + `const diffFixture = ${JSON.stringify(diffFixture)};\n`
    + source.slice(0, start) + work.toString() + '\n' + source.slice(end);
}
