// Checks the internal links of a built site: node scripts/check-links.mjs <dist>
//
// For every .html file in <dist>, every href/src that starts with `/` must start with the
// base (/DatabaseTUI/) and point at a file in <dist> (`x/` means `x/index.html`), and every
// `#id` (in such a link or alone, for the same page) must be an id in the target page.
// Relative links and absolute URLs of the site itself (https://brabao.github.io/DatabaseTUI/)
// are resolved to such paths and checked the same way.
// Prints the problems and exits with 1 if there is any.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const BASE = '/DatabaseTUI/';
const ORIGIN = 'https://brabao.github.io';

const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'" };
const unescapeHtml = (s) =>
  s.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (m, e) => {
    if (e[0] === '#') return String.fromCodePoint(e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : +e.slice(1));
    return ENTITIES[e.toLowerCase()] ?? m;
  });

const decode = (s) => {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
};

function htmlFiles(dir) {
  return fs.readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((e) => e.isFile() && e.name.endsWith('.html'))
    .map((e) => path.join(e.parentPath, e.name));
}

/** Returns the problems found in `dist` as lines of text (empty when every link is fine). */
export function checkLinks(dist) {
  const root = path.resolve(dist);
  const idCache = new Map();
  const idsOf = (file) => {
    if (!idCache.has(file)) {
      const html = fs.readFileSync(file, 'utf8');
      idCache.set(file, new Set([...html.matchAll(/\sid=(?:"([^"]*)"|'([^']*)')/g)].map((m) => unescapeHtml(m[1] ?? m[2]))));
    }
    return idCache.get(file);
  };

  const problems = [];
  for (const file of htmlFiles(root).sort()) {
    const where = path.relative(root, file);
    // The page's own URL: dist/en/a/index.html is served at /DatabaseTUI/en/a/.
    const pageUrl = new URL(BASE + where.split(path.sep).join('/').replace(/(^|\/)index\.html$/, '$1'), ORIGIN);
    const html = fs.readFileSync(file, 'utf8');
    for (const m of html.matchAll(/\s(?:href|src)=(?:"([^"]*)"|'([^']*)')/g)) {
      let value = unescapeHtml(m[1] ?? m[2]);
      if (value.startsWith(ORIGIN + '/')) {
        value = value.slice(ORIGIN.length);
      } else if (value && !/^([a-z][a-z0-9+.-]*:|\/|#)/i.test(value)) {
        const url = new URL(value, pageUrl);
        value = url.pathname + url.search + url.hash;
      }
      let target;
      let hash = '';
      if (value.startsWith('#')) {
        if (value === '#') continue;
        target = file;
        hash = value.slice(1);
      } else if (value.startsWith('/') && !value.startsWith('//')) {
        if (!value.startsWith(BASE)) {
          problems.push(`${where}: ${value} is outside ${BASE}`);
          continue;
        }
        const cut = value.search(/[?#]/);
        const pathPart = cut < 0 ? value : value.slice(0, cut);
        const hashAt = value.indexOf('#');
        hash = hashAt < 0 ? '' : value.slice(hashAt + 1);
        let rel = decode(pathPart.slice(BASE.length));
        if (rel === '' || rel.endsWith('/')) rel += 'index.html';
        target = path.join(root, rel);
        if (!target.startsWith(root + path.sep) || !fs.existsSync(target) || !fs.statSync(target).isFile()) {
          problems.push(`${where}: ${value} does not exist (${path.relative(root, target)})`);
          continue;
        }
      } else {
        continue;
      }
      if (hash && target.endsWith('.html') && !idsOf(target).has(decode(hash))) {
        problems.push(`${where}: ${value} has no id "${decode(hash)}" in ${path.relative(root, target)}`);
      }
    }
  }
  return problems;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dist = process.argv[2];
  if (!dist || !fs.existsSync(dist)) {
    console.error('usage: node scripts/check-links.mjs <dist>   (run `npm run build` first)');
    process.exit(2);
  }
  const problems = checkLinks(dist);
  if (problems.length) {
    console.error(problems.join('\n'));
    console.error(`check-links: ${problems.length} broken link(s) in ${dist}`);
    process.exit(1);
  }
  console.log(`check-links: ${htmlFiles(path.resolve(dist)).length} pages, every internal link resolves`);
}
