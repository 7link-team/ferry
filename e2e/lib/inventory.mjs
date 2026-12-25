/** Every HTTP route and a well-formed body for each, read from the current source. */
import { spawnSync } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { python, repo } from './env.mjs';

export async function inventory(directory) {
  const run = (script, ...args) => {
    const { status, stderr, error } = spawnSync(python, ['-I', fileURLToPath(new URL(script, import.meta.url)), ...args], { encoding: 'utf8', windowsHide: true });
    if (status !== 0) throw new Error(`${script}: ${error?.message ?? stderr}`);
  };
  const output = join(directory, 'inventory');
  run('extract-inventory.py', repo, output);
  run('synth-bodies.py', join(repo, 'crates/server/src/platform_tools_catalog.json'), join(output, 'synth-bodies.json'));
  const json = async name => JSON.parse(await readFile(join(output, name), 'utf8'));
  return { routes: await json('routes.json'), bodies: await json('synth-bodies.json') };
}
