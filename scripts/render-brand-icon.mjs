// Draws the PNG master from public/brand/logo.svg. Needs the browser used by the e2e checks.
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchBrowser } from '../e2e/lib/env.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tile = readFileSync(join(root, 'public/brand/logo.svg'), 'utf8');

const browser = await launchBrowser();
try {
  const page = await browser.newPage({ viewport: { width: 1024, height: 1024 } });
  await page.setContent(`<style>*{margin:0}svg{display:block;width:1024px;height:1024px}</style>${tile}`);
  await page.screenshot({ path: join(root, 'public/brand/logo.png'), omitBackground: true });
} finally {
  await browser.close();
}
