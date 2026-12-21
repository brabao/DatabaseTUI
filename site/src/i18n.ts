// Strings and links shared by the landing pages and their header and footer.
// The docs pages are translated by Starlight (astro.config.mjs) and by docs/pt-BR itself.

export type Locale = 'en' | 'pt-br';

const base = import.meta.env.BASE_URL.replace(/\/$/, '');

export const repo = 'https://github.com/brabao/DatabaseTUI';

/** The other language of each locale, for the language switch. */
export const other: Record<Locale, Locale> = { en: 'pt-br', 'pt-br': 'en' };

export const lang: Record<Locale, string> = { en: 'en', 'pt-br': 'pt-BR' };

/** The landing page of a locale: `/` for English, `/pt-br/` for Portuguese. */
export const home = (locale: Locale) => `${base}/${locale === 'en' ? '' : 'pt-br/'}`;

/** The first documentation page of a locale. */
export const docs = (locale: Locale) => `${base}/${locale}/overview/`;

/** A file served from public/. */
export const asset = (file: string) => `${base}/${file}`;

export const strings = {
  en: {
    languageName: 'English',
    docs: 'Docs',
    github: 'GitHub',
    releases: 'Releases',
    switchTo: 'Ler em português',
    tagline: 'A complete SQL IDE for your terminal.',
    subtagline:
      'PostgreSQL, MySQL, MariaDB and SQLite — with an AI agent, autocomplete, EXPLAIN plans, SSH tunnels and vim mode. MongoDB too, read-only for now, with no agent or EXPLAIN yet.',
    readDocs: 'Read the documentation',
    license: 'Licensed under either of Apache License 2.0 or MIT license, at your option.',
    nav: 'Main',
  },
  'pt-br': {
    languageName: 'Português',
    docs: 'Documentação',
    github: 'GitHub',
    releases: 'Versões',
    switchTo: 'Read in English',
    tagline: 'Uma IDE SQL completa no seu terminal.',
    subtagline:
      'PostgreSQL, MySQL, MariaDB e SQLite — com agente de IA, autocomplete, planos EXPLAIN, túneis SSH e modo vim. MongoDB também, por enquanto só leitura, ainda sem agente nem EXPLAIN.',
    readDocs: 'Ler a documentação',
    license: 'Licenciado sob Apache License 2.0 ou licença MIT, à sua escolha.',
    nav: 'Principal',
  },
} as const;
