// The features shown on the landing page: each one gets a section of its own in the chapter of
// its mode (`chapters` gives the chapters' order), numbered in this order within the chapter. Adding a feature is adding an entry here (and, when it has
// a recording, a demo in ../../../demos).
//
// Every fact comes from the documentation in docs/en and docs/pt-BR; keep them in step with
// it. Text between backticks is shown as code. scripts/check-features.mjs checks the list
// before every build (ids, demo files, docs pages, both languages).
//
// Plain TypeScript with no imports, so that Node can load it as it is (check-features.mjs).

export type Lang = 'en' | 'pt-br';

/** The three ways to use databasetui; each feature belongs to one, and gets a chapter. */
export type Mode = 'tui' | 'cli' | 'mcp';

/** The chapters of the landing page, in page order. */
export const chapters: Mode[] = ['cli', 'mcp', 'tui'];

export interface Feature {
  /** The section's anchor: /#<id>. */
  id: string;
  /** The chapter the section is in. */
  mode: Mode;
  /** The name of a demo of demos/ (site/public/media/<demo>.webm, .mp4, docs/media/<demo>.png). */
  demo?: string;
  /** The docs page without .md, relative to docs/<lang>/, e.g. 'guides/ssh-tunnels'. */
  docs: string;
  title: Record<Lang, string>;
  /** One to three sentences, for the section. */
  body: Record<Lang, string>;
  /** Three to five items, as many in each language. */
  points: Record<Lang, string[]>;
  /**
   * For an entry without a demo: a short file or shell excerpt from its docs page, shown in a
   * terminal frame beside the text. `title` goes in the frame's title bar.
   */
  snippet?: { title: string; code: Record<Lang, string> };
}

export const features: Feature[] = [
  {
    id: 'cli-commands',
    mode: 'cli',
    docs: 'guides/cli',
    title: { en: 'Explore and query from the shell', 'pt-br': 'Explore e consulte pelo shell' },
    body: {
      en: 'The same binary is a curl-style command line: it lists the connections you saved in the TUI, explores schemas and tables, and runs one SQL statement. Without arguments it still opens the TUI.',
      'pt-br':
        'O mesmo binário é uma linha de comando no estilo do curl: lista as conexões que você salvou na TUI, explora schemas e tabelas e roda uma instrução SQL. Sem argumentos, continua abrindo a TUI.',
    },
    points: {
      en: [
        '`connections`, `schemas`, `tables`, `describe` and `query`',
        '`-c` takes a saved connection by name or id; `--url` reaches one that is not saved',
        '`query` reads the SQL from the argument, a `--file` or standard input',
        '`databasetui <command> --help` explains each one, for you and for an agent',
      ],
      'pt-br': [
        '`connections`, `schemas`, `tables`, `describe` e `query`',
        '`-c` recebe uma conexão salva pelo nome ou pelo id; `--url` alcança uma que não está salva',
        'O `query` lê o SQL do argumento, de um `--file` ou da entrada padrão',
        '`databasetui <comando> --help` explica cada um, para você e para um agente',
      ],
    },
    snippet: {
      title: 'bash',
      code: {
        en: `databasetui connections
databasetui tables   -c sales
databasetui describe -c sales public.orders
databasetui query    -c sales "select id, total
  from orders order by id desc" --limit 20`,
        'pt-br': `databasetui connections
databasetui tables   -c vendas
databasetui describe -c vendas public.pedidos
databasetui query    -c vendas "select id, total
  from pedidos order by id desc" --limit 20`,
      },
    },
  },
  {
    id: 'cli-read-only',
    mode: 'cli',
    docs: 'guides/cli',
    title: { en: 'Read-only by default', 'pt-br': 'Só leitura por padrão' },
    body: {
      en: 'Without a flag the CLI only reads: a SQL session is itself read-only, so the database refuses writes too, and a MongoDB write is refused before it is sent. `--write` allows them; production connections also need `--allow-production`.',
      'pt-br':
        'Sem flag, a CLI só lê: a própria sessão SQL é somente leitura, então o banco também recusa escritas, e uma escrita no MongoDB é recusada antes de ser enviada. `--write` as permite; conexões de produção também pedem `--allow-production`.',
    },
    points: {
      en: [
        '`DROP`, `TRUNCATE` and `DELETE`/`UPDATE` without `WHERE` are always refused on production',
        'One SQL statement per call (on MongoDB, one script), in its own transaction where the server has them: committed on success, rolled back on an error, a timeout or `Ctrl+C`',
        'Errors come as JSON with a code and a hint, so an agent always reads valid JSON',
        'Exit codes for scripts: `0` success, `3` refused by the rules, `4` timed out',
      ],
      'pt-br': [
        '`DROP`, `TRUNCATE` e `DELETE`/`UPDATE` sem `WHERE` são sempre recusados em produção',
        'Uma instrução SQL por chamada (no MongoDB, um script), na sua própria transação quando o servidor as tem: confirmada quando dá certo, desfeita num erro, num tempo esgotado ou no `Ctrl+C`',
        'Os erros saem em JSON com um código e uma dica, então um agente sempre lê JSON válido',
        'Códigos de saída para scripts: `0` sucesso, `3` recusado pelas regras, `4` tempo esgotado',
      ],
    },
    snippet: {
      title: 'bash',
      code: {
        en: `$ databasetui query -c sales "delete from orders"
{"error": {"code": "read_only",
  "message": "This statement writes, and the CLI is read-only by default.",
  "hint": "Run it again with --write to allow writes."}}
$ echo $?
3`,
        'pt-br': `$ databasetui query -c vendas "delete from pedidos"
{"error": {"code": "read_only",
  "message": "This statement writes, and the CLI is read-only by default.",
  "hint": "Run it again with --write to allow writes."}}
$ echo $?
3`,
      },
    },
  },
  {
    id: 'cli-scripts',
    mode: 'cli',
    docs: 'guides/cli',
    title: { en: 'In scripts, CI and AI agents', 'pt-br': 'Em scripts, no CI e em agentes de IA' },
    body: {
      en: 'The output is an aligned table on a terminal and JSON when a program reads it, which is what an agent gets. Passwords never go on the command line: they come from the environment, standard input or the keyring.',
      'pt-br':
        'A saída é uma tabela alinhada no terminal e JSON quando outro programa lê, que é o caso de um agente. A senha nunca vai na linha de comando: vem do ambiente, da entrada padrão ou do keyring.',
    },
    points: {
      en: [
        '`--format`: `table`, `json`, `jsonl`, `csv`, `tsv`, `markdown`, `sql` and `html`',
        '`DATABASETUI_PASSWORD_<NAME>`, `--password-stdin` or the OS keyring',
        'A line in `CLAUDE.md` or `AGENTS.md` is all an agent with a terminal needs',
        'Every run goes to the TUI’s Output, marked `[CLI]`',
      ],
      'pt-br': [
        '`--format`: `table`, `json`, `jsonl`, `csv`, `tsv`, `markdown`, `sql` e `html`',
        '`DATABASETUI_PASSWORD_<NOME>`, `--password-stdin` ou o keyring do sistema',
        'Uma linha no `CLAUDE.md` ou no `AGENTS.md` é tudo de que um agente com terminal precisa',
        'Cada execução vai para o Output da TUI, marcada `[CLI]`',
      ],
    },
    snippet: {
      title: '.github/workflows/report.yml',
      code: {
        en: `- run: databasetui query -c reports -f csv \\
    --file monthly.sql > monthly.csv
  env:
    DATABASETUI_HOME: ./ci/databasetui
    DATABASETUI_PASSWORD_REPORTS: \${{ secrets.REPORTS_DB_PASSWORD }}`,
        'pt-br': `- run: databasetui query -c relatorios -f csv \\
    --file mensal.sql > mensal.csv
  env:
    DATABASETUI_HOME: ./ci/databasetui
    DATABASETUI_PASSWORD_RELATORIOS: \${{ secrets.RELATORIOS_DB_PASSWORD }}`,
      },
    },
  },
  {
    id: 'mcp-register',
    mode: 'mcp',
    docs: 'guides/mcp',
    title: { en: 'Register it once in your AI app', 'pt-br': 'Registre uma vez no seu app de IA' },
    body: {
      en: '`databasetui mcp` serves your saved connections over the Model Context Protocol. The agent’s app starts it on your machine and talks to it over standard input and output: nothing listens on the network.',
      'pt-br':
        'O `databasetui mcp` serve as suas conexões salvas pelo Model Context Protocol. O app do agente o inicia na sua máquina e conversa pela entrada e pela saída padrão: nada escuta na rede.',
    },
    points: {
      en: [
        'Claude Code, Claude Desktop, Codex and the ChatGPT desktop app, Grok CLI and other MCP clients',
        'Six tools: `list_connections`, `list_schemas`, `list_tables`, `describe_table`, `query` and `execute`',
        'Connections and SSH tunnels stay open between calls, so each query skips the connecting',
        'Runs go to the TUI’s Output, marked `[MCP]`',
      ],
      'pt-br': [
        'Claude Code, Claude Desktop, Codex e o app do ChatGPT para desktop, Grok CLI e outros clientes MCP',
        'Seis ferramentas: `list_connections`, `list_schemas`, `list_tables`, `describe_table`, `query` e `execute`',
        'As conexões e os túneis SSH ficam abertos entre as chamadas, e cada query não paga a conexão',
        'As execuções vão para o Output da TUI, marcadas `[MCP]`',
      ],
    },
    snippet: {
      title: 'bash',
      code: {
        en: `claude mcp add databasetui -- databasetui mcp
codex  mcp add databasetui -- databasetui mcp
grok   mcp add databasetui -- databasetui mcp`,
        'pt-br': `claude mcp add databasetui -- databasetui mcp
codex  mcp add databasetui -- databasetui mcp
grok   mcp add databasetui -- databasetui mcp`,
      },
    },
  },
  {
    id: 'mcp-permissions',
    mode: 'mcp',
    docs: 'guides/mcp',
    title: { en: 'Permissions the agent cannot widen', 'pt-br': 'Permissões que o agente não amplia' },
    body: {
      en: 'You set what the server may do once, in the app’s configuration, and the agent has no flag to change it. Reads always run in a read-only session; writes are a tool of their own, so the app can ask you before each one.',
      'pt-br':
        'Você define uma vez, na configuração do app, o que o servidor pode fazer, e o agente não tem flag para mudar isso. As leituras sempre rodam numa sessão somente leitura; a escrita é uma ferramenta própria, e o app pode pedir a sua aprovação a cada uma.',
    },
    points: {
      en: [
        'Read-only by default; `--write` adds the `execute` tool',
        'Production connections also need `--allow-production`, and destructive statements stay refused there',
        '`--connections` limits what the server sees',
        '`--max-rows` and `--timeout` bound each call; a result over 64 KiB is cut',
      ],
      'pt-br': [
        'Só leitura por padrão; `--write` acrescenta a ferramenta `execute`',
        'Conexões de produção também pedem `--allow-production`, e as instruções destrutivas continuam recusadas lá',
        '`--connections` limita o que o servidor enxerga',
        '`--max-rows` e `--timeout` limitam cada chamada; um resultado acima de 64 KiB é cortado',
      ],
    },
    snippet: {
      title: 'bash',
      code: {
        en: `# writes outside production, on two connections only
claude mcp add databasetui -- \\
  databasetui mcp --write --connections sales,stock`,
        'pt-br': `# escrita fora de produção, só em duas conexões
claude mcp add databasetui -- \\
  databasetui mcp --write --connections vendas,estoque`,
      },
    },
  },
  {
    id: 'mcp-passwords',
    mode: 'mcp',
    docs: 'guides/mcp',
    title: { en: 'Passwords out of the conversation', 'pt-br': 'Senhas fora da conversa' },
    body: {
      en: 'The server finds a password as the command line does: in `DATABASETUI_PASSWORD_<NAME>`, set in the server’s `env` in the app’s configuration, or in the OS keyring where the TUI saved it. Either way it stays out of the agent’s conversation.',
      'pt-br':
        'O servidor encontra a senha como a linha de comando: em `DATABASETUI_PASSWORD_<NOME>`, definida no `env` do servidor na configuração do app, ou no keyring do sistema, onde a TUI a salvou. De um jeito ou de outro, ela fica fora da conversa do agente.',
    },
    points: {
      en: [
        'On your own machine the keyring is enough: connect once in the TUI with “save password”',
        'A password in the app’s `env` is in plain text in that file: prefer the keyring where there is one',
        'SSH tunnels work with `ssh-agent` or a key without a passphrase, and a host already in `known_hosts`',
        'For real isolation, give the agent a database user with only `SELECT`',
      ],
      'pt-br': [
        'Na sua própria máquina o keyring basta: conecte uma vez pela TUI com “salvar senha”',
        'Uma senha no `env` do app fica em texto puro nesse arquivo: prefira o keyring onde houver um',
        'Túneis SSH funcionam com `ssh-agent` ou uma chave sem passphrase, e um host que já esteja no `known_hosts`',
        'Para um isolamento de verdade, dê ao agente um usuário de banco só com `SELECT`',
      ],
    },
    snippet: {
      title: 'mcpServers (JSON)',
      code: {
        en: `{
  "mcpServers": {
    "databasetui": {
      "command": "databasetui",
      "args": ["mcp"],
      "env": { "DATABASETUI_PASSWORD_SALES": "…" }
    }
  }
}`,
        'pt-br': `{
  "mcpServers": {
    "databasetui": {
      "command": "databasetui",
      "args": ["mcp"],
      "env": { "DATABASETUI_PASSWORD_VENDAS": "…" }
    }
  }
}`,
      },
    },
  },
  {
    id: 'ai-agent',
    mode: 'tui',
    demo: 'ai',
    docs: 'guides/ai-agent',
    title: { en: 'AI agent', 'pt-br': 'Agente de IA' },
    body: {
      en: 'Ask why a query is slow: the agent reads the structure, runs `EXPLAIN ANALYZE` on a session of its own, suggests an index and measures again, showing every statement it ran. On SQL, Read-only mode is enforced by the database itself; Free mode keeps its writes in a transaction that only you commit (`F7`) or roll back (`F8`).',
      'pt-br':
        'Pergunte por que uma consulta está lenta: o agente lê a estrutura, roda `EXPLAIN ANALYZE` numa sessão própria, sugere um índice e mede de novo, mostrando cada comando que executou. No SQL, o modo Leitura é garantido pelo próprio banco; o modo Livre mantém as escritas numa transação que só você confirma (`F7`) ou desfaz (`F8`).',
    },
    points: {
      en: [
        'Runs on Anthropic, OpenAI or xAI with your own key, on any OpenRouter model that can call tools, or on a local model with Ollama, chosen from one list',
        'The API keys come from the environment or the system keyring, never from a file',
        'One conversation per editor tab; its statements go to the Output history marked `[AI]`',
        'Rows sent to the model are capped by `max_rows`; a notice about what leaves your machine is accepted once per connection and provider',
        'Use a database user that only has `SELECT` for a full guarantee',
        'On MongoDB it writes shell scripts, and asks before what a transaction cannot undo',
      ],
      'pt-br': [
        'Roda na Anthropic, na OpenAI ou na xAI com a sua chave, em qualquer modelo do OpenRouter que use ferramentas ou num modelo local com o Ollama, escolhido numa lista só',
        'As chaves de API vêm do ambiente ou do chaveiro do sistema, nunca de um arquivo',
        'Uma conversa por aba do editor; os comandos dela entram no histórico da Saída marcados com `[IA]`',
        'As linhas enviadas ao modelo são limitadas por `max_rows`; um aviso sobre o que sai da sua máquina é aceito uma vez por conexão e provedor',
        'Use um usuário de banco que só tenha `SELECT` para uma garantia total',
        'No MongoDB ele escreve scripts do shell, e pergunta antes do que uma transação não desfaz',
      ],
    },
  },
  {
    id: 'editor',
    mode: 'tui',
    demo: 'editor',
    docs: 'guides/editor',
    title: { en: 'SQL editor with tabs', 'pt-br': 'Editor SQL com abas' },
    body: {
      en: 'Each open file and each console is a tab with its own connection. `F5` or `Ctrl+Enter` runs the statement under the cursor, or the selected text.',
      'pt-br':
        'Cada arquivo aberto e cada console é uma aba com a sua própria conexão. `F5` ou `Ctrl+Enter` executa o statement sob o cursor, ou o texto selecionado.',
    },
    points: {
      en: [
        '`Ctrl+T` opens a console, `Ctrl+S` saves, `Ctrl+PgDn` / `Ctrl+PgUp` switch tabs',
        'A file remembers the connection and database you chose for it',
        'A Files panel for your SQL workspace, which follows `.editorconfig`',
        '`F1`–`F4` show and hide the panels, `F11` makes the editor fullscreen',
        'Paste a query from your code as is: `${id}`, `:name`, `$1` and `?` ask for their values; inside a subquery or a CTE, `F5` asks which part to run',
      ],
      'pt-br': [
        '`Ctrl+T` abre um console, `Ctrl+S` salva, `Ctrl+PgDn` / `Ctrl+PgUp` trocam de aba',
        'Um arquivo lembra a conexão e o banco que você escolheu para ele',
        'Um painel de Arquivos para o seu workspace SQL, que segue o `.editorconfig`',
        '`F1`–`F4` mostram e escondem os painéis, `F11` deixa o editor em tela cheia',
        'Cole a query do seu código como está: `${id}`, `:name`, `$1` e `?` pedem os valores; dentro de uma subquery ou de um CTE, o `F5` pergunta qual parte executar',
      ],
    },
  },
  {
    id: 'results',
    mode: 'tui',
    demo: 'results',
    docs: 'guides/results',
    title: { en: 'Paged result grid', 'pt-br': 'Grade de resultados paginada' },
    body: {
      en: 'Every statement that returns rows gets its own result tab, and so does one that fails. Large results load page by page.',
      'pt-br':
        'Cada statement que devolve linhas ganha a sua aba de resultado, e um que falha também. Resultados grandes carregam página por página.',
    },
    points: {
      en: [
        '`Shift` plus a movement key, or a mouse drag, selects a range',
        'With several cells selected, the status bar shows their sum, average, minimum, maximum and count; a click on a header selects the whole column',
        '`Enter` opens the whole value of a cell; JSON is shown re-indented',
        '`/` searches the loaded cells, `n` / `N` go to the next and previous match',
        '`[` and `]` move between the result tabs of a run',
      ],
      'pt-br': [
        '`Shift` mais uma tecla de movimento, ou um arrasto do mouse, seleciona um intervalo',
        'Com várias células selecionadas, a barra de status mostra soma, média, mínimo, máximo e quantidade; um clique no cabeçalho seleciona a coluna inteira',
        '`Enter` abre o valor inteiro de uma célula; JSON aparece reindentado',
        '`/` busca nas células carregadas, `n` / `N` vão para a ocorrência seguinte e a anterior',
        '`[` e `]` passam pelas abas de resultado de uma execução',
      ],
    },
  },
  {
    id: 'connections',
    mode: 'tui',
    demo: 'connections',
    docs: 'guides/connections',
    title: { en: 'PostgreSQL, MySQL, MariaDB, SQLite and MongoDB', 'pt-br': 'PostgreSQL, MySQL, MariaDB, SQLite e MongoDB' },
    body: {
      en: 'Add, edit and test connections in the Databases panel and browse their schemas as a tree. Connecting runs in the background and never blocks the interface.',
      'pt-br':
        'Adicione, edite e teste conexões no painel de Bancos e navegue pelos schemas em árvore. Conectar roda em segundo plano e nunca trava a interface.',
    },
    points: {
      en: [
        'SQLite, PostgreSQL 13+, MySQL 8.0+, MariaDB 10.6+ and MongoDB 6.0+, where a `SELECT` in SQL also runs',
        'TLS from `disable` to `verify-full`, with a CA file of your own',
        'Passwords in the system keyring, asked for when needed, or none; never written to a file',
        '`Ctrl+T` in the form tests a connection without saving it',
        '`F9` sends the database’s own cancel: `pg_cancel_backend`, `KILL QUERY` or `killOp`',
      ],
      'pt-br': [
        'SQLite, PostgreSQL 13+, MySQL 8.0+, MariaDB 10.6+ e MongoDB 6.0+, onde um `SELECT` em SQL também roda',
        'TLS de `disable` a `verify-full`, com um arquivo de CA seu',
        'Senhas no keyring do sistema, pedidas quando precisa ou nenhuma; nunca gravadas em arquivo',
        '`Ctrl+T` no formulário testa a conexão sem salvar',
        '`F9` envia o cancelamento do próprio banco: `pg_cancel_backend`, `KILL QUERY` ou `killOp`',
      ],
    },
  },
  {
    id: 'ssh-tunnel',
    mode: 'tui',
    demo: 'ssh-tunnel',
    docs: 'guides/ssh-tunnels',
    title: { en: 'SSH tunnels', 'pt-br': 'Túneis SSH' },
    body: {
      en: 'Turn on SSH tunnel in the connection form and name an alias of your `~/.ssh/config`. databasetui opens the SSH connection itself, in the background, and every tab of that connection shares the tunnel.',
      'pt-br':
        'Ligue o túnel SSH no formulário da conexão e informe um alias do seu `~/.ssh/config`. O databasetui abre a conexão SSH sozinho, em segundo plano, e todas as abas daquela conexão compartilham o túnel.',
    },
    points: {
      en: [
        'Reads `~/.ssh/config`: `Host`, `Match`, `Include`, `ProxyJump` chains and `ProxyCommand`',
        'ssh-agent, ed25519, ECDSA and RSA keys, certificates, passwords and one-time codes',
        'Checks `known_hosts`; a host key that changed is always an error',
        'Test connection reports each step: `SSH ok: <host> (<algorithm>) · <product> <version>`',
      ],
      'pt-br': [
        'Lê o `~/.ssh/config`: `Host`, `Match`, `Include`, cadeias de `ProxyJump` e `ProxyCommand`',
        'ssh-agent, chaves ed25519, ECDSA e RSA, certificados, senhas e códigos de uso único',
        'Confere o `known_hosts`; uma chave de host que mudou é sempre um erro',
        'Testar conexão informa cada etapa: `SSH ok: <host> (<algoritmo>) · <produto> <versão>`',
      ],
    },
  },
  {
    id: 'autocomplete',
    mode: 'tui',
    demo: 'autocomplete',
    docs: 'guides/autocomplete-snippets',
    title: { en: 'Autocomplete', 'pt-br': 'Autocomplete' },
    body: {
      en: 'The suggestion list opens by itself while you type. It reads the statement around the cursor, so it follows subqueries, CTEs and aliases, even while the statement is incomplete.',
      'pt-br':
        'A lista de sugestões abre sozinha enquanto você digita. Ela lê o statement em volta do cursor, então acompanha subconsultas, CTEs e aliases, mesmo com o statement incompleto.',
    },
    points: {
      en: [
        'After `JOIN`: the whole clause, built from the foreign keys (`customers c ON c.id = o.customer_id`)',
        'After `alias.`: the columns of that table, with their types',
        'Fuzzy matching that ignores case and accents; names that need quoting are quoted for the dialect',
        'On MongoDB: collections, methods, the fields of a collection and the `$` operators, and the same collections and fields in a `SELECT`',
        'Metadata loads in the background, so typing never waits for the network',
      ],
      'pt-br': [
        'Depois de `JOIN`: a cláusula inteira, montada com as chaves estrangeiras (`customers c ON c.id = o.customer_id`)',
        'Depois de `alias.`: as colunas daquela tabela, com seus tipos',
        'Busca aproximada que ignora maiúsculas e acentos; nomes que precisam de aspas recebem as do dialeto',
        'No MongoDB: coleções, métodos, os campos de uma coleção e os operadores `$`, e as mesmas coleções e campos num `SELECT`',
        'Os metadados carregam em segundo plano, então digitar nunca espera a rede',
      ],
    },
  },
  {
    id: 'snippets',
    mode: 'tui',
    demo: 'snippets',
    docs: 'guides/autocomplete-snippets',
    title: { en: 'Snippets', 'pt-br': 'Snippets' },
    body: {
      en: 'A snippet is an abbreviation that expands into SQL with fields to fill in. `Tab` goes to the next field, and a field used twice copies what you type in the first one.',
      'pt-br':
        'Um snippet é uma abreviação que vira SQL com campos para preencher. `Tab` vai para o próximo campo, e um campo usado duas vezes copia o que você digita no primeiro.',
    },
    points: {
      en: [
        '13 built-in snippets: `sel`, `selw`, `ins`, `upd`, `del`, `cte`, `ljoin`, `case`…',
        'Your own in `snippets.toml`, for every dialect or only some',
        'Default values, nested fields and where the cursor ends (`$0`)',
        '“Reload snippets” in the command palette reads the file again',
      ],
      'pt-br': [
        '13 snippets prontos: `sel`, `selw`, `ins`, `upd`, `del`, `cte`, `ljoin`, `case`…',
        'Os seus no `snippets.toml`, para todos os dialetos ou só alguns',
        'Valores padrão, campos aninhados e onde o cursor termina (`$0`)',
        '“Recarregar snippets” na paleta de comandos lê o arquivo de novo',
      ],
    },
  },
  {
    id: 'explain',
    mode: 'tui',
    demo: 'explain',
    docs: 'guides/explain',
    title: { en: 'EXPLAIN as a tree', 'pt-br': 'EXPLAIN em árvore' },
    body: {
      en: '`Ctrl+E` shows the plan of the statement under the cursor without running it. `Alt+E` runs it with `EXPLAIN ANALYZE` inside a transaction or a savepoint that is undone on every outcome; on MongoDB it only runs reads.',
      'pt-br':
        '`Ctrl+E` mostra o plano do statement sob o cursor sem executá-lo. `Alt+E` executa com `EXPLAIN ANALYZE` dentro de uma transação ou de um savepoint que é desfeito em qualquer desfecho; no MongoDB ele só roda leituras.',
    },
    points: {
      en: [
        'Cost, estimated and real rows, loops, time and each node’s share',
        'The most expensive node is highlighted; row counts off by 10× or more are marked',
        '`v` shows every attribute of a node, `r` the raw text the database returned',
        'PostgreSQL, MySQL, MariaDB and SQLite, each with its own `EXPLAIN`, and MongoDB’s `find`, `aggregate` and `SELECT`',
      ],
      'pt-br': [
        'Custo, linhas estimadas e reais, loops, tempo e a parte de cada nó',
        'O nó mais caro fica destacado; contagens erradas por 10× ou mais ficam marcadas',
        '`v` mostra todos os atributos de um nó, `r` o texto bruto que o banco devolveu',
        'PostgreSQL, MySQL, MariaDB e SQLite, cada um com o seu `EXPLAIN`, e o `find`, o `aggregate` e o `SELECT` do MongoDB',
      ],
    },
  },
  {
    id: 'format',
    mode: 'tui',
    demo: 'format',
    docs: 'guides/format-sql',
    title: { en: 'Format SQL', 'pt-br': 'Formatar SQL' },
    body: {
      en: '`Ctrl+Alt+L` or `Alt+Shift+F` formats the file or the selected lines, as one undo step. Every result is checked against the input, and a statement that does not pass stays as it was.',
      'pt-br':
        '`Ctrl+Alt+L` ou `Alt+Shift+F` formata o arquivo ou as linhas selecionadas, em um só passo de desfazer. Todo resultado é conferido com a entrada, e um statement que não passa fica como estava.',
    },
    points: {
      en: [
        'Each clause starts a line; a long list breaks one item per line',
        'Names keep their case; keywords go `upper`, `lower` or `preserve`',
        'Follows `max_line_length` and the indentation of `.editorconfig`',
        'The cursor stays on the same token',
      ],
      'pt-br': [
        'Cada cláusula começa uma linha; uma lista longa quebra um item por linha',
        'Nomes mantêm a caixa; palavras-chave ficam em `upper`, `lower` ou `preserve`',
        'Segue o `max_line_length` e a indentação do `.editorconfig`',
        'O cursor fica no mesmo token',
      ],
    },
  },
  {
    id: 'transactions',
    mode: 'tui',
    demo: 'transactions',
    docs: 'guides/transactions',
    title: { en: 'Transactions', 'pt-br': 'Transações' },
    body: {
      en: 'In manual mode a transaction opens by itself before the first statement (on MongoDB, at the first write). The tab shows its state, and closing it or quitting with a transaction open asks you to commit or roll back first.',
      'pt-br':
        'No modo manual uma transação abre sozinha antes do primeiro statement (no MongoDB, na primeira escrita). A aba mostra o estado, e fechá-la ou sair com uma transação aberta pede commit ou rollback antes.',
    },
    points: {
      en: [
        '`TX`, `TX!`, `TX?` and `MANUAL` on the tab label and the editor border',
        'Your own `BEGIN`, `COMMIT`, `ROLLBACK` and savepoints work in both modes',
        'On PostgreSQL, statements that cannot run in a transaction are refused before they are sent',
        'Production connections start in manual mode; MongoDB has it on replica sets and sharded clusters',
      ],
      'pt-br': [
        '`TX`, `TX!`, `TX?` e `MANUAL` no rótulo da aba e na borda do editor',
        'Os seus `BEGIN`, `COMMIT`, `ROLLBACK` e savepoints funcionam nos dois modos',
        'No PostgreSQL, statements que não podem rodar numa transação são recusados antes de serem enviados',
        'Conexões de produção começam no modo manual; o MongoDB o tem em replica sets e clusters shardados',
      ],
    },
  },
  {
    id: 'production',
    mode: 'tui',
    demo: 'production',
    docs: 'guides/production-safety',
    title: { en: 'Production safety', 'pt-br': 'Segurança em produção' },
    body: {
      en: 'Mark a connection as Production and every run is checked before it is sent. A `DELETE` or `UPDATE` without `WHERE`, a `DROP` or a `TRUNCATE` opens a dialog that lists them and says why.',
      'pt-br':
        'Marque uma conexão como Produção e cada execução é conferida antes de ser enviada. Um `DELETE` ou `UPDATE` sem `WHERE`, um `DROP` ou um `TRUNCATE` abre um diálogo que os lista e diz por quê.',
    },
    points: {
      en: [
        'A red `●` before its name in the tree and on its tabs',
        'Its tabs open in manual transaction mode',
        'A `WHERE` inside a subquery does not count; CTEs and MySQL’s multi-table form are checked too',
        'Errors show their line and column, and `Enter` in the Output goes to them',
      ],
      'pt-br': [
        'Um `●` vermelho antes do nome na árvore e nas abas',
        'As abas abrem no modo de transação manual',
        'Um `WHERE` dentro de uma subconsulta não conta; CTEs e a forma multitabela do MySQL também são conferidas',
        'Erros mostram linha e coluna, e `Enter` na Saída leva até eles',
      ],
    },
  },
  {
    id: 'export',
    mode: 'tui',
    demo: 'export',
    docs: 'guides/results',
    title: { en: 'Copy in 8 formats, export to a file', 'pt-br': 'Cópia em 8 formatos e exportação' },
    body: {
      en: '`y` copies the selection, `Y` chooses the format and the header, and `e` writes the result to a file. When more pages remain, “all rows” streams every row to the file.',
      'pt-br':
        '`y` copia a seleção, `Y` escolhe o formato e o cabeçalho, e `e` grava o resultado em um arquivo. Quando ainda há páginas, “todas as linhas” leva cada linha para o arquivo em streaming.',
    },
    points: {
      en: [
        'Copying works over SSH too, through OSC 52',
        '`NULL` written the way each format expects, bytes in full as hex',
        'The file is written aside and renamed at the end; a failed or cancelled export leaves nothing',
        'An existing file asks before it is replaced',
      ],
      'pt-br': [
        'Copiar funciona por SSH também, via OSC 52',
        '`NULL` escrito do jeito que cada formato espera, bytes inteiros em hex',
        'O arquivo é gravado à parte e renomeado no fim; uma exportação que falha ou é cancelada não deixa nada',
        'Um arquivo que já existe pede confirmação antes de ser substituído',
      ],
    },
  },
  {
    id: 'find-replace',
    mode: 'tui',
    demo: 'find-replace',
    docs: 'guides/editor',
    title: { en: 'Find and replace', 'pt-br': 'Buscar e substituir' },
    body: {
      en: '`Ctrl+F` opens the find bar at the bottom of the editor and `Ctrl+H` adds the replacement. Replacing all is one undo step.',
      'pt-br':
        '`Ctrl+F` abre a barra de busca embaixo do editor e `Ctrl+H` mostra também a substituição. Substituir tudo é um só passo de desfazer.',
    },
    points: {
      en: [
        '`Alt+C`, `Alt+W` and `Alt+R` toggle case, whole word and regex',
        'With regex on, `$1` and `${name}` in the replacement expand to groups',
        'A single-line selection becomes the query',
      ],
      'pt-br': [
        '`Alt+C`, `Alt+W` e `Alt+R` ligam e desligam maiúsculas, palavra inteira e regex',
        'Com regex, `$1` e `${name}` na substituição viram os grupos',
        'Uma seleção de uma linha vira o texto buscado',
      ],
    },
  },
  {
    id: 'palette',
    mode: 'tui',
    demo: 'palette',
    docs: 'guides/editor',
    title: { en: 'Command palette', 'pt-br': 'Paleta de comandos' },
    body: {
      en: '`Ctrl+P` opens a fuzzy-searchable list of the actions, and `Enter` runs the one chosen: typing `exp` finds “Export…”.',
      'pt-br':
        '`Ctrl+P` abre uma lista das ações com busca aproximada, e `Enter` executa a escolhida: digitar `exp` acha “Exportar…”.',
    },
    points: {
      en: [
        'Actions without a default key: “Toggle autocommit/manual”, “Toggle standard/vim keymap”…',
        '“Reload metadata” and “Reload snippets”',
        'Shows the keys of each action, yours included',
      ],
      'pt-br': [
        'Ações sem tecla padrão: “Alternar autocommit/manual”, “Alternar teclado padrão/vim”…',
        '“Recarregar metadados” e “Recarregar snippets”',
        'Mostra as teclas de cada ação, inclusive as suas',
      ],
    },
  },
  {
    id: 'vim',
    mode: 'tui',
    demo: 'vim',
    docs: 'guides/vim-mode',
    title: { en: 'Vim mode', 'pt-br': 'Modo vim' },
    body: {
      en: 'Set `keymap = "vim"` in `config.toml`, or switch from the command palette. Normal, insert, visual, visual line and visual block modes in the editor, and vim navigation in the panels.',
      'pt-br':
        'Defina `keymap = "vim"` no `config.toml`, ou troque pela paleta de comandos. Modos normal, inserção, visual, visual de linha e visual de bloco no editor, e navegação vim nos painéis.',
    },
    points: {
      en: [
        'Operators `d c y =` with motions and text objects (`ci(`, `d/from<CR>`, `=ip`)',
        '`.` repeats, counts, `/` and `?` search, `*` and `#`',
        '`:w`, `:q`, `:e`, `:{N}` and `:s` with ranges and flags',
        '`<Space>r` runs, `<Space>e` explains, `<Space>f` formats',
        'The global shortcuts work in every mode',
      ],
      'pt-br': [
        'Operadores `d c y =` com movimentos e objetos de texto (`ci(`, `d/from<CR>`, `=ip`)',
        '`.` repete, contagens, busca com `/` e `?`, `*` e `#`',
        '`:w`, `:q`, `:e`, `:{N}` e `:s` com intervalos e flags',
        '`<Space>r` executa, `<Space>e` explica, `<Space>f` formata',
        'Os atalhos globais funcionam em todos os modos',
      ],
    },
  },
  {
    id: 'mouse',
    mode: 'tui',
    demo: 'mouse',
    docs: 'guides/mouse',
    title: { en: 'Mouse', 'pt-br': 'Mouse' },
    body: {
      en: 'The mouse works in the panels, the tabs, the dividers, the dialogs and the editor. In the editor it moves the cursor and selects; it never changes the text.',
      'pt-br':
        'O mouse funciona nos painéis, nas abas, nos divisores, nos diálogos e no editor. No editor ele move o cursor e seleciona; nunca muda o texto.',
    },
    points: {
      en: [
        'Drag across the grid to select a range; double click a cell to see its value',
        'Drag the dividers to resize the panels',
        'Double click selects a word, triple click a line',
        'With the vim keymap it works as vim with `mouse=a`',
      ],
      'pt-br': [
        'Arraste na grade para selecionar um intervalo; clique duplo numa célula mostra o valor',
        'Arraste os divisores para mudar o tamanho dos painéis',
        'Clique duplo seleciona uma palavra, clique triplo uma linha',
        'Com o teclado vim funciona como o vim com `mouse=a`',
      ],
    },
  },
  {
    id: 'themes',
    mode: 'tui',
    demo: 'themes',
    docs: 'customization/theme',
    title: { en: 'Themes and colors', 'pt-br': 'Temas e cores' },
    body: {
      en: '`[theme]` in `config.toml` picks the dark or the light palette and can override any of its 21 named colors with `#rrggbb` or a palette index.',
      'pt-br':
        '`[theme]` no `config.toml` escolhe a paleta escura ou a clara e pode trocar qualquer uma das suas 21 cores com nome por `#rrggbb` ou um índice da paleta.',
    },
    points: {
      en: [
        'Truecolor when the terminal says so, 256 colors otherwise',
        '`colors = "truecolor"` or `"256"` when tmux or SSH hide it',
        'A mistake in one color keeps the rest of the file',
      ],
      'pt-br': [
        'Truecolor quando o terminal avisa, 256 cores no resto',
        '`colors = "truecolor"` ou `"256"` quando o tmux ou o SSH escondem isso',
        'Um erro em uma cor mantém o resto do arquivo',
      ],
    },
  },
  {
    id: 'keys',
    mode: 'tui',
    docs: 'customization/remapping-keys',
    title: { en: 'Remappable keys', 'pt-br': 'Teclas remapeáveis' },
    body: {
      en: 'Every action of the shortcut tables can get other keys, one or a list, and `[]` leaves an action without one. The help, the palette and the messages that name a key show yours.',
      'pt-br':
        'Toda ação das tabelas de atalhos pode ganhar outras teclas, uma ou uma lista, e `[]` deixa a ação sem tecla. A ajuda, a paleta e as mensagens que citam uma tecla mostram as suas.',
    },
    points: {
      en: [
        'Tables `[keys]`, `[keys.files]`, `[keys.databases]`, `[keys.result]`, `[keys.plan]`, `[keys.output]`, `[keys.vim]`',
        'The vim leader and the keys after it can change too',
        '`F12` lists every key, yours included',
      ],
      'pt-br': [
        'Tabelas `[keys]`, `[keys.files]`, `[keys.databases]`, `[keys.result]`, `[keys.plan]`, `[keys.output]`, `[keys.vim]`',
        'O leader do vim e as teclas depois dele também mudam',
        '`F12` lista todas as teclas, inclusive as suas',
      ],
    },
    snippet: {
      title: '~/.config/databasetui/config.toml',
      code: {
        en: `[keys]                       # global and outside-the-editor actions
run = ["F5", "Ctrl+Enter"]   # one key or a list; replaces the default keys
format = "Alt+Shift+F"
explain_analyze = []         # no key (still in the palette)
toggle_keymap = "Ctrl+Alt+K" # palette-only actions take keys too

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # or ",", "\\\\", ...
run = "r"                    # the key after the leader`,
        'pt-br': `[keys]                       # ações globais e de fora do editor
run = ["F5", "Ctrl+Enter"]   # uma tecla ou uma lista; substitui as padrão
format = "Alt+Shift+F"
explain_analyze = []         # sem atalho (continua na paleta)
toggle_keymap = "Ctrl+Alt+K" # ações só da paleta também aceitam tecla

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # ou ",", "\\\\", …
run = "r"                    # a tecla depois da leader`,
      },
    },
  },
  {
    id: 'language',
    mode: 'tui',
    docs: 'customization/language',
    title: { en: 'English and Portuguese', 'pt-br': 'Inglês e português' },
    body: {
      en: 'Set `language = "en"` or `"pt-BR"` in `config.toml`. Without it, `LANG` or `LC_ALL` starting with `pt` selects Portuguese, and anything else English.',
      'pt-br':
        'Defina `language = "en"` ou `"pt-BR"` no `config.toml`. Sem isso, `LANG` ou `LC_ALL` começando com `pt` escolhe português, e qualquer outro valor, inglês.',
    },
    points: {
      en: [
        'Picked from your locale when `config.toml` does not say',
        'The descriptions of the built-in snippets are translated too',
        'The documentation and this site are in both languages',
      ],
      'pt-br': [
        'Escolhido pelo seu locale quando o `config.toml` não diz',
        'As descrições dos snippets prontos também são traduzidas',
        'A documentação e este site estão nos dois idiomas',
      ],
    },
    snippet: {
      title: '~/.config/databasetui/config.toml',
      code: {
        en: `language = "en"   # or "pt-BR"

# Not set: LANG or LC_ALL starting with "pt"
# selects Portuguese, anything else English.`,
        'pt-br': `language = "pt-BR"   # ou "en"

# Sem isso: LANG ou LC_ALL começando com "pt"
# escolhe português, qualquer outro valor, inglês.`,
      },
    },
  },
  {
    id: 'session',
    mode: 'tui',
    demo: 'session',
    docs: 'guides/editor',
    title: { en: 'Session and drafts', 'pt-br': 'Sessão e rascunhos' },
    body: {
      en: 'databasetui saves the session every 5 seconds when something changed, and on quit. Unsaved tabs are also written as drafts, which bring their text back after a crash.',
      'pt-br':
        'O databasetui salva a sessão a cada 5 segundos quando algo mudou, e ao sair. Abas não salvas também viram rascunhos, que trazem o texto de volta depois de uma falha.',
    },
    points: {
      en: [
        'Open tabs, the connection of each, cursors, the active tab and the visible panels',
        'Consoles keep their text, so quitting only asks about unsaved files',
        'Panel sizes are kept in the session too',
        'A second databasetui over the same folder never touches the first one’s files',
      ],
      'pt-br': [
        'Abas abertas, a conexão de cada uma, cursores, a aba ativa e os painéis visíveis',
        'Consoles guardam o texto, então sair só pergunta sobre arquivos não salvos',
        'Os tamanhos dos painéis também ficam na sessão',
        'Um segundo databasetui sobre a mesma pasta nunca mexe nos arquivos do primeiro',
      ],
    },
  },
  {
    id: 'output',
    mode: 'tui',
    demo: 'output',
    docs: 'guides/output-history',
    title: { en: 'Output and history', 'pt-br': 'Saída e histórico' },
    body: {
      en: 'The Output panel records every run. `Enter` on an error goes to it in the editor, and `o` opens the SQL of any entry in a new console.',
      'pt-br':
        'O painel de Saída registra cada execução. `Enter` em um erro leva até ele no editor, e `o` abre o SQL de qualquer entrada em um console novo.',
    },
    points: {
      en: [
        'A large `SELECT` shows `500+ rows`, then its final count',
        '`f` shows all entries, the current tab’s or its connection’s',
        '`/` filters by SQL, connection or error, ignoring case and accents',
        'Kept in `history.sqlite`: the last 5,000 entries',
      ],
      'pt-br': [
        'Um `SELECT` grande aparece como `500+ linhas`, depois com a contagem final',
        '`f` mostra todas as entradas, as da aba atual ou as da conexão dela',
        '`/` filtra por SQL, conexão ou erro, ignorando maiúsculas e acentos',
        'Guardado no `history.sqlite`: as últimas 5.000 entradas',
      ],
    },
  },
];
