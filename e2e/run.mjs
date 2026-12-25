#!/usr/bin/env node
/**
 * Runs end-to-end scripts the same way on Windows, macOS and Linux.
 *
 *   npm run e2e -- --list                 every script, its systems and needs
 *   npm run e2e -- platform-ui            one script by name
 *   npm run e2e -- account shell          whole categories
 *   npm run e2e -- upgrade -- OLD NEW     arguments after `--` go to the script
 */
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { find, root, scripts } from './lib/catalog.mjs';
import { builtBinary, repo } from './lib/env.mjs';

const windows = process.platform === 'win32';
const args = process.argv.slice(2);
const split = args.indexOf('--');
const queries = split < 0 ? args : args.slice(0, split);
const passed = split < 0 ? [] : args.slice(split + 1);
const all = scripts();

if (!queries.length || queries.includes('--list')) {
  let category = '';
  for (const script of all) {
    if (script.category !== category) console.log(`\n${category = script.category}`);
    const notes = [script.systems.length < 3 && `only ${script.systems.join(', ')}`, ...script.needs.map(tool => `needs ${tool}`), script.byName && `by name only: ${script.byName}`].filter(Boolean);
    console.log(`  ${script.name}${notes.length ? `  (${notes.join('; ')})` : ''}`);
  }
  process.exit(0);
}

const works = (command, probe) => spawnSync(command, probe, { stdio: 'ignore', windowsHide: true }).status === 0;
const first = (candidates, what) => {
  const found = candidates.find(([command, probe]) => command && works(command, probe));
  if (!found) throw new Error(`${what} is required but was not found`);
  return found[0];
};
/** Git's own bash on Windows: `bash` on PATH may be WSL, which cannot see this checkout's programs. */
const gitBash = () => {
  const git = spawnSync('git', ['--exec-path'], { encoding: 'utf8', windowsHide: true }).stdout?.trim();
  return git ? resolve(dirname(dirname(dirname(git))), 'bin/bash.exe') : '';
};
const interpreters = {
  mjs: () => [process.execPath],
  py: () => [first([[process.env.PYTHON, ['--version']], ...(windows ? [['python', ['--version']]] : []), ['python3', ['--version']], ['python', ['--version']]], 'Python 3')],
  sh: () => [first([[windows ? gitBash() : '', ['--version']], ['bash', ['--version']]], 'bash')],
  ps1: () => [first([['pwsh', ['-NoProfile', '-Command', 'exit 0']], ['powershell', ['-NoProfile', '-Command', 'exit 0']]], 'PowerShell'), '-NoProfile', '-NonInteractive', ...(windows ? ['-ExecutionPolicy', 'Bypass'] : []), '-File'],
};

const env = { ...process.env, PYTHONUTF8: '1' };
for (const [name, key] of [['ferry-server', 'FERRY_BINARY'], ['ferry-runner', 'FERRY_RUNNER_BINARY'], ['ferry-sandbox', 'FERRY_SANDBOX_PATH']])
  if (!env[key] && existsSync(builtBinary(name))) env[key] = builtBinary(name);

env.RUNNER_BINARY ??= env.FERRY_RUNNER_BINARY; // the name some scripts read
if (!env.RUNNER_BINARY) delete env.RUNNER_BINARY;

const chosen = new Map();
for (const query of queries) {
  const found = find(query, all);
  if (!found.length) { console.error(`No script or category named "${query}". See: npm run e2e -- --list`); process.exit(2); }
  const category = found.length > 1;
  for (const script of found) chosen.set(script.path, category && script.byName ? { ...script, held: script.byName } : script);
}
const results = [];
for (const script of chosen.values()) {
  if (!script.systems.includes(process.platform)) { results.push(['SKIP', script.path, `only ${script.systems.join(', ')}`]); continue; }
  if (script.held) { results.push(['SKIP', script.path, script.held]); continue; }
  const missing = script.needs.find(tool => !works(tool, ['version']));
  if (missing) { results.push(['SKIP', script.path, `${missing} is not running`]); continue; }
  if (chosen.size > 1) console.log(`\n=== ${script.path}`);
  const [command, ...before] = interpreters[script.path.split('.').pop()]();
  const started = Date.now();
  const { status, error } = spawnSync(command, [...before, join(root, script.path), ...passed], { cwd: repo, env, stdio: 'inherit', windowsHide: true });
  results.push([status === 0 ? 'PASS' : 'FAIL', script.path, error?.message ?? `${Math.round((Date.now() - started) / 1000)}s`]);
}
if (chosen.size > 1 || results[0][0] === 'SKIP') console.log('\n' + results.map(row => row.join('  ')).join('\n'));
// A script asked for by itself that could not run is not a pass.
process.exit(results.some(([state]) => state === 'FAIL') || results.every(([state]) => state === 'SKIP') ? 1 : 0);
