import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';

export async function sha256File(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

export function appendNativeUserRows(records, rows) {
  for (const row of rows) {
    if (row.role !== 'user') continue;
    // A native JSONL line can produce multiple text blocks, including across
    // history pages. The API delivers them in (line_offset, block_no) order.
    records.set(row.line_offset, (records.get(row.line_offset) ?? '') + row.body);
  }
}

export function inspectNativeInputs(records, marker, expectedText, receiptOffset, queue) {
  const ordered = [...records];
  const matches = ordered.filter(([, text]) => text.includes(marker));
  const joinedDraft = matches.some(([, text]) => text.includes('draft-ferry-measure '));
  const contentMismatch = matches.some(([offset, text]) =>
    text !== expectedText || (receiptOffset != null && offset !== receiptOffset));
  // This lane starts empty. The primer and the two accepted queue items must
  // be its complete user transcript, including after the queue drains.
  const wrongQueue = queue != null && (queue.length !== records.size || queue.some((entry, index) => {
    const [offset, text] = ordered[index];
    return text !== entry.text || (entry.offset != null && offset !== entry.offset);
  }));
  return { count: matches.length, joinedDraft, contentMismatch, wrongQueue };
}
