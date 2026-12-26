// Build the Windows app with TAURI_CONFIG identifier
// com.aspeed.ferry.verification.clientupdates and bundle.externalBin = [].
// FERRY_DESKTOP_VERIFICATION_EXE must point to that isolated executable.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { chromium } from 'playwright';

const identifier = 'com.aspeed.ferry.verification.clientupdates';
const executable = process.env.FERRY_DESKTOP_VERIFICATION_EXE;
assert.equal(process.platform, 'win32');
assert.ok(executable, 'isolated desktop executable required');
assert.ok((await readFile(executable)).includes(identifier), 'verification identifier missing from executable');

async function until(label, check) {
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    const result = await check();
    if (result) return result;
    await pause(100);
  }
  throw new Error(`Timed out: ${label}`);
}

async function listen(handler) {
  const server = createServer(handler);
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  return { server, url: `http://127.0.0.1:${server.address().port}` };
}

function fixture(name, beforeDocument, isFerry = true) {
  return listen(async (request, response) => {
    if (isFerry && request.url === '/api/status') {
      response.writeHead(200, { 'Content-Type': 'application/json' }).end('{"ok":true}');
      return;
    }
    if (request.url.startsWith('/api/')) {
      response.writeHead(404).end();
      return;
    }
    await beforeDocument?.();
    response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    response.end(`<h1>${name}</h1><textarea aria-label="Draft"></textarea>
      <script>
        window.addEventListener('client-shell:before-leave', event => {
          if (window.uploading) event.preventDefault();
        });
        window.addEventListener('beforeunload', event => {
          if (document.querySelector('textarea').value) event.preventDefault();
        });
      </script>`);
  });
}

const evidenceRoot = join(process.env.LOCALAPPDATA, 'ferry-verification', 'client-updates');
await mkdir(evidenceRoot, { recursive: true });
const preferences = join(process.env.LOCALAPPDATA, identifier, 'connection.json');
await rm(preferences, { force: true });
const profile = await mkdtemp(join(evidenceRoot, 'webview-'));
const services = [];
let app, browser;
try {
  const first = await fixture('First service');
  services.push(first.server);
  const second = await fixture('Second service');
  services.push(second.server);
  const offline = await listen(request => request.socket.destroy());
  services.push(offline.server);
  let delayedRequest = false;
  const delayedResponse = Promise.withResolvers();
  const delayed = await fixture('Delayed service', async () => {
    delayedRequest = true;
    await delayedResponse.promise;
  });
  services.push(delayed.server);
  const website = await fixture('Ordinary website', undefined, false);
  services.push(website.server);
  const endpoint = await listen();
  const port = endpoint.server.address().port;
  await new Promise(resolve => endpoint.server.close(resolve));
  app = spawn(executable, [], {
    windowsHide: true,
    stdio: 'ignore',
    env: {
      ...process.env,
      WEBVIEW2_USER_DATA_FOLDER: profile,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    },
  });
  const debugUrl = `http://127.0.0.1:${port}`;
  await until('WebView2 debugging endpoint', async () => {
    assert.equal(app.exitCode, null, 'desktop application exited');
    try { return (await fetch(`${debugUrl}/json/version`)).ok; }
    catch { return false; }
  });
  browser = await chromium.connectOverCDP(debugUrl);
  const pages = () => browser.contexts().flatMap(context => context.pages());
  const launcher = await until('desktop launcher', async () => {
    for (const page of pages()) if (await page.locator('#open').count()) return page;
  });
  const open = launcher.locator('#open');
  const error = launcher.locator('#connection-error');

  async function connect(url, confirmSwitch, afterClick) {
    await launcher.locator('#url').fill(url);
    if (confirmSwitch !== undefined) {
      await launcher.evaluate(answer => {
        window.confirmationCount = 0;
        window.confirm = () => { window.confirmationCount++; return answer; };
      }, confirmSwitch);
    }
    await open.evaluate(button => button.click());
    await afterClick?.();
    await launcher.waitForFunction(() => !document.querySelector('#open').disabled);
    if (confirmSwitch !== undefined) {
      assert.equal(await launcher.evaluate(() => window.confirmationCount), 1);
    }
  }

  await connect(first.url);
  assert.equal(await error.textContent(), '');
  const original = await until('first service', () => pages().find(page => page.url().startsWith(first.url)));
  const draft = original.getByRole('textbox', { name: 'Draft' });
  await draft.fill('keep this draft');
  await connect(second.url, false);
  assert.equal(await error.textContent(), '');
  assert.equal(await draft.inputValue(), 'keep this draft');
  console.log('PASS cancel retains the original document and draft');

  await connect(second.url, true);
  assert.ok(await error.textContent(), 'draft veto must reach the launcher');
  assert.equal(await draft.inputValue(), 'keep this draft');
  await draft.clear();
  await original.evaluate(() => { window.uploading = true; });
  await connect(second.url, true);
  assert.ok(await error.textContent(), 'upload veto must reach the launcher');
  assert.equal(await original.evaluate(() => window.uploading), true);
  await original.evaluate(() => { window.uploading = false; });
  console.log('PASS draft and upload vetoes retain the original document');

  await connect(second.url, true);
  assert.equal(await error.textContent(), '');
  const replacement = await until('second service', () => pages().find(page => page.url().startsWith(second.url)));
  await replacement.getByRole('heading', { name: 'Second service' }).waitFor();
  await until('original webview closed', () => original.isClosed());
  assert.equal(await replacement.evaluate(() => window.__CLIENT_SHELL__.kind), 'desktop');
  console.log('PASS confirmed service switch loads the replacement with desktop metadata');

  await connect(offline.url, true);
  assert.equal(replacement.isClosed(), false, 'failed destination closed the working webview');
  assert.ok(await error.textContent(), 'destination failure must reach the launcher');
  await replacement.getByRole('heading', { name: 'Second service' }).waitFor();
  assert.equal(JSON.parse(await readFile(preferences, 'utf8')).server_url, second.url);
  console.log('PASS failed destination retains the working webview');

  const recovery = replacement.locator('#recovery');
  await replacement.evaluate(() => document.body.insertAdjacentHTML('beforeend', '<div id="recovery" role="status">kept</div>'));
  await connect(website.url, true);
  assert.ok(await error.textContent(), 'an address without Ferry must be refused');
  assert.equal(await recovery.textContent(), 'kept', 'the working page was reloaded');
  assert.equal(JSON.parse(await readFile(preferences, 'utf8')).server_url, second.url);
  console.log('PASS an ordinary website does not replace the working webview');

  const newDraft = replacement.getByRole('textbox', { name: 'Draft' });
  await connect(delayed.url, true, async () => {
    await until('delayed target requested', () => delayedRequest);
    try {
      await newDraft.fill('draft created during loading', { timeout: 3000 });
    } finally {
      delayedResponse.resolve();
    }
  });
  assert.ok(await error.textContent(), 'a draft created during loading must veto the switch');
  assert.equal(await newDraft.inputValue(), 'draft created during loading');
  assert.equal(JSON.parse(await readFile(preferences, 'utf8')).server_url, second.url);
  console.log('PASS a draft created while the replacement loads still vetoes the switch');
} finally {
  await browser?.close().catch(() => {});
  app?.kill();
  for (const server of services) {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
  await rm(preferences, { force: true });
  await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
