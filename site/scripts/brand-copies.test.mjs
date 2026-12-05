// site/public/ serves copies of some files of assets/brand/ (made by scripts/brand.sh).
// This fails when a copy is missing or differs from its source.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

const files = ['favicon.svg', 'favicon.ico', 'apple-touch-icon.png', 'social-preview.png'];

for (const file of files) {
  test(`site/public/${file} is a copy of assets/brand/${file}`, () => {
    const source = fs.readFileSync(new URL(`../../assets/brand/${file}`, import.meta.url));
    const copy = fs.readFileSync(new URL(`../public/${file}`, import.meta.url));
    assert.ok(source.equals(copy), `run scripts/brand.sh to copy assets/brand/${file} to site/public/`);
  });
}
