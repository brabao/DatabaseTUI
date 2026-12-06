// The fixed texts of the landing page (src/components/landing/), in both languages. The
// features themselves are in src/data/features.ts; the header, footer, phrase and subphrase
// in src/i18n.ts.
import type { Locale } from '../i18n';

export const installCommand =
  'curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh';

/** The commands of the Install section (docs/<lang>/getting-started/installation.md). */
export const termuxCommand = 'pkg install curl';
export const sourceCommand = 'cargo install --locked --git https://github.com/brabao/DatabaseTUI';

/** The demo of the opening (site/public/media/<demo>.webm, .mp4, docs/media/<demo>.png). */
export const heroDemo = 'overview';

/** The docs page of the Install section, relative to docs/<lang>/, without .md. */
export const installDocs = 'getting-started/installation';

export const landing = {
  en: {
    badge: 'Open source · written in Rust',
    // The main phrase, split to colour its middle: together they read exactly as
    // strings.en.tagline.
    title: ['A complete ', 'SQL IDE', ' for your terminal.'],
    copy: 'Copy',
    copied: 'Copied',
    copyLabel: 'Copy the install command',
    copyCommandLabel: 'Copy the command',
    docs: 'Read the docs',
    github: 'GitHub',
    heroVideo:
      'databasetui at work: a query in the editor, completion of table names and the plan of an EXPLAIN ANALYZE',
    wallEyebrow: (count: number) => `-- ${count} features`,
    wallTitle: 'Everything in one terminal window',
    wallLead: 'From the first connection to the query plan. Pick one to see it at work.',
    docsLink: 'Read the docs',
    recording: 'Recording of',
    pause: 'Pause the demo',
    sectionCount: (index: number, count: number) => `-- ${index} / ${count}`,
    platformsEyebrow: '-- platforms',
    platformsTitle: 'Runs where your terminal runs',
    platformsLead: 'Prebuilt binaries, and an installer that picks the one for your machine.',
    // Per platform: what the card says under the architectures.
    linux: 'Static, for any distribution',
    macos: 'A build for each processor',
    android: 'In Termux, with the same installer and the aarch64 Linux build',
    numbersLabel: 'In numbers',
    // [number, what it counts]; checked against docs/en.
    numbers: [
      ['4', 'databases: PostgreSQL, MySQL, MariaDB and SQLite'],
      ['8', 'copy and export formats'],
      ['13', 'built-in snippets'],
      ['21', 'theme colors you can override'],
      ['5,000', 'history entries kept'],
      ['2', 'interface languages'],
    ],
    installEyebrow: '-- install',
    installTitle: 'Install it now',
    installLead: 'On Linux and macOS, on Android through Termux, or from source.',
    installComments: {
      unix: '# Linux and macOS',
      termux: '# Android, in Termux',
      termuxPath: '# then add ~/.local/bin to the PATH (see the guide)',
      source: '# From source, with Rust 1.94 or newer',
    },
    installGuide: 'Read the installation guide',
  },
  'pt-br': {
    badge: 'Código aberto · escrito em Rust',
    title: ['Uma ', 'IDE SQL', ' completa no seu terminal.'],
    copy: 'Copiar',
    copied: 'Copiado',
    copyLabel: 'Copiar o comando de instalação',
    copyCommandLabel: 'Copiar o comando',
    docs: 'Ler a documentação',
    github: 'GitHub',
    heroVideo:
      'O databasetui em uso: uma consulta no editor, o autocomplete de nomes de tabela e o plano de um EXPLAIN ANALYZE',
    wallEyebrow: (count: number) => `-- ${count} funcionalidades`,
    wallTitle: 'Tudo em uma janela de terminal',
    wallLead: 'Da primeira conexão ao plano da consulta. Escolha uma para vê-la em ação.',
    docsLink: 'Ver na documentação',
    recording: 'Gravação de',
    pause: 'Pausar a demonstração',
    sectionCount: (index: number, count: number) => `-- ${index} / ${count}`,
    platformsEyebrow: '-- plataformas',
    platformsTitle: 'Roda onde o seu terminal roda',
    platformsLead: 'Binários prontos, e um instalador que escolhe o da sua máquina.',
    linux: 'Estático, para qualquer distribuição',
    macos: 'Uma build para cada processador',
    android: 'No Termux, com o mesmo instalador e a build Linux aarch64',
    numbersLabel: 'Em números',
    numbers: [
      ['4', 'bancos de dados: PostgreSQL, MySQL, MariaDB e SQLite'],
      ['8', 'formatos de cópia e exportação'],
      ['13', 'snippets prontos'],
      ['21', 'cores do tema que você pode trocar'],
      ['5.000', 'entradas guardadas no histórico'],
      ['2', 'idiomas na interface'],
    ],
    installEyebrow: '-- instalação',
    installTitle: 'Instale agora',
    installLead: 'No Linux e no macOS, no Android pelo Termux, ou a partir do código.',
    installComments: {
      unix: '# Linux e macOS',
      termux: '# Android, no Termux',
      termuxPath: '# depois acrescente ~/.local/bin ao PATH (veja o guia)',
      source: '# A partir do código, com Rust 1.94 ou mais novo',
    },
    installGuide: 'Ler o guia de instalação',
  },
} satisfies Record<Locale, unknown>;

/** Splits a text at its backticks: odd parts are code. `a `b` c` → a, <code>b</code>, c. */
export const inline = (text: string) =>
  text
    .split('`')
    .map((part, i) => ({ code: i % 2 === 1, text: part }))
    .filter((part) => part.text !== '');
