// Checks src/data/features.ts, the list the landing page is built from:
//   node scripts/check-features.mjs        (runs before `npm run build`, as `prebuild`)
//
// Every entry needs a unique id usable as an anchor; its demo, when it has one, needs
// site/public/media/<demo>.webm and .mp4 and the poster docs/media/<demo>.png (the image the
// page serves); its docs page must exist in docs/en and docs/pt-BR; title, body and points
// need text in both languages, with 3 to 5 points and as many in each language; a snippet,
// when there is one, needs a title and code in both languages; its mode must be tui, cli or
// mcp, and every chapter needs a feature. The demo of each mode of the opening (`modeDemos`
// in src/i18n/landing.ts) needs the same three files as a feature's demo.
// Prints the problems and exits with 1 if there is any.
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

const LANGS = ['en', 'pt-br'];
const repo = fileURLToPath(new URL('../../', import.meta.url));
const exists = (file) => fs.existsSync(repo + file);
const filled = (value) => typeof value === 'string' && value.trim() !== '';

/** The files a demo needs that are missing (repo-relative paths; empty when it has all). */
export function missingDemoFiles(demo) {
  return [`site/public/media/${demo}.webm`, `site/public/media/${demo}.mp4`, `docs/media/${demo}.png`].filter(
    (file) => !exists(file),
  );
}

const MODES = ['tui', 'cli', 'mcp'];

/** The problems of the opening's demos, one per mode (empty when they are fine). */
export function checkHeroDemos(modeDemos) {
  return Object.entries(modeDemos).flatMap(([mode, demo]) => {
    if (!filled(demo)) return [`mode ${mode}: no demo`];
    return missingDemoFiles(demo).map((file) => `mode ${mode} demo "${demo}": missing ${file}`);
  });
}

/** The problems of the features' modes and of the chapters (each needs one feature at least). */
export function checkModes(features, chapters) {
  const problems = features
    .filter((feature) => !MODES.includes(feature.mode))
    .map((feature) => `${feature.id}: mode must be one of ${MODES.join(', ')}`);
  for (const chapter of chapters) {
    if (!features.some((feature) => feature.mode === chapter)) problems.push(`chapter ${chapter} has no features`);
  }
  return problems;
}

/** Returns the problems of a feature list as lines of text (empty when it is fine). */
export function checkFeatures(features) {
  const problems = [];
  const seen = new Set();
  for (const feature of features) {
    const { id, demo, docs } = feature;
    const say = (problem) => problems.push(`${id}: ${problem}`);

    if (seen.has(id)) say('the id is used more than once');
    seen.add(id);
    if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(id ?? '')) {
      say('the id must be lowercase letters, digits and dashes (it is the anchor /#id)');
    }

    if (demo !== undefined) {
      for (const file of missingDemoFiles(demo)) {
        say(`demo "${demo}": missing ${file}${file.endsWith('.png') ? ' (the poster)' : ''}`);
      }
    }

    if (!filled(docs)) {
      say('docs is empty');
    } else {
      for (const tree of ['en', 'pt-BR']) {
        const file = `docs/${tree}/${docs}.md`;
        if (!exists(file)) say(`docs "${docs}": missing ${file}`);
      }
    }

    for (const field of ['title', 'body']) {
      for (const lang of LANGS) {
        if (!filled(feature[field]?.[lang])) say(`${field} has no ${lang} text`);
      }
    }

    if (feature.snippet !== undefined) {
      if (!filled(feature.snippet.title)) say('snippet has no title');
      for (const lang of LANGS) {
        if (!filled(feature.snippet.code?.[lang])) say(`snippet has no ${lang} code`);
      }
    }

    const points = Object.fromEntries(LANGS.map((lang) => [lang, feature.points?.[lang]]));
    for (const lang of LANGS) {
      if (!Array.isArray(points[lang])) say(`points has no ${lang} list`);
    }
    if (LANGS.every((lang) => Array.isArray(points[lang]))) {
      const [en, pt] = LANGS.map((lang) => points[lang].length);
      if (en !== pt) say(`points has ${en} items in en and ${pt} in pt-br`);
      else if (en < 3 || en > 5) say(`points must have 3 to 5 items (en has ${en})`);
      for (const lang of LANGS) {
        if (!points[lang].every(filled)) say(`points has an empty item in ${lang}`);
      }
    }
  }
  return problems;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { chapters, features } = await import('../src/data/features.ts');
  const { modeDemos } = await import('../src/i18n/landing.ts');
  const problems = [...checkHeroDemos(modeDemos), ...checkModes(features, chapters), ...checkFeatures(features)];
  if (problems.length) {
    console.error(`check-features: ${problems.length} problem(s) in src/data/features.ts or src/i18n/landing.ts:`);
    for (const problem of problems) console.error(`  ${problem}`);
    process.exit(1);
  }
  console.log(`check-features: ${features.length} features, their chapters and the demos of the opening, all fine`);
}
