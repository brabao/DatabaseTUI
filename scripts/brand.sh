#!/usr/bin/env bash
# Regenerates the raster brand assets in assets/brand/ from the SVG sources:
#   favicon.ico (16, 32, 48)  <- favicon.svg
#   apple-touch-icon.png (180) <- logo.svg, full bleed (the OS rounds the corners)
#   social-preview.png (1280x640) <- logo-wordmark.svg + the README's tagline in Inter
# and copies the files the site serves as they are (favicons, social preview) to site/public/.
# Needs Node with Playwright (Chromium), ImageMagick, and the Inter font installed.
# The output is deterministic: running it twice leaves the files unchanged.
# Usage: scripts/brand.sh
set -euo pipefail

cd "$(dirname "$0")/.."
dir="$PWD/assets/brand"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

for tool in node convert; do
  command -v "$tool" >/dev/null || { echo "brand.sh: '$tool' not found" >&2; exit 1; }
done
if command -v fc-list >/dev/null && ! fc-list : family | grep -x 'Inter' >/dev/null; then
  echo "brand.sh: the Inter font is not installed (needed by social-preview.png)" >&2
  exit 1
fi
# Playwright may be installed globally (npm i -g playwright).
NODE_PATH="${NODE_PATH:+$NODE_PATH:}$(npm root -g 2>/dev/null || true)"
export NODE_PATH

node - "$dir" "$tmp" <<'JS'
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const [dir, tmp] = process.argv.slice(2);
const url = (f) => 'file://' + path.join(dir, f);

// Each job: an HTML page rendered at an exact size into one PNG.
async function shot(browser, { html, width, height, out, transparent = false }) {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 1 });
  const file = path.join(tmp, path.basename(out) + '.html');
  fs.writeFileSync(file, `<!doctype html><meta charset="utf-8"><style>
    html, body { margin: 0; width: ${width}px; height: ${height}px; overflow: hidden; }
    ${transparent ? 'html, body { background: transparent; }' : ''}
  </style>${html}`);
  await page.goto('file://' + file);
  await page.evaluate(() => document.fonts.ready);
  await page.evaluate(() => Promise.all([...document.images].map((i) => i.decode())));
  await page.screenshot({ path: out, omitBackground: transparent });
  await page.close();
}

// The README's tagline, on two lines, with the three ways to use it highlighted.
const phrase = 'A complete <b>SQL IDE</b> for your terminal,<br>a <b>CLI</b> for your scripts and an <b>MCP server</b> for your AI.';
const social = `<style>
  body { background: #0b0d12; position: relative; font-family: 'Inter', sans-serif; }
  .grid { position: absolute; inset: 0;
    background-image:
      linear-gradient(rgba(122,162,247,.09) 1px, transparent 1px),
      linear-gradient(90deg, rgba(122,162,247,.09) 1px, transparent 1px);
    background-size: 40px 40px; background-position: center center;
    -webkit-mask-image: radial-gradient(ellipse 60% 70% at 50% 50%, #000 20%, transparent 100%); }
  .halo { position: absolute; left: 50%; top: 290px; width: 1000px; height: 460px;
    transform: translate(-50%, -50%);
    background: radial-gradient(ellipse at center, rgba(86,182,194,.16), rgba(122,162,247,.06) 45%, transparent 70%); }
  .rule { position: absolute; left: 50%; top: 318px; width: 120px; height: 2px; transform: translateX(-50%);
    background: linear-gradient(90deg, transparent, #56b6c2, #7aa2f7, transparent); }
  .wm { position: absolute; left: 50%; top: 228px; height: 132px; transform: translate(-50%, -50%); }
  .phrase { position: absolute; left: 0; right: 0; top: 346px; text-align: center;
    color: #d0d4dc; font-size: 36px; font-weight: 500; line-height: 1.45; letter-spacing: -0.01em; }
  .phrase b { color: #56b6c2; font-weight: 600; }
</style>
<div class="grid"></div><div class="halo"></div>
<img class="wm" src="${url('logo-wordmark.svg')}">
<div class="rule"></div>
<div class="phrase">${phrase}</div>`;

(async () => {
  const browser = await chromium.launch();
  for (const s of [16, 32, 48]) {
    await shot(browser, {
      html: `<img src="${url('favicon.svg')}" width="${s}" height="${s}" style="display:block">`,
      width: s, height: s, out: path.join(tmp, `favicon-${s}.png`), transparent: true,
    });
  }
  // Full bleed (square tile): iOS and Android apply their own rounded mask.
  const square = fs.readFileSync(path.join(dir, 'logo.svg'), 'utf8').replace(/ rx="5[56]"/g, '')
    .replace(/<rect [^>]*bgedge[^>]*\/>/, '');  // no rim either
  const squareUrl = 'data:image/svg+xml;base64,' + Buffer.from(square).toString('base64');
  await shot(browser, {
    html: `<img src="${squareUrl}" width="180" height="180" style="display:block">`,
    width: 180, height: 180, out: path.join(dir, 'apple-touch-icon.png'),
  });
  await shot(browser, { html: social, width: 1280, height: 640, out: path.join(dir, 'social-preview.png') });
  await browser.close();
})().catch((e) => { console.error(e); process.exit(1); });
JS

convert "$tmp/favicon-16.png" "$tmp/favicon-32.png" "$tmp/favicon-48.png" -strip "$dir/favicon.ico"
echo "brand.sh: wrote favicon.ico, apple-touch-icon.png and social-preview.png in assets/brand/"

# The site serves these from site/public/ (site/scripts/brand-copies.test.mjs checks the copies).
public="$PWD/site/public"
mkdir -p "$public"
for f in favicon.svg favicon.ico apple-touch-icon.png social-preview.png; do
  cp "$dir/$f" "$public/$f"
done
echo "brand.sh: copied the favicons and social-preview.png to site/public/"
