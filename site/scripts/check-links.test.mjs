// Tests for scripts/check-links.mjs over a small fake build. Run with `npm run check`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { checkLinks } from './check-links.mjs';

// Writes the given files ({ 'en/a/index.html': '<html>…' }) into a fresh directory.
function fakeDist(files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dtui-dist-'));
  for (const [file, body] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    fs.writeFileSync(path.join(dir, file), body);
  }
  return dir;
}

const page = (body) => `<!doctype html><html><body>${body}</body></html>`;

test('links to existing pages, files and anchors pass', () => {
  const dist = fakeDist({
    'index.html': page(
      '<a href="/DatabaseTUI/en/guide/">g</a> <a href="/DatabaseTUI/en/guide/#setup">s</a>' +
        '<img src="/DatabaseTUI/logo.svg"> <a href="#top">t</a> <h1 id="top">x</h1>' +
        '<a href="https://example.com/x">e</a> <a href="/DatabaseTUI/en/guide/#navega%C3%A7%C3%A3o">n</a>',
    ),
    'en/guide/index.html': page('<h2 id="setup">Setup</h2><h2 id="navegação">N</h2>'),
    'logo.svg': '<svg/>',
  });
  assert.deepEqual(checkLinks(dist), []);
});

test('a missing page, a missing anchor and a path outside the base are reported', () => {
  const dist = fakeDist({
    'index.html': page(
      '<a href="/DatabaseTUI/en/nope/">a</a> <a href="/DatabaseTUI/en/guide/#nope">b</a>' +
        '<a href="/other/x/">c</a> <img src="/DatabaseTUI/missing.png"> <a href="#gone">d</a>',
    ),
    'en/guide/index.html': page('<h2 id="setup">Setup</h2>'),
  });
  const problems = checkLinks(dist);
  assert.equal(problems.length, 5, problems.join('\n'));
  assert.match(problems.join('\n'), /\/DatabaseTUI\/en\/nope\//);
  assert.match(problems.join('\n'), /#nope/);
  assert.match(problems.join('\n'), /\/other\/x\//);
  assert.match(problems.join('\n'), /missing\.png/);
  assert.match(problems.join('\n'), /#gone/);
});

test('HTML entities in attributes are decoded', () => {
  const dist = fakeDist({
    'index.html': page('<a href="/DatabaseTUI/a/?x=1&amp;y=2">q</a>'),
    'a/index.html': page(''),
  });
  assert.deepEqual(checkLinks(dist), []);
});

test('relative links and absolute URLs of the site itself are checked too', () => {
  const dist = fakeDist({
    'en/a/index.html': page(
      '<a href="../b/">ok</a> <a href="../b/#x">ok</a> <a href="https://brabao.github.io/DatabaseTUI/en/b/">ok</a>' +
        '<a href="c.md">bad</a> <a href="https://brabao.github.io/DatabaseTUI/en/zz/">bad</a>',
    ),
    'en/b/index.html': page('<p id="x"></p>'),
  });
  const problems = checkLinks(dist);
  assert.equal(problems.length, 2, problems.join('\n'));
  assert.match(problems[0], /c\.md/);
  assert.match(problems[1], /\/en\/zz\//);
});
