// Draws the PNG masters from public/brand/logo.svg. Needs the browser used by the e2e checks.
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchBrowser } from '../e2e/lib/env.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tile = readFileSync(join(root, 'public/brand/logo.svg'), 'utf8');
// Phones cut their own corners: fill the square and leave the frame out.
const square = tile.replace(/\n *<rect id="frame"[^>]*>/, '').replace(' clip-path="url(#tile)"', '');
if (square.length === tile.length || square.includes('frame') || square.includes('url(#tile)')) throw new Error('Unexpected logo.svg');

const browser = await launchBrowser();
try {
  for (const [file, size, svg] of [
    ['public/brand/logo.png', 1024, tile],
    ['mobile/brand/icon.png', 1024, square],
    ['mobile/brand/splash.png', 512, tile],
  ]) {
    const page = await browser.newPage({ viewport: { width: size, height: size } });
    await page.setContent(`<style>*{margin:0}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`);
    await page.screenshot({ path: join(root, file), omitBackground: true });
    await page.close();
  }
} finally {
  await browser.close();
}
