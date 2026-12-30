import assert from 'node:assert/strict';
import { mkdtemp, rmdir, unlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { appendNativeUserRows, inspectNativeInputs, sha256File } from './send-evidence.mjs';

const row = (line_offset, body, block_no = 0, role = 'user') => ({ line_offset, block_no, role, body });

test('checks exact Unicode, newlines, punctuation and receipt position across pages', () => {
  const expected = '# 请回复🙂\n!echo trial-marker\n@measure';
  const records = new Map();
  appendNativeUserRows(records, [row(10, '# 请回复🙂\n')]);
  appendNativeUserRows(records, [row(10, '!echo trial-marker\n@measure', 1), row(12, expected, 0, 'assistant')]);
  assert.deepEqual(inspectNativeInputs(records, 'trial-marker', expected, 10), {
    count: 1, joinedDraft: false, contentMismatch: false, wrongQueue: false,
  });
  for (const mutated of [expected.replace('\n', ' '), expected.replace('请', '清'),
    expected.replace('🙂', ''), expected.slice(1), expected + ' ']) {
    assert(inspectNativeInputs(records, 'trial-marker', mutated, 10).contentMismatch);
  }
  assert(inspectNativeInputs(records, 'trial-marker', expected, 11).contentMismatch);
  appendNativeUserRows(records, [row(16, 'draft-ferry-measure ' + expected)]);
  const duplicate = inspectNativeInputs(records, 'trial-marker', expected, 10);
  assert.equal(duplicate.count, 2);
  assert(duplicate.joinedDraft && duplicate.contentMismatch);
});

test('requires exactly the busy primer and accepted prompts in native order', () => {
  const queue = ['primer', 'trial-marker', 'followup'].map((text, index) => ({ text, offset: index + 1 }));
  const valid = queue.map(({ text, offset }) => row(offset, text));
  const wrongTranscripts = [
    [valid[0], row(2, 'followup'), row(3, 'trial-marker')],
    valid.slice(0, 2),
    ...['trial-marker original', 'cancelled queue item', 'composer draft abandoned after reload', 'followup']
      .map(text => [...valid, row(4, text)]),
  ];
  const wrongQueue = rows => {
    const records = new Map();
    appendNativeUserRows(records, rows);
    return inspectNativeInputs(records, 'trial-marker', 'trial-marker', 2, queue).wrongQueue;
  };
  assert(!wrongQueue(valid));
  for (const rows of wrongTranscripts) assert(wrongQueue(rows));
});

test('hashes the exact binary bytes and detects a replacement', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'terminal-send-evidence-'));
  const artifact = join(directory, 'artifact');
  try {
    await writeFile(artifact, 'abc');
    const expected = 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad';
    assert.equal(await sha256File(artifact), expected);
    await writeFile(artifact, Buffer.from([0, 128, 255]));
    assert.notEqual(await sha256File(artifact), expected);
  } finally {
    await unlink(artifact);
    await rmdir(directory);
  }
});
