// The fixed texts of the landing page (src/components/landing/), in both languages. The
// features themselves are in src/data/features.ts; the header, footer, phrase and subphrase
// in src/i18n.ts.
import type { Locale } from '../i18n';
import type { Mode } from '../data/features';

export const installCommand =
  'curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh';

/** The commands of the Install section (docs/<lang>/getting-started/installation.md). */
export const termuxCommand = 'pkg install curl';
export const sourceCommand = 'cargo install --locked --git https://github.com/brabao/DatabaseTUI';

/**
 * The demo of each mode in the opening (site/public/media/<demo>.webm, .mp4,
 * docs/media/<demo>.png).
 */
export const modeDemos: Record<Mode, string> = { tui: 'overview', cli: 'cli', mcp: 'mcp' };

/** The docs page of each chapter, relative to docs/<lang>/, without .md. */
export const chapterDocs: Record<Mode, string> = { cli: 'guides/cli', mcp: 'guides/mcp', tui: 'overview' };

/** The docs page of the Install section, relative to docs/<lang>/, without .md. */
export const installDocs = 'getting-started/installation';

export const landing = {
  en: {
    badge: 'Open source · written in Rust',
    // The page's <title> and og:title, what a link preview (WhatsApp, Slack, social networks)
    // shows as its heading: all three modes, unlike the <h1>, which keeps the TUI phrase.
    title: 'DatabaseTUI — SQL IDE for your terminal, CLI for your scripts, MCP server for your AI',
    description:
      'A complete SQL IDE for your terminal, a CLI for your scripts and an MCP server for your AI — PostgreSQL, MySQL, MariaDB, SQLite and MongoDB.',
    // The opening's three modes, in the order the phrase cycles through them. Each phrase is
    // split to colour its middle; the TUI one reads exactly as strings.en.tagline (the <h1>),
    // and its line below is strings.en.subtagline. `video` says what the mode's demo shows,
    // for screen readers.
    modesLabel: 'Ways to use databasetui',
    modes: {
      tui: {
        name: 'TUI',
        tab: 'SQL IDE in the terminal',
        title: ['A complete ', 'SQL IDE', ' for your terminal.'],
        sub: 'PostgreSQL, MySQL, MariaDB and SQLite — with an AI agent, autocomplete, EXPLAIN plans, SSH tunnels and vim mode. MongoDB too, read-only for now, with no agent or EXPLAIN yet.',
        video: 'databasetui at work: a query in the editor, completion of table names and the plan of an EXPLAIN ANALYZE',
      },
      cli: {
        name: 'CLI',
        tab: 'scripts and agents in the shell',
        title: ['A ', 'CLI', ' ready for your scripts.'],
        sub: 'connections, tables, describe and query — read-only by default, with JSON, Markdown or CSV output for the shell, CI and agents.',
        video: 'The CLI at work: the list of tables, a query printed as Markdown and a delete refused, because the CLI is read-only by default',
      },
      mcp: {
        name: 'MCP',
        tab: 'Claude, Codex, ChatGPT, Grok',
        title: ['An ', 'MCP server', ' for your AI.'],
        sub: 'Claude, Codex, ChatGPT and Grok query your saved connections — writes only if you allow them, approved one by one.',
        video: 'An AI agent with the MCP server: it lists the tables, asks for the top customers and asks for approval before it writes a note on an order',
      },
    },
    // The chapters of the page (src/data/features.ts: chapters).
    chapters: {
      cli: {
        eyebrow: '-- cli',
        title: 'The command line',
        lead: 'Your saved connections in the shell, for scripts, CI and AI agents with a terminal.',
      },
      mcp: {
        eyebrow: '-- mcp',
        title: 'The MCP server',
        lead: 'Your saved connections as tools for Claude, Codex, ChatGPT, Grok and other MCP clients.',
      },
      tui: {
        eyebrow: '-- tui',
        title: 'The SQL IDE in your terminal',
        lead: 'Editor, results, structure, transactions and an AI agent, all in one terminal window.',
      },
    },
    chapterLink: 'Read the guide',
    copy: 'Copy',
    copied: 'Copied',
    copyLabel: 'Copy the install command',
    copyCommandLabel: 'Copy the command',
    docs: 'Read the docs',
    github: 'GitHub',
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
      ['3', 'ways to use it: TUI, CLI and MCP'],
      ['5', 'databases: PostgreSQL, MySQL, MariaDB, SQLite and MongoDB'],
      ['8', 'copy and export formats'],
      ['6', 'tools in the MCP server'],
      ['5,000', 'history entries kept'],
      ['2', 'interface languages'],
    ],
    installEyebrow: '-- install',
    installTitle: 'Install it now',
    installLead: 'On Linux and macOS, on Android through Termux, or from source. The installer checks the SHA-256 of the build and never uses sudo.',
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
    title: 'DatabaseTUI — IDE SQL no terminal, CLI para os seus scripts, servidor MCP para a sua IA',
    description:
      'Uma IDE SQL completa no seu terminal, uma CLI para os seus scripts e um servidor MCP para a sua IA — PostgreSQL, MySQL, MariaDB, SQLite e MongoDB.',
    modesLabel: 'Jeitos de usar o databasetui',
    modes: {
      tui: {
        name: 'TUI',
        tab: 'IDE SQL no terminal',
        title: ['Uma ', 'IDE SQL', ' completa no seu terminal.'],
        sub: 'PostgreSQL, MySQL, MariaDB e SQLite — com agente de IA, autocomplete, planos EXPLAIN, túneis SSH e modo vim. MongoDB também, por enquanto só leitura, ainda sem agente nem EXPLAIN.',
        video: 'O databasetui em uso: uma consulta no editor, o autocomplete de nomes de tabela e o plano de um EXPLAIN ANALYZE',
      },
      cli: {
        name: 'CLI',
        tab: 'scripts e agentes no shell',
        title: ['Uma ', 'CLI', ' pronta para os seus scripts.'],
        sub: 'connections, tables, describe e query — só leitura por padrão, com saída em JSON, Markdown ou CSV para o shell, o CI e os agentes.',
        video: 'A CLI em uso: a lista de tabelas, uma consulta em Markdown e um delete recusado, porque a CLI é só leitura por padrão',
      },
      mcp: {
        name: 'MCP',
        tab: 'Claude, Codex, ChatGPT, Grok',
        title: ['Um ', 'servidor MCP', ' para a sua IA.'],
        sub: 'Claude, Codex, ChatGPT e Grok consultam as suas conexões salvas — escrita só se você permitir, aprovada uma a uma.',
        video: 'Um agente de IA com o servidor MCP: lista as tabelas, pergunta pelos maiores clientes e pede aprovação antes de gravar uma nota num pedido',
      },
    },
    chapters: {
      cli: {
        eyebrow: '-- cli',
        title: 'A linha de comando',
        lead: 'As suas conexões salvas no shell, para scripts, CI e agentes de IA com terminal.',
      },
      mcp: {
        eyebrow: '-- mcp',
        title: 'O servidor MCP',
        lead: 'As suas conexões salvas como ferramentas para Claude, Codex, ChatGPT, Grok e outros clientes MCP.',
      },
      tui: {
        eyebrow: '-- tui',
        title: 'A IDE SQL no seu terminal',
        lead: 'Editor, resultados, estrutura, transações e um agente de IA, tudo numa janela de terminal.',
      },
    },
    chapterLink: 'Ler o guia',
    copy: 'Copiar',
    copied: 'Copiado',
    copyLabel: 'Copiar o comando de instalação',
    copyCommandLabel: 'Copiar o comando',
    docs: 'Ler a documentação',
    github: 'GitHub',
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
      ['3', 'jeitos de usar: TUI, CLI e MCP'],
      ['5', 'bancos de dados: PostgreSQL, MySQL, MariaDB, SQLite e MongoDB'],
      ['8', 'formatos de cópia e exportação'],
      ['6', 'ferramentas no servidor MCP'],
      ['5.000', 'entradas guardadas no histórico'],
      ['2', 'idiomas na interface'],
    ],
    installEyebrow: '-- instalação',
    installTitle: 'Instale agora',
    installLead: 'No Linux e no macOS, no Android pelo Termux, ou a partir do código. O instalador confere o SHA-256 do build e nunca usa sudo.',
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
