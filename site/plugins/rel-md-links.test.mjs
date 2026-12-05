// Tests for the rehype plugin that turns the relative `.md` links of docs/ into site URLs.
// Run with `node --test plugins/` (part of `npm run check`).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import relMdLinks from './rel-md-links.mjs';

const docsDir = '/r/docs';

// Runs the plugin over a tree with one <a href> and returns the resulting href.
function rewrite(href, filePath) {
  const a = { type: 'element', tagName: 'a', properties: { href }, children: [] };
  const tree = { type: 'root', children: [a] };
  relMdLinks({ base: '/DatabaseTUI', docsDir })(tree, { path: filePath, history: [filePath] });
  return a.properties.href;
}

const enOverview = '/r/docs/en/overview.md';
const ptSsh = '/r/docs/pt-BR/guides/ssh-tunnels.md';

test('a link to a sibling page keeps its hash', () => {
  assert.equal(rewrite('guides/ssh-tunnels.md#setup', enOverview), '/DatabaseTUI/en/guides/ssh-tunnels/#setup');
});

test('the pt-BR folder becomes the lowercase pt-br locale', () => {
  assert.equal(rewrite('../overview.md', ptSsh), '/DatabaseTUI/pt-br/overview/');
});

test('links that are not .md stay as they are', () => {
  assert.equal(rewrite('../../media/x.png', ptSsh), '../../media/x.png');
});

test('absolute URLs stay as they are', () => {
  assert.equal(rewrite('https://x.dev/a.md', enOverview), 'https://x.dev/a.md');
});

test('in-page anchors stay as they are', () => {
  assert.equal(rewrite('#local', enOverview), '#local');
});

test('a .md file outside docs/ points at the repository on GitHub', () => {
  assert.equal(
    rewrite('../../../CONTRIBUTING.md', ptSsh),
    'https://github.com/brabao/DatabaseTUI/blob/main/CONTRIBUTING.md',
  );
});

test('a file outside docs/ keeps its hash on GitHub', () => {
  assert.equal(
    rewrite('../../../SECURITY.md#verifying-a-release-binary', ptSsh),
    'https://github.com/brabao/DatabaseTUI/blob/main/SECURITY.md#verifying-a-release-binary',
  );
});

test('the file path falls back to the first history entry', () => {
  const a = { type: 'element', tagName: 'a', properties: { href: 'faq.md' }, children: [] };
  relMdLinks({ base: '/DatabaseTUI', docsDir })({ type: 'root', children: [a] }, { history: [enOverview] });
  assert.equal(a.properties.href, '/DatabaseTUI/en/faq/');
});
