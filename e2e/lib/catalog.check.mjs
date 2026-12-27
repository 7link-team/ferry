// Keeps the end-to-end scripts in one place and runnable on every system.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import { test } from 'node:test';
import { BY_NAME, NEEDS, PARTS, SYSTEMS, find, root, scripts } from './catalog.mjs';
import { repo } from './env.mjs';

const all = scripts();
const text = path => readFileSync(join(root, path), 'utf8');

test('names are unique, so one name starts one script', () => {
  const twice = all.filter(script => all.some(other => other !== script && other.name === script.name));
  assert.deepEqual(twice.map(script => script.path), []);
  assert.equal(find('platform-ui').length, 1);
  assert(find('account/').length > 1);
  assert(find('ui').length > 20 && find('ui').every(script => script.name.endsWith('-ui')));
});

test('special cases name existing scripts', () => {
  for (const path of [...PARTS, ...Object.keys(SYSTEMS), ...Object.keys(BY_NAME), ...Object.values(NEEDS).flat()]) assert(existsSync(join(root, path)), path);
});

test('end-to-end scripts live here only', () => {
  const stray = readdirSync(join(repo, 'scripts')).filter(name => /^test-|-ui\.mjs$/.test(name) && name !== 'test-collect-contributions.py');
  assert.deepEqual(stray, [], 'move these to e2e/<category>/');
});

test('scripts for every system use the shared browser and program paths', () => {
  const problems = [];
  for (const { path, systems } of all.filter(script => /\.(mjs|py)$/.test(script.path) && script.systems.length === 3)) {
    text(path).split('\n').forEach((line, index) => {
      if (/chromium\.launch\(|channel: *['"]chrome['"]|Google\/Chrome/.test(line)) problems.push(`${path}:${index + 1} use launchBrowser()`);
      if (/target\/debug\/ferry-[a-z-]+\.exe['"]/.test(line)) problems.push(`${path}:${index + 1} use builtBinary()`);
      if (/path: *['"]\/tmp\//.test(line)) problems.push(`${path}:${index + 1} use evidence()`);
    });
  }
  assert.deepEqual(problems, []);
});

test('workflows, package scripts and these scripts point at files that exist', () => {
  const directory = join(repo, '.github/workflows');
  const sources = [...readdirSync(directory).map(name => join(directory, name)), join(repo, 'package.json'), ...scripts().map(script => join(root, script.path))];
  const missing = [];
  for (const file of sources)
    for (const [, path] of readFileSync(file, 'utf8').matchAll(/(?<![\w./-])(?:\.[\\/])?((?:e2e|scripts|\.github\/scripts)\/[\w./-]+\.(?:mjs|py|sh|ps1|swift)\b)/g))
      if (!existsSync(join(repo, path))) missing.push(`${basename(file)}: ${path}`);
  assert.deepEqual(missing, []);
});
