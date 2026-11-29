// Renders every card in bench/cards/out/ to assets/<name>.png at 2x, corners transparent.
// Needs Chrome and puppeteer-core: cd bench/cards && npm i && node render.mjs
import { readdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import puppeteer from 'puppeteer-core';

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, 'out');
const assets = join(here, '..', '..', 'assets');
const chrome = process.env.CHROME || {
  win32: 'C:/Program Files/Google/Chrome/Application/chrome.exe',
  darwin: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
}[process.platform] || '/usr/bin/google-chrome';

const browser = await puppeteer.launch({ executablePath: chrome, headless: true });
const page = await browser.newPage();
await page.setViewport({ width: 1240, height: 900, deviceScaleFactor: 2 });
for (const file of readdirSync(out).filter((f) => f.endsWith('.html'))) {
  await page.goto(pathToFileURL(join(out, file)).href, { waitUntil: 'networkidle0' });
  await page.evaluate(() => document.fonts.ready);
  const card = await page.$('.card');
  const name = file.replace(/\.html$/, '');
  await card.screenshot({ path: join(assets, `${name}.png`), omitBackground: true });
  console.log('wrote', `assets/${name}.png`);
}
await browser.close();
