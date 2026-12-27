/** Shared HTTP and path assertions for the real result review tests. */
import assert from 'node:assert/strict';
import { tmpdir } from 'node:os';
import { repo } from './env.mjs';

const normalize = value => value.replace(/\\+/g, '/').toLowerCase();
export function pathCheck(...directories) {
  const roots = [...directories, tmpdir(), repo].map(normalize);
  return (value, label) => {
    const normalized = normalize(typeof value === 'string' ? value : JSON.stringify(value));
    assert(!roots.some(root => normalized.includes(root)), label + ' exposed a local directory');
    // Also catch absolute paths outside the harness roots. Public API paths and ./output/ are allowed.
    assert(!/(?:\b[a-z]:\/[^/\s]|(?:^|[\s"'=])\/(?:tmp|private\/tmp|var\/folders|home|users)\/)/.test(normalized),
      label + ' exposed an absolute filesystem path');
    return value;
  };
}

export async function reviewRequest(origin, noPaths, path, expected, headers, options = {}) {
  const label = (options.method ?? 'GET') + ' ' + path;
  const response = await fetch(origin + '/api' + path, {
    ...options, headers: { ...headers, 'X-Ferry-Request': '1', ...options.headers },
    signal: AbortSignal.timeout(10000),
  }).catch(error => { throw new Error(label + ' got no answer', { cause: error }); });
  const body = await response.text();
  const data = response.headers.get('content-type')?.startsWith('application/json') ? JSON.parse(body) : body;
  noPaths(data, path);
  if (expected === undefined) assert(response.ok, label + ' HTTP ' + response.status);
  else assert.equal(response.status, expected, label);
  return data;
}
