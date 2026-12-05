// The documentation collection is read straight from ../docs, so docs/ stays the only source.
// The glob loader lowercases the ids, so docs/pt-BR/x.md becomes the page pt-br/x.
import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { i18nLoader } from '@astrojs/starlight/loaders';
import { docsSchema, i18nSchema } from '@astrojs/starlight/schema';

export const collections = {
  docs: defineCollection({
    loader: glob({ base: '../docs', pattern: '{en,pt-BR}/**/*.md' }),
    schema: docsSchema(),
  }),
  // Overrides of Starlight's UI strings: src/content/i18n/<lang>.json ("idioma", as in docs/pt-BR).
  i18n: defineCollection({ loader: i18nLoader(), schema: i18nSchema() }),
};
