// Nodes of the execution graph stay visible when two refreshes land in one frame.
// Renders the real component from source; losing the measured sizes hid them for good.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer } from 'vite';
import { launchBrowser, repo } from '../lib/env.mjs';

const entry = '/@id/execution-view-refresh.tsx';
const source = `
import "@xyflow/react/dist/style.css";
import { createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { Handle } from "@xyflow/react";
import { WorkflowExecutionView } from "/src/features/workflows/WorkflowExecutionView.tsx";
const nodeTypes = { workflow: ({ data }) => h("div", { style: { width: 200, height: 80 } },
  h(Handle, { type: "target", position: "left", id: "main:0" }), data.state, h(Handle, { type: "source", position: "right", id: "main:0" })) };
const graph = { nodes: ["a", "b"].map((id, index) => ({ id, name: id, type: "fixture", position: [index * 300, 0], parameters: {} })),
  connections: [{ from: { node: "a", port: "main", index: 0 }, to: { node: "b", port: "main", index: 0 } }] };
const root = createRoot(document.getElementById("root"));
window.draw = state => root.render(h(WorkflowExecutionView, { workspace: "w", execution: { id: "1", state }, graph, attempts: [{ node_id: "b", state }], nodeTypes }));
window.draw("running");`;
const cacheDir = await mkdtemp(join(tmpdir(), 'ferry-execution-view-'));
const server = await createServer({
  root: repo, cacheDir, logLevel: 'error',
  // Finding every dependency first avoids a page reload in the middle of the test.
  optimizeDeps: { entries: ['src/features/workflows/WorkflowExecutionView.tsx'], include: ['react', 'react-dom/client', '@xyflow/react'] },
  server: { host: '127.0.0.1', port: 0, hmr: false },
  plugins: [{
    name: 'execution-view-refresh',
    resolveId: id => id.endsWith('execution-view-refresh.tsx') ? '\0execution-view-refresh.tsx' : undefined,
    load: id => id === '\0execution-view-refresh.tsx' ? source : undefined,
    configureServer: vite => { vite.middlewares.use('/fixture', (_, response) => {
      response.setHeader('content-type', 'text/html');
      response.end(`<!doctype html><div id="root" style="width:1200px"></div><script type="module">window.$RefreshReg$=()=>{};window.$RefreshSig$=()=>value=>value;import("${entry}")</script>`);
    }); },
  }],
});
let browser;
try {
  await server.listen();
  browser = await launchBrowser();
  const page = await browser.newPage(), errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/fixture`);
  await page.locator('.react-flow__node').first().waitFor({ timeout: 90000 }).catch(error => { throw new Error(`${error.message}\n${errors.join('\n')}`); });
  let hidden = 0;
  const rounds = 80;
  for (let round = 0; round < rounds; round++) {
    await page.evaluate(async tasks => {
      const task = () => new Promise(done => { const { port1, port2 } = new MessageChannel(); port1.onmessage = done; port2.postMessage(0); });
      await new Promise(done => requestAnimationFrame(done)); await task();
      window.draw('running'); for (let count = 0; count < tasks; count++) await task(); window.draw('cancelled');
    }, round % 8);
    await page.waitForTimeout(80);
    if (await page.locator('.react-flow__node').evaluateAll(nodes => nodes.length !== 2 || nodes.some(node => getComputedStyle(node).visibility === 'hidden'))) hidden++;
  }
  assert.deepEqual(errors, []);
  assert.equal(hidden, 0, `nodes stayed hidden after ${hidden} of ${rounds} double refreshes`);
  console.log(`PASS nodes stay visible through ${rounds} double refreshes`);
} finally {
  await browser?.close();
  await server.close();
  await rm(cacheDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
