// Tests for the rehype plugin that puts a # link and a "copy link" button beside the headings
// of docs/. Run with `node --test plugins/` (part of `npm run check`).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import headingCopyLinks from './heading-copy-links.mjs';

const docsDir = '/r/docs';

// Runs the plugin over a page with one heading and returns the page's top-level nodes.
function run(heading, filePath) {
  const tree = { type: 'root', children: [heading] };
  headingCopyLinks({ docsDir })(tree, { path: filePath, history: [filePath] });
  return tree.children;
}

const h2 = (id, title) => ({
  type: 'element',
  tagName: 'h2',
  properties: id ? { id } : {},
  children: [{ type: 'text', value: title }],
});
const text = (node) => (node.type === 'text' ? node.value : (node.children ?? []).map(text).join(''));

test('a heading gets a wrapper with its # link and its copy button', () => {
  const [wrapper] = run(h2('passwords', 'Passwords'), '/r/docs/en/guides/connections.md');
  assert.deepEqual(wrapper.properties.className, ['sl-heading-wrapper', 'level-h2']);
  const [heading, anchor, button] = wrapper.children;
  assert.equal(heading.tagName, 'h2');
  assert.equal(anchor.properties.href, '#passwords');
  assert.equal(text(anchor), 'Section titled “Passwords”');
  assert.equal(button.tagName, 'button');
  assert.equal(button.properties.dataCopyLink, '#passwords');
  assert.equal(button.properties.ariaLabel, 'Copy link to section “Passwords”');
});

test('the pages of docs/pt-BR are labelled in Portuguese', () => {
  const [wrapper] = run(h2('senhas', 'Senhas'), '/r/docs/pt-BR/guides/connections.md');
  const [, anchor, button] = wrapper.children;
  assert.equal(text(anchor), 'Seção intitulada “Senhas”');
  assert.equal(button.properties.ariaLabel, 'Copiar link da seção “Senhas”');
  assert.equal(button.properties.title, 'Copiar link');
});

test('a heading without an id stays as it is', () => {
  const heading = h2(undefined, 'No id');
  assert.deepEqual(run(heading, '/r/docs/en/faq.md'), [heading]);
});

test('files outside docs/ stay as they are', () => {
  const heading = h2('x', 'X');
  assert.deepEqual(run(heading, '/r/site/src/content/other.md'), [heading]);
  assert.deepEqual(run(heading, '/r/docs-old/en/x.md'), [heading]);
});
