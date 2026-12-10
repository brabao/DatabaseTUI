// Checks the built landing pages in a real browser: node scripts/check-landing.mjs
// (part of `npm run check`; run after `npm run build`).
//
// Serves dist/ with `astro preview` and opens /DatabaseTUI/ and /DatabaseTUI/pt-br/ in
// Playwright's Chromium. For each page:
//   - at 390×844 nothing is wider than the screen (scrollWidth <= 390);
//   - every <video> has a poster and a WebM and an MP4 <source>, all served, and its
//     controls in the markup (so it can be played without JavaScript or when autoplay is
//     refused);
//   - a demo on screen plays by itself and hides its controls while it plays, showing a pause
//     button instead; the button pauses it, brings the controls back, and the demo stays
//     paused after it leaves the screen and comes back;
//   - with prefers-reduced-motion: reduce, after scrolling the whole page, every video is
//     still paused;
//   - right after the opening come the chapters of src/data/features.ts (`chapters`), each
//     followed by the sections of its features in the list's order; no id repeats; the
//     description is the landing page's;
//   - the page has the right `lang`, and none of the other language's phrases of
//     src/i18n/landing.ts and src/data/features.ts.
// Prints the problems and exits with 1 if there is any.
import { spawn } from 'node:child_process';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import { chapters, features } from '../src/data/features.ts';
import { landing } from '../src/i18n/landing.ts';

const site = fileURLToPath(new URL('../', import.meta.url));
const PAGES = [
  { locale: 'en', path: '/DatabaseTUI/', lang: 'en', other: 'pt-br' },
  { locale: 'pt-br', path: '/DatabaseTUI/pt-br/', lang: 'pt-BR', other: 'en' },
];

/** The texts of a locale that differ from the other locale's text in the same place. */
export function phrases(locale, other) {
  const found = [];
  const walk = (a, b, key) => {
    if (typeof a === 'function') return walk(a(21, 21), b(21, 21));
    // A mode's title is the phrase in three pieces (before, highlight, after): the page shows
    // them joined, and a piece alone ("A ") is no phrase.
    if (key === 'title' && Array.isArray(a)) return walk(a.join(''), b?.join(''));
    if (typeof a === 'string') {
      if (a !== b && a.trim()) found.push(a);
      return;
    }
    if (a && typeof a === 'object') for (const key of Object.keys(a)) walk(a[key], b?.[key], key);
  };
  walk(landing[locale], landing[other]);
  for (const feature of features) {
    for (const field of ['title', 'body', 'points']) walk(feature[field][locale], feature[field][other]);
  }
  // Text between backticks is shown as code: compare what is on the page.
  return [...new Set(found.map((text) => text.replaceAll('`', '')))];
}

const freePort = () =>
  new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });

async function preview() {
  const port = await freePort();
  const child = spawn(process.execPath, ['node_modules/astro/bin/astro.mjs', 'preview', '--ignore-lock', '--host', '127.0.0.1', '--port', String(port)], {
    cwd: site,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, ASTRO_TELEMETRY_DISABLED: '1' },
  });
  let log = '';
  child.stdout.on('data', (d) => (log += d));
  child.stderr.on('data', (d) => (log += d));
  const origin = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) {
    if (child.exitCode !== null) throw new Error(`astro preview exited:\n${log}`);
    try {
      if ((await fetch(`${origin}/DatabaseTUI/`)).ok) return { origin, stop: () => child.kill() };
    } catch {
      // not listening yet
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  child.kill();
  throw new Error(`astro preview did not answer:\n${log}`);
}

/** Scrolls the page from top to bottom, stopping on each screen. */
async function scrollThrough(page) {
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  const step = page.viewportSize().height * 0.6;
  for (let y = 0; y <= height; y += step) {
    await page.evaluate((top) => window.scrollTo(0, top), y);
    await page.waitForTimeout(60);
  }
  await page.waitForTimeout(400);
}

async function checkPage(browser, origin, { locale, path, lang, other }) {
  const problems = [];
  const say = (problem) => problems.push(`${path}: ${problem}`);
  const url = origin + path;

  // Phone width.
  {
    const context = await browser.newContext({ viewport: { width: 390, height: 844 } });
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'load' });
    await scrollThrough(page);
    const width = await page.evaluate(() => document.documentElement.scrollWidth);
    if (width > 390) say(`at 390 px the page is ${width} px wide`);
    await context.close();
  }

  // Markup, with JavaScript off: what a reader without it gets.
  {
    const context = await browser.newContext({ javaScriptEnabled: false });
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'load' });
    const videos = await page.$$eval('video', (list) =>
      list.map((video) => ({
        poster: video.getAttribute('poster') ?? '',
        controls: video.hasAttribute('controls'),
        sources: [...video.querySelectorAll('source')].map((s) => ({ type: s.type, src: s.getAttribute('src') ?? '' })),
      })),
    );
    if (videos.length === 0) say('no <video> at all');
    const urls = new Set();
    videos.forEach((video, i) => {
      const name = `video ${i + 1}`;
      if (!video.poster) say(`${name} has no poster`);
      else urls.add(video.poster);
      if (!video.controls) say(`${name} has no controls in the markup`);
      for (const type of ['video/webm', 'video/mp4']) {
        const source = video.sources.find((s) => s.type === type && s.src);
        if (!source) say(`${name} has no <source type="${type}">`);
        else urls.add(source.src);
      }
    });
    for (const file of urls) {
      const response = await fetch(new URL(file, url), { method: 'HEAD' });
      if (!response.ok) say(`${file} answers ${response.status}`);
    }

    const htmlLang = await page.getAttribute('html', 'lang');
    if (htmlLang !== lang) say(`<html lang="${htmlLang}">, expected "${lang}"`);

    const ids = await page.$$eval('[id]', (list) => list.map((el) => el.id));
    const repeated = [...new Set(ids.filter((id, i) => ids.indexOf(id) !== i))];
    if (repeated.length) say(`ids used more than once: ${repeated.join(', ')}`);
    // The chapters in their order, each one followed by the sections of its features.
    const sections = await page.$$eval('section.chapter[id], section.feature[id]', (list) => list.map((el) => el.id));
    const expected = chapters.flatMap((mode) => [mode, ...features.filter((f) => f.mode === mode).map((f) => f.id)]);
    if (sections.join() !== expected.join()) {
      say(`the chapters and sections are ${sections.join(', ')}; expected ${expected.join(', ')}`);
    }
    const first = await page.$eval('.hero', (el) => el.nextElementSibling?.id ?? '');
    if (first !== expected[0]) say(`the section right after the opening is #${first}, not #${expected[0]}`);
    const description = await page.getAttribute('meta[name="description"]', 'content');
    if (description !== landing[locale].description) say(`the description is "${description}"`);

    const text = await page.evaluate(() => {
      const body = document.body.cloneNode(true);
      for (const el of body.querySelectorAll('script, style')) el.remove();
      const attributes = [...document.querySelectorAll('*')].flatMap((el) =>
        [...el.attributes].filter((a) => !['class', 'style', 'src', 'href', 'd'].includes(a.name)).map((a) => a.value),
      );
      return [document.title, body.textContent.replace(/\s+/g, ' '), ...attributes].join('\n');
    });
    for (const phrase of phrases(other, locale)) {
      if (text.includes(phrase.replace(/\s+/g, ' '))) say(`has the ${other} text "${phrase}"`);
    }
    await context.close();
  }

  // Autoplay: a demo on screen plays, without its controls.
  {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'load' });
    const target = `#${features.find((f) => f.demo).id} video`;
    try {
      await page.locator(target).scrollIntoViewIfNeeded({ timeout: 5000 });
      await page.waitForFunction((sel) => !document.querySelector(sel).paused, target, { timeout: 8000 });
      await page.waitForTimeout(300);
      if (await page.$eval(target, (video) => video.controls)) say(`${target} keeps its controls while it plays`);
    } catch {
      say(`${target} does not play when it is on screen`);
    }
    // The pause button: it shows while the demo plays by itself, and pausing holds the demo.
    const pause = page.locator(target).locator('xpath=..').locator('.demo-pause');
    if (!(await pause.isVisible())) say(`${target} has no visible pause button while it plays`);
    else {
      await pause.click();
      await page.waitForTimeout(300);
      const state = await page.$eval(target, (video) => ({ paused: video.paused, controls: video.controls }));
      if (!state.paused) say(`${target} still plays after its pause button`);
      if (!state.controls) say(`${target} has no controls after its pause button`);
      if (await pause.isVisible()) say(`${target} still shows its pause button when paused`);
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.waitForTimeout(500);
      await page.locator(target).scrollIntoViewIfNeeded();
      await page.waitForTimeout(800);
      if (!(await page.$eval(target, (video) => video.paused))) say(`${target} plays again by itself after the reader paused it`);
    }
    await context.close();
  }

  // Reduced motion: nothing plays by itself.
  {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'load' });
    await scrollThrough(page);
    const playing = await page.$$eval('video', (list) => list.filter((v) => !v.paused).length);
    if (playing) say(`with reduced motion, ${playing} video(s) play after scrolling`);
    const bare = await page.$$eval('video', (list) => list.filter((v) => !v.controls).length);
    if (bare) say(`with reduced motion, ${bare} video(s) have no controls`);
    await context.close();
  }

  return problems;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const server = await preview();
  const browser = await chromium.launch();
  let problems = [];
  try {
    for (const page of PAGES) problems = problems.concat(await checkPage(browser, server.origin, page));
  } finally {
    await browser.close();
    server.stop();
  }
  if (problems.length) {
    console.error(`check-landing: ${problems.length} problem(s):`);
    for (const problem of problems) console.error(`  ${problem}`);
    process.exit(1);
  }
  console.log(`check-landing: ${PAGES.length} landing pages, ${features.length} features each, all fine`);
}
