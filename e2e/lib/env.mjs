/** What differs between Windows, macOS and Linux, kept in one place for every script. */
import { mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'node:net';

export const repo = fileURLToPath(new URL('../..', import.meta.url));

const OVERRIDES = { 'ferry-server': 'FERRY_BINARY', 'ferry-runner': 'FERRY_RUNNER_BINARY', 'ferry-sandbox': 'FERRY_SANDBOX_PATH' };
/** A built program (`ferry-server`, `ferry-runner`, `ferry-sandbox`), or the one its environment variable names. */
export const builtBinary = name => resolve(process.env[OVERRIDES[name]] || join(repo, 'target/debug', name + (process.platform === 'win32' ? '.exe' : '')));

/** Python 3, under the name each system gives it. */
export const python = process.env.PYTHON || process.env.PYTHON_BINARY || (process.platform === 'win32' ? 'python' : 'python3');

/** Screenshots and reports of a run, outside the repository; FERRY_E2E_OUTPUT moves them. */
export async function evidence(name) {
  const directory = resolve(process.env.FERRY_E2E_OUTPUT || join(process.env.LOCALAPPDATA || tmpdir(), 'ferry-verification'), name);
  await mkdir(directory, { recursive: true });
  return directory;
}

/**
 * Chromium on any system: PLAYWRIGHT_CHROME_PATH, then FERRY_BROWSER_CHANNEL,
 * then Playwright's own browser, then an installed Chrome or Edge.
 */
export async function launchBrowser(options = {}) {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const settings = { headless: true, ...options };
  if (process.env.PLAYWRIGHT_CHROME_PATH) return chromium.launch({ ...settings, executablePath: process.env.PLAYWRIGHT_CHROME_PATH });
  if (process.env.FERRY_BROWSER_CHANNEL) return chromium.launch({ ...settings, channel: process.env.FERRY_BROWSER_CHANNEL });
  let failure;
  for (const channel of [undefined, 'chrome', 'msedge']) {
    try { return await chromium.launch({ ...settings, ...(channel ? { channel } : {}) }); } catch (error) { failure ??= error; }
  }
  throw new Error(`No browser started: run \`npx playwright install chromium\` or set PLAYWRIGHT_CHROME_PATH.\n${failure.message}`);
}

/** The built web interface on a free port, for scripts that stub the API; `given` is an already running page. */
export async function servePage(given) {
  if (given) return { origin: given, close: async () => {} };
  const { preview } = await import('vite');
  const server = await preview({ root: repo, preview: { host: '127.0.0.1', port: 0, open: false }, logLevel: 'error' });
  return { origin: `http://127.0.0.1:${server.httpServer.address().port}`, close: () => server.close() };
}

const givenPorts = new Set();
/**
 * A free port on this computer, never the same one twice in a process: the
 * system may offer a port again as soon as it is released, before the server
 * it was meant for listens on it.
 */
export async function freePort(address = '127.0.0.1') {
  for (;;) {
    const server = createServer();
    await new Promise((done, fail) => server.once('error', fail).listen(0, address, done));
    const { port } = server.address();
    await new Promise(done => server.close(done));
    if (!givenPorts.has(port)) { givenPorts.add(port); return port; }
  }
}
