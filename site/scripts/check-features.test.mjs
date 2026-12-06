// Tests for scripts/check-features.mjs: sample entries in memory, then the real list of
// src/data/features.ts. Run with `npm test`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkFeatures } from './check-features.mjs';
import { features } from '../src/data/features.ts';

const text = (en, pt = en) => ({ en, 'pt-br': pt });

// A valid entry: the demo and the docs page exist in this repository.
const valid = () => ({
  id: 'ssh-tunnel',
  demo: 'ssh-tunnel',
  docs: 'guides/ssh-tunnels',
  title: text('SSH tunnels', 'Túneis SSH'),
  tagline: text('Through a bastion.', 'Por um bastion.'),
  body: text('A body.', 'Um texto.'),
  points: { en: ['one', 'two', 'three'], 'pt-br': ['um', 'dois', 'três'] },
});

test('a valid entry passes', () => {
  assert.deepEqual(checkFeatures([valid()]), []);
});

test('a missing language, a missing demo and a missing docs page are reported', () => {
  const noPortuguese = { ...valid(), id: 'a', title: { en: 'Title' } };
  const noDemo = { ...valid(), id: 'b', demo: 'no-such-demo' };
  const noDocs = { ...valid(), id: 'c', docs: 'guides/no-such-page' };
  const problems = checkFeatures([noPortuguese, noDemo, noDocs]);
  assert.deepEqual(problems, [
    'a: title has no pt-br text',
    'b: demo "no-such-demo": missing site/public/media/no-such-demo.webm',
    'b: demo "no-such-demo": missing site/public/media/no-such-demo.mp4',
    'b: demo "no-such-demo": missing docs/media/no-such-demo.png (the poster)',
    'c: docs "guides/no-such-page": missing docs/en/guides/no-such-page.md',
    'c: docs "guides/no-such-page": missing docs/pt-BR/guides/no-such-page.md',
  ]);
});

test('duplicate ids, bad ids, empty texts and uneven points are reported', () => {
  const first = valid();
  const twin = { ...valid(), demo: undefined };
  const badId = { ...valid(), id: 'Not An Anchor' };
  const empty = { ...valid(), id: 'd', body: text('A body.', '  ') };
  const uneven = { ...valid(), id: 'e', points: { en: ['one', 'two', 'three'], 'pt-br': ['um', 'dois'] } };
  const few = { ...valid(), id: 'f', points: { en: ['one', ''], 'pt-br': ['um', 'dois'] } };
  assert.deepEqual(checkFeatures([first, twin, badId, empty, uneven, few]), [
    'ssh-tunnel: the id is used more than once',
    'Not An Anchor: the id must be lowercase letters, digits and dashes (it is the anchor /#id)',
    'd: body has no pt-br text',
    'e: points has 3 items in en and 2 in pt-br',
    'f: points must have 3 to 5 items (en has 2)',
    'f: points has an empty item in en',
  ]);
});

test('the features of the landing page pass', () => {
  assert.ok(features.length > 0);
  assert.deepEqual(checkFeatures(features), []);
});
