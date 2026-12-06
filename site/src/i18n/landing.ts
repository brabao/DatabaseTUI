// The fixed texts of the landing page (src/components/landing/), in both languages. The
// features themselves are in src/data/features.ts; the header, footer, phrase and subphrase
// in src/i18n.ts.
import type { Locale } from '../i18n';

export const installCommand =
  'curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh';

export const landing = {
  en: {
    badge: 'Open source · written in Rust',
    // The main phrase, split to colour its middle: together they read exactly as
    // strings.en.tagline.
    title: ['A complete ', 'SQL IDE', ' for your terminal.'],
    copy: 'Copy',
    copied: 'Copied',
    copyLabel: 'Copy the install command',
    docs: 'Read the docs',
    github: 'GitHub',
    heroVideo:
      'databasetui at work: a query in the editor, completion of table names and the plan of an EXPLAIN ANALYZE',
    wallEyebrow: (count: number) => `-- ${count} features`,
    wallTitle: 'Everything in one terminal window',
    wallLead: 'From the first connection to the query plan. Pick one to see it at work.',
    docsLink: 'Read the docs',
    recording: 'Recording of',
    sectionCount: (index: number, count: number) => `-- ${index} / ${count}`,
  },
  'pt-br': {
    badge: 'Código aberto · escrito em Rust',
    title: ['Uma ', 'IDE SQL', ' completa no seu terminal.'],
    copy: 'Copiar',
    copied: 'Copiado',
    copyLabel: 'Copiar o comando de instalação',
    docs: 'Ler a documentação',
    github: 'GitHub',
    heroVideo:
      'O databasetui em uso: uma consulta no editor, o autocomplete de nomes de tabela e o plano de um EXPLAIN ANALYZE',
    wallEyebrow: (count: number) => `-- ${count} funcionalidades`,
    wallTitle: 'Tudo em uma janela de terminal',
    wallLead: 'Da primeira conexão ao plano da consulta. Escolha uma para vê-la em ação.',
    docsLink: 'Ver na documentação',
    recording: 'Gravação de',
    sectionCount: (index: number, count: number) => `-- ${index} / ${count}`,
  },
} satisfies Record<Locale, unknown>;

/** Splits a text at its backticks: odd parts are code. `a `b` c` → a, <code>b</code>, c. */
export const inline = (text: string) =>
  text
    .split('`')
    .map((part, i) => ({ code: i % 2 === 1, text: part }))
    .filter((part) => part.text !== '');
