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
//     src/i18n/landing.ts and src/data/features.ts;
//   - the opening: its <h1> is the TUI phrase and stays so; three tabs (TUI, CLI, MCP) and
//     three panels, of which only the TUI one shows without JavaScript, where the tabs are
//     links to #tui, #cli and #mcp; the phrase moves on to the CLI by itself, but not while
//     the opening is off screen, and stops for good on a click or the arrow keys; the hidden
//     panels' videos are paused and not loaded; with reduced motion nothing moves by itself
//     and a tab switches at once; at 390 px nothing gets wider and the phrase keeps its
//     height while it changes.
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

const MODES = ['tui', 'cli', 'mcp'];
/** The phrase of a mode, as the page shows it. */
const phraseOf = (locale, mode) => landing[locale].modes[mode].title.join('');

/** What the opening shows now: the animated phrase, the selected tab, the visible panel. */
const heroState = (page) =>
  page.evaluate(() => ({
    h1: document.querySelector('.hero h1').textContent.trim(),
    phrase: document.querySelector('.hero-phrase .now')?.textContent.trim() ?? '',
    tab: document.querySelector('.hero [role=tab][aria-selected=true]')?.dataset.mode ?? '',
    panels: [...document.querySelectorAll('.hero [role=tabpanel]')].filter((p) => !p.hidden).map((p) => p.dataset.mode),
  }));

/** The opening's tabs: the markup, the rotation and the ways it stops. */
async function checkHero(browser, url, locale, say) {
  const tagline = phraseOf(locale, 'tui');
  const open = async (options = {}) => {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, ...options });
    const page = await context.newPage();
    page.setDefaultTimeout(5000);
    await page.goto(url, { waitUntil: 'load' });
    return { context, page };
  };
  const shows = (state, mode, when) => {
    if (state.phrase !== phraseOf(locale, mode)) say(`opening ${when}: the phrase is "${state.phrase}", not the ${mode} one`);
    if (state.tab !== mode) say(`opening ${when}: the selected tab is "${state.tab}", not ${mode}`);
    if (state.panels.join() !== mode) say(`opening ${when}: the visible panels are "${state.panels.join()}", not ${mode}`);
    if (state.h1 !== tagline) say(`opening ${when}: the <h1> is "${state.h1}"`);
  };

  // Each check in its own browser context, side by side; one that cannot go on (a tab that is
  // not there) is a problem, not a crash.
  const attempt = (name, check) =>
    check().catch((error) => say(`opening, ${name}: ${error.message.split('\n')[0]}`));
  await Promise.all([
    // Without JavaScript: the <h1>, plain links to the chapters (the script makes them tabs),
    // only the TUI panel.
    attempt('without JavaScript', async () => {
      const { context, page } = await open({ javaScriptEnabled: false });
      const state = await heroState(page);
      if (state.h1 !== tagline) say(`opening: the <h1> is "${state.h1}", not "${tagline}"`);
      const tabs = await page.$$eval('.hero .mode-tab', (list) => list.map((a) => [a.dataset.mode, a.getAttribute('href')]));
      if (tabs.map(([m]) => m).join() !== MODES.join()) say(`opening: the tabs are ${tabs.map(([m]) => m).join(', ')}`);
      for (const [mode, href] of tabs) if (href !== `#${mode}`) say(`opening: without JavaScript the ${mode} tab points to ${href}`);
      const panels = await page.$$eval('.hero .mode-panel', (list) => list.map((p) => p.dataset.mode));
      if (panels.join() !== MODES.join()) say(`opening: the panels are ${panels.join(', ')}`);
      const visible = await page.$$eval('.hero .mode-panel', (list) =>
        list.filter((p) => p.getClientRects().length).map((p) => p.dataset.mode),
      );
      if (visible.join() !== 'tui') say(`opening: without JavaScript the visible panels are "${visible.join()}"`);
      if (!(await page.isVisible('.hero h1'))) say('opening: without JavaScript the <h1> is not visible');
      if (await page.isVisible('.hero-phrase')) say('opening: without JavaScript the animated phrase shows too');
      await context.close();
    }),

    // The rotation: TUI for a while, then the CLI; the hidden panels do not load or play.
    attempt('rotation', async () => {
      // Timed from before the page is requested: the rotation starts when the script runs,
      // which can be well before `load` on a busy machine, so a slow page only makes the
      // measured hold longer, never shorter.
      const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
      const page = await context.newPage();
      page.setDefaultTimeout(5000);
      const asked = Date.now();
      await page.goto(url, { waitUntil: 'load' });
      const hidden = await page.$$eval('.hero [role=tabpanel][hidden] video', (list) =>
        list.map((v) => ({ paused: v.paused, preload: v.getAttribute('preload') })),
      );
      if (hidden.length !== 2) say(`opening: ${hidden.length} hidden panel video(s) at load, expected 2`);
      for (const v of hidden) if (!v.paused || v.preload !== 'none') say(`opening: a hidden panel's video is ${v.paused ? '' : 'playing, '}preload="${v.preload}"`);
      try {
        await page.waitForFunction(([p]) => document.querySelector('.hero-phrase .now')?.textContent.trim() !== p, [tagline], { timeout: 12000, polling: 50 });
        const held = Date.now() - asked;
        if (held < 4800) say(`opening: the TUI phrase starts to change after ${held} ms, before its 5 s hold`);
        await page.waitForFunction((p) => document.querySelector('.hero-phrase .now')?.textContent.trim() === p, phraseOf(locale, 'cli'), { timeout: 6000 });
      } catch {
        // reported below
      }
      shows(await heroState(page), 'cli', 'after the first turn');
      await context.close();
    }),

    attempt('click', async () => {
      const { context, page } = await open();
      await page.click('.hero [role=tab][data-mode=mcp]');
      await page.waitForTimeout(200);
      shows(await heroState(page), 'mcp', 'right after a click on MCP');
      await page.waitForTimeout(7000);
      shows(await heroState(page), 'mcp', '7 s after a click on MCP');
      await context.close();
    }),

    // The keyboard: the right arrow on the TUI tab selects the CLI, and the rotation stops.
    attempt('keyboard', async () => {
      const { context, page } = await open();
      await page.focus('.hero [role=tab][data-mode=tui]');
      await page.keyboard.press('ArrowRight');
      await page.waitForTimeout(200);
      shows(await heroState(page), 'cli', 'after the right arrow');
      const focused = await page.evaluate(() => document.activeElement?.dataset?.mode ?? '');
      if (focused !== 'cli') say(`opening: after the right arrow the focus is on "${focused}"`);
      await page.waitForTimeout(7000);
      shows(await heroState(page), 'cli', '7 s after the right arrow');
      await context.close();
    }),

    // Off screen the rotation waits.
    attempt('off screen', async () => {
      const { context, page } = await open();
      await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
      await page.waitForTimeout(7000);
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.waitForTimeout(150);
      shows(await heroState(page), 'tui', 'after 7 s off screen');
      await context.close();
    }),

    // Reduced motion: no rotation; a tab switches at once.
    attempt('reduced motion', async () => {
      const { context, page } = await open({ reducedMotion: 'reduce' });
      await page.waitForTimeout(7000);
      shows(await heroState(page), 'tui', 'after 7 s with reduced motion');
      await page.click('.hero [role=tab][data-mode=cli]');
      await page.waitForTimeout(50);
      shows(await heroState(page), 'cli', 'right after a click on CLI with reduced motion');
      await context.close();
    }),

    // 390 px: no wider than the screen, and the phrase and what follows it keep their place.
    attempt('390 px', async () => {
      const { context, page } = await open({ viewport: { width: 390, height: 844 } });
      const measure = () =>
        page.evaluate(() => ({
          width: document.documentElement.scrollWidth,
          phrase: document.querySelector('.hero-phrase')?.getBoundingClientRect().height ?? 0,
          tabs: document.querySelector('.hero [role=tablist]')?.getBoundingClientRect().top ?? 0,
        }));
      const seen = [];
      for (const wait of [500, 5400, 6000]) {
        await page.waitForTimeout(wait);
        seen.push(await measure());
      }
      for (const m of seen) if (m.width > 390) say(`opening at 390 px: the page is ${m.width} px wide during the rotation`);
      if (new Set(seen.map((m) => Math.round(m.phrase))).size > 1) say(`opening at 390 px: the phrase's height changes (${seen.map((m) => m.phrase).join(', ')})`);
      if (new Set(seen.map((m) => Math.round(m.tabs))).size > 1) say(`opening at 390 px: the tabs move (${seen.map((m) => m.tabs).join(', ')})`);
      await context.close();
    }),
  ]);
}

async function checkPage(browser, origin, { locale, path, lang, other }) {
  const problems = [];
  const say = (problem) => problems.push(`${path}: ${problem}`);
  const url = origin + path;

  await checkHero(browser, url, locale, say);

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
