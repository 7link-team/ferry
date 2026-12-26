/** Adds file delivery to the installed document-review Codex stand-in. */
import assert from 'node:assert/strict';

function assertPublicResult(value) {
  const normalize = text => text.replace(/\\+/g, '/').toLowerCase();
  assert(!normalize(JSON.stringify(value)).includes(normalize(process.cwd())),
    'Ferry tool response exposed the Agent working directory');
}

async function deliverReport(prompt, body) {
  assert.match(prompt, /<file_output>[\s\S]*\.\/output\//, 'Missing Runner file delivery instructions');
  await mkdir('./output', { recursive: true });
  await writeFile('./output/Report.md', body, 'utf8');
  return 'Delivered Report.md.';
}

async function reviseReport(prompt, review, call) {
  const file = /GET (\/conversations\/\d+\/files\/\d+)/.exec(review)?.[1];
  const repliesPath = /POST (\/conversations\/\d+\/review-replies)/.exec(review)?.[1];
  const roundId = /"round_id":"(\d+)"/.exec(review)?.[1];
  assert(file && repliesPath && roundId, 'Review prompt omitted the file, reply route or round ID');
  assert.match(review, /same name, Report\.md, in \.\/output\//);
  const numbers = [...review.matchAll(/^### Comment (\d+) · /gm)].map(match => Number(match[1]));
  const earlier = await call('GET', file);
  assertPublicResult(earlier);
  const { text } = earlier;
  assert.match(text, /^# Warehouse report\n/);
  let edited;
  let replies;
  if (numbers.length === 2) {
    assert.deepEqual(numbers, [1, 2]);
    assert(text.includes('Orders ship on Friday.') && text.includes('Pickup is available on Saturday.'));
    edited = text.replace('# Warehouse report\n\n', '# Warehouse report\n\nSummary for the dispatch team.\n\n')
      .replace('Orders ship on Friday.', 'Orders ship on Thursday.');
    replies = [
      { comment: 1, outcome: 'fixed', note: 'Moved dispatch to Thursday.' },
      { comment: 2, outcome: 'question', note: 'What is the Saturday pickup cutoff?' },
    ];
  } else {
    assert.deepEqual(numbers, [2]);
    assert(review.includes('Use noon as the cutoff.'), 'Second round omitted the clarification');
    assert(text.includes('Orders ship on Thursday.') && text.includes('Pickup is available on Saturday.'));
    edited = text.replace('Pickup is available on Saturday.', 'Saturday pickup closes at noon.');
    replies = [{ comment: 2, outcome: 'fixed', note: 'Added the Saturday pickup cutoff.' }];
  }
  const message = await deliverReport(prompt, edited);
  assertPublicResult(await call('POST', repliesPath, { round_id: roundId, replies }));
  return message;
}

async function work(prompt, call) {
  // Group history can contain earlier reviews. Use the last file instruction.
  const fileReview = prompt.lastIndexOf('Read the reviewed file with ferry_request GET ');
  if (fileReview !== -1) return reviseReport(prompt, prompt.slice(fileReview), call);
  const report = /<review-fixture-report>\r?\n([\s\S]*?)\r?\n<\/review-fixture-report>/.exec(prompt);
  if (report) return deliverReport(prompt, report[1]);
  return reviewDocument(prompt, call);
}

export function extendResultReviewCodex(source) {
  const handler = 'async function work(prompt, call) {';
  assert(source.includes(handler), 'The shared review fixture entry point changed');
  return "import { mkdir, writeFile } from 'node:fs/promises';\n"
    + source.replace(handler, 'async function reviewDocument(prompt, call) {')
    + '\n' + [assertPublicResult, deliverReport, reviseReport, work].map(handler => handler.toString()).join('\n\n');
}
