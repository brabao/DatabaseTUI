// The DatabaseTUI site: Astro + Starlight. The documentation pages are the Markdown files in
// ../docs/{en,pt-BR} (see src/content.config.ts); this project only renders them.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'astro/config';
import { rehypeHeadingIds, unified } from '@astrojs/markdown-remark';
import starlight from '@astrojs/starlight';
import starlightLlmsTxt from 'starlight-llms-txt';
import relMdLinks from './plugins/rel-md-links.mjs';
import headingCopyLinks from './plugins/heading-copy-links.mjs';

const site = 'https://brabao.github.io';
const base = '/DatabaseTUI';
const docsDir = fileURLToPath(new URL('../docs', import.meta.url));
const repoDir = fileURLToPath(new URL('..', import.meta.url));
const copyLinkScript = fs.readFileSync(new URL('./src/scripts/copy-link.js', import.meta.url), 'utf8');

// One sidebar entry per page, in the order of the spec's page table. Page labels come from
// each page's `title` in the current language; group labels are translated here.
const group = (label, pt, dir, pages) => ({
  label,
  translations: { 'pt-BR': pt },
  items: pages.map((page) => `${dir}/${page}`),
});

const sidebar = [
  'overview',
  group('Getting started', 'Para começar', 'getting-started', ['installation', 'first-steps']),
  group('Guides', 'Guias', 'guides', [
    'connections',
    'ssh-tunnels',
    'transactions',
    'production-safety',
    'editor',
    'autocomplete-snippets',
    'results',
    'explain',
    'format-sql',
    'output-history',
    'ai-agent',
    'cli',
    'mcp',
    'vim-mode',
    'mouse',
  ]),
  group('Customization', 'Personalização', 'customization', ['theme', 'icons', 'remapping-keys', 'language']),
  group('Reference', 'Referência', 'reference', ['shortcuts', 'config', 'files-and-data', 'limitations']),
  'faq',
];

// Every page of docs/en must be in the sidebar (docs/pt-BR has the same pages, checked by
// `cargo test`), so a new page cannot end up unreachable.
const inSidebar = sidebar.flatMap((entry) => (typeof entry === 'string' ? [entry] : entry.items));
const pages = fs
  .readdirSync(new URL('../docs/en', import.meta.url), { recursive: true })
  .filter((file) => file.endsWith('.md'))
  .map((file) => file.slice(0, -'.md'.length).split(path.sep).join('/'));
const missing = pages.filter((page) => !inSidebar.includes(page));
if (missing.length) throw new Error(`astro.config.mjs: add to the sidebar: ${missing.join(', ')}`);

export default defineConfig({
  site,
  base,
  trailingSlash: 'always',
  // The dev server may serve files from the whole repository: docs/ and assets/brand/.
  vite: { server: { fs: { allow: [repoDir] } } },
  markdown: {
    // The # link and the "copy link" button beside each heading need the heading ids first.
    processor: unified({
      rehypePlugins: [[relMdLinks, { base, docsDir }], rehypeHeadingIds, [headingCopyLinks, { docsDir }]],
    }),
  },
  integrations: [
    starlight({
      title: 'DatabaseTUI',
      description:
        'A complete SQL IDE for your terminal, a CLI for your scripts and an MCP server for your AI — PostgreSQL, MySQL, MariaDB and SQLite.',
      logo: {
        dark: '../assets/brand/logo-wordmark.svg',
        light: '../assets/brand/logo-wordmark-light.svg',
        alt: 'DatabaseTUI',
        replacesTitle: true,
      },
      favicon: '/favicon.svg',
      defaultLocale: 'en',
      locales: {
        en: { label: 'English' },
        'pt-br': { label: 'Português', lang: 'pt-BR' },
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/brabao/DatabaseTUI' }],
      customCss: ['./src/styles/fonts.css', './src/styles/theme.css'],
      head: [
        { tag: 'link', attrs: { rel: 'icon', href: `${base}/favicon.ico`, sizes: '32x32' } },
        { tag: 'link', attrs: { rel: 'apple-touch-icon', href: `${base}/apple-touch-icon.png` } },
        { tag: 'meta', attrs: { property: 'og:image', content: `${site}${base}/social-preview.png` } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1280' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '640' } },
        { tag: 'meta', attrs: { name: 'theme-color', content: '#0b0d12' } },
        // The "copy link" button beside each heading (plugins/heading-copy-links.mjs).
        { tag: 'script', content: copyLinkScript },
      ],
      // The logo leads to the landing page of the current language (src/route-data.ts).
      routeMiddleware: './src/route-data.ts',
      // src/pages/404.astro instead: Starlight's needs a 404 page in the docs collection.
      disable404Route: true,
      plugins: [starlightLlmsTxt()],
      sidebar,
    }),
  ],
});
