// The features shown on the landing page, in page order: the wall lists every entry and each
// one gets a section of its own. Adding a feature is adding an entry here (and, when it has
// a recording, a demo in ../../../demos).
//
// Every fact comes from the documentation in docs/en and docs/pt-BR; keep them in step with
// it. Text between backticks is shown as code. scripts/check-features.mjs checks the list
// before every build (ids, demo files, docs pages, both languages).
//
// Plain TypeScript with no imports, so that Node can load it as it is (check-features.mjs).

export type Lang = 'en' | 'pt-br';

export interface Feature {
  /** The section's anchor: /#<id>. */
  id: string;
  /** The name of a demo of demos/ (site/public/media/<demo>.webm, .mp4, docs/media/<demo>.png). */
  demo?: string;
  /** The docs page without .md, relative to docs/<lang>/, e.g. 'guides/ssh-tunnels'. */
  docs: string;
  title: Record<Lang, string>;
  /** One line, for the wall. */
  tagline: Record<Lang, string>;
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
    id: 'editor',
    demo: 'editor',
    docs: 'guides/editor',
    title: { en: 'SQL editor with tabs', 'pt-br': 'Editor SQL com abas' },
    tagline: {
      en: 'Run the statement under the cursor, or a selection, from files and consoles.',
      'pt-br': 'Execute o statement sob o cursor, ou a seleção, em arquivos e consoles.',
    },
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
      ],
      'pt-br': [
        '`Ctrl+T` abre um console, `Ctrl+S` salva, `Ctrl+PgDn` / `Ctrl+PgUp` trocam de aba',
        'Um arquivo lembra a conexão e o banco que você escolheu para ele',
        'Um painel de Arquivos para o seu workspace SQL, que segue o `.editorconfig`',
        '`F1`–`F4` mostram e escondem os painéis, `F11` deixa o editor em tela cheia',
      ],
    },
  },
  {
    id: 'results',
    demo: 'results',
    docs: 'guides/results',
    title: { en: 'Paged result grid', 'pt-br': 'Grade de resultados paginada' },
    tagline: {
      en: 'One result tab per statement, with range selection, a cell viewer and search.',
      'pt-br': 'Uma aba de resultado por statement, com seleção de intervalo, visualizador de célula e busca.',
    },
    body: {
      en: 'Every statement that returns rows gets its own result tab, and so does one that fails. Large results load page by page.',
      'pt-br':
        'Cada statement que devolve linhas ganha a sua aba de resultado, e um que falha também. Resultados grandes carregam página por página.',
    },
    points: {
      en: [
        '`Shift` plus a movement key, or a mouse drag, selects a range',
        '`Enter` opens the whole value of a cell; JSON is shown re-indented',
        '`/` searches the loaded cells, `n` / `N` go to the next and previous match',
        '`[` and `]` move between the result tabs of a run',
      ],
      'pt-br': [
        '`Shift` mais uma tecla de movimento, ou um arrasto do mouse, seleciona um intervalo',
        '`Enter` abre o valor inteiro de uma célula; JSON aparece reindentado',
        '`/` busca nas células carregadas, `n` / `N` vão para a ocorrência seguinte e a anterior',
        '`[` e `]` passam pelas abas de resultado de uma execução',
      ],
    },
  },
  {
    id: 'connections',
    demo: 'connections',
    docs: 'guides/connections',
    title: { en: 'PostgreSQL, MySQL, MariaDB and SQLite', 'pt-br': 'PostgreSQL, MySQL, MariaDB e SQLite' },
    tagline: {
      en: 'Saved connections with TLS, passwords in the keyring and a real server-side cancel.',
      'pt-br': 'Conexões salvas com TLS, senhas no keyring e cancelamento de verdade no servidor.',
    },
    body: {
      en: 'Add, edit and test connections in the Databases panel and browse their schemas as a tree. Connecting runs in the background and never blocks the interface.',
      'pt-br':
        'Adicione, edite e teste conexões no painel de Bancos e navegue pelos schemas em árvore. Conectar roda em segundo plano e nunca trava a interface.',
    },
    points: {
      en: [
        'SQLite, PostgreSQL 13+, MySQL 8.0+ and MariaDB 10.6+',
        'TLS from `disable` to `verify-full`, with a CA file of your own',
        'Passwords in the system keyring, asked for when needed, or none; never written to a file',
        '`Ctrl+T` in the form tests a connection without saving it',
        '`F9` sends the database’s own cancel: `pg_cancel_backend` or `KILL QUERY`',
      ],
      'pt-br': [
        'SQLite, PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+',
        'TLS de `disable` a `verify-full`, com um arquivo de CA seu',
        'Senhas no keyring do sistema, pedidas quando precisa ou nenhuma; nunca gravadas em arquivo',
        '`Ctrl+T` no formulário testa a conexão sem salvar',
        '`F9` envia o cancelamento do próprio banco: `pg_cancel_backend` ou `KILL QUERY`',
      ],
    },
  },
  {
    id: 'ssh-tunnel',
    demo: 'ssh-tunnel',
    docs: 'guides/ssh-tunnels',
    title: { en: 'SSH tunnels', 'pt-br': 'Túneis SSH' },
    tagline: {
      en: 'Reach a database behind a bastion, or a chain of them, with the built-in SSH client.',
      'pt-br': 'Alcance um banco atrás de um bastion, ou de uma cadeia deles, com o cliente SSH embutido.',
    },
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
    demo: 'autocomplete',
    docs: 'guides/autocomplete-snippets',
    title: { en: 'Autocomplete', 'pt-br': 'Autocomplete' },
    tagline: {
      en: 'Tables, columns with their types and whole `JOIN … ON` clauses from the foreign keys.',
      'pt-br': 'Tabelas, colunas com seus tipos e cláusulas `JOIN … ON` inteiras a partir das chaves estrangeiras.',
    },
    body: {
      en: 'The suggestion list opens by itself while you type. It reads the statement around the cursor, so it follows subqueries, CTEs and aliases, even while the statement is incomplete.',
      'pt-br':
        'A lista de sugestões abre sozinha enquanto você digita. Ela lê o statement em volta do cursor, então acompanha subconsultas, CTEs e aliases, mesmo com o statement incompleto.',
    },
    points: {
      en: [
        'After `JOIN`: the whole clause, built from the foreign keys (`customers c ON c.id = o.customer_id`)',
        'After `alias.`: the columns of that table, with their types',
        'Fuzzy matching that ignores case and accents',
        'Names that need quoting are quoted for the dialect',
        'Metadata loads in the background, so typing never waits for the network',
      ],
      'pt-br': [
        'Depois de `JOIN`: a cláusula inteira, montada com as chaves estrangeiras (`customers c ON c.id = o.customer_id`)',
        'Depois de `alias.`: as colunas daquela tabela, com seus tipos',
        'Busca aproximada que ignora maiúsculas e acentos',
        'Nomes que precisam de aspas recebem as aspas do dialeto',
        'Os metadados carregam em segundo plano, então digitar nunca espera a rede',
      ],
    },
  },
  {
    id: 'snippets',
    demo: 'snippets',
    docs: 'guides/autocomplete-snippets',
    title: { en: 'Snippets', 'pt-br': 'Snippets' },
    tagline: {
      en: 'Type `sel`, press `Tab` and fill in the fields.',
      'pt-br': 'Digite `sel`, aperte `Tab` e preencha os campos.',
    },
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
    demo: 'explain',
    docs: 'guides/explain',
    title: { en: 'EXPLAIN as a tree', 'pt-br': 'EXPLAIN em árvore' },
    tagline: {
      en: 'Query plans as a tree, and `EXPLAIN ANALYZE` that always rolls back.',
      'pt-br': 'Planos de consulta em árvore, e `EXPLAIN ANALYZE` que sempre é desfeito.',
    },
    body: {
      en: '`Ctrl+E` shows the plan of the statement under the cursor without running it. `Alt+E` runs it with `EXPLAIN ANALYZE` inside a transaction or a savepoint that is undone on every outcome.',
      'pt-br':
        '`Ctrl+E` mostra o plano do statement sob o cursor sem executá-lo. `Alt+E` executa com `EXPLAIN ANALYZE` dentro de uma transação ou de um savepoint que é desfeito em qualquer desfecho.',
    },
    points: {
      en: [
        'Cost, estimated and real rows, loops, time and each node’s share',
        'The most expensive node is highlighted; row counts off by 10× or more are marked',
        '`v` shows every attribute of a node, `r` the raw text the database returned',
        'PostgreSQL, MySQL, MariaDB and SQLite, each with its own `EXPLAIN`',
      ],
      'pt-br': [
        'Custo, linhas estimadas e reais, loops, tempo e a parte de cada nó',
        'O nó mais caro fica destacado; contagens erradas por 10× ou mais ficam marcadas',
        '`v` mostra todos os atributos de um nó, `r` o texto bruto que o banco devolveu',
        'PostgreSQL, MySQL, MariaDB e SQLite, cada um com o seu `EXPLAIN`',
      ],
    },
  },
  {
    id: 'format',
    demo: 'format',
    docs: 'guides/format-sql',
    title: { en: 'Format SQL', 'pt-br': 'Formatar SQL' },
    tagline: {
      en: 'Lays out SQL, changing only whitespace and the case of keywords.',
      'pt-br': 'Organiza o SQL mudando só os espaços e a caixa das palavras-chave.',
    },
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
    demo: 'transactions',
    docs: 'guides/transactions',
    title: { en: 'Transactions', 'pt-br': 'Transações' },
    tagline: {
      en: 'Autocommit or manual mode per tab, `F7` to commit and `F8` to roll back.',
      'pt-br': 'Modo autocommit ou manual por aba, `F7` para commit e `F8` para rollback.',
    },
    body: {
      en: 'In manual mode a transaction opens by itself before the first statement. The tab shows its state, and closing it or quitting with a transaction open asks you to commit or roll back first.',
      'pt-br':
        'No modo manual uma transação abre sozinha antes do primeiro statement. A aba mostra o estado, e fechá-la ou sair com uma transação aberta pede commit ou rollback antes.',
    },
    points: {
      en: [
        '`TX`, `TX!`, `TX?` and `MANUAL` on the tab label and the editor border',
        'Your own `BEGIN`, `COMMIT`, `ROLLBACK` and savepoints work in both modes',
        'On PostgreSQL, statements that cannot run in a transaction are refused before they are sent',
        'Production connections start in manual mode',
      ],
      'pt-br': [
        '`TX`, `TX!`, `TX?` e `MANUAL` no rótulo da aba e na borda do editor',
        'Os seus `BEGIN`, `COMMIT`, `ROLLBACK` e savepoints funcionam nos dois modos',
        'No PostgreSQL, statements que não podem rodar numa transação são recusados antes de serem enviados',
        'Conexões de produção começam no modo manual',
      ],
    },
  },
  {
    id: 'production',
    demo: 'production',
    docs: 'guides/production-safety',
    title: { en: 'Production safety', 'pt-br': 'Segurança em produção' },
    tagline: {
      en: 'Production connections ask before destructive statements run.',
      'pt-br': 'Conexões de produção perguntam antes de rodar statements destrutivos.',
    },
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
    id: 'ai-agent',
    docs: 'guides/ai-agent',
    title: { en: 'AI agent', 'pt-br': 'Agente de IA' },
    tagline: {
      en: 'Ask about your data in plain language; `Alt+5` opens the AI tab.',
      'pt-br': 'Pergunte sobre os seus dados em linguagem natural; `Alt+5` abre a aba IA.',
    },
    body: {
      en: 'The agent reads the structure, runs queries on its own session and answers, showing every statement it ran. Read-only mode is enforced by the database; Free mode keeps its writes in a transaction that only you commit (`F7`) or roll back (`F8`).',
      'pt-br':
        'O agente lê a estrutura, roda consultas numa sessão própria e responde, mostrando cada comando que executou. O modo Leitura é garantido pelo banco; o modo Livre mantém as escritas numa transação que só você confirma (`F7`) ou desfaz (`F8`).',
    },
    points: {
      en: [
        'The API key comes from `ANTHROPIC_API_KEY` or the system keyring, never from a file',
        'One conversation per editor tab; its statements go to the Output history marked `[AI]`',
        'Rows sent to the model are capped by `max_rows`; a notice about what leaves your machine is accepted once per connection',
        'Use a database user that only has `SELECT` for a full guarantee',
      ],
      'pt-br': [
        'A chave de API vem de `ANTHROPIC_API_KEY` ou do chaveiro do sistema, nunca de um arquivo',
        'Uma conversa por aba do editor; os comandos dela entram no histórico da Saída marcados com `[IA]`',
        'As linhas enviadas ao modelo são limitadas por `max_rows`; um aviso sobre o que sai da sua máquina é aceito uma vez por conexão',
        'Use um usuário de banco que só tenha `SELECT` para uma garantia total',
      ],
    },
    snippet: {
      title: '~/.config/databasetui/config.toml',
      code: {
        en: `[ai.providers.anthropic]
model  = "claude-opus-5-5"
effort = "high"        # low | medium | high | xhigh | max

[ai.agent]
max_rows      = 200    # rows of a result sent to the model
max_steps     = 30     # tool calls per question
query_timeout = 60     # seconds per command`,
        'pt-br': `[ai.providers.anthropic]
model  = "claude-opus-5-5"
effort = "high"        # low | medium | high | xhigh | max

[ai.agent]
max_rows      = 200    # linhas de um resultado enviadas ao modelo
max_steps     = 30     # chamadas de ferramenta por pergunta
query_timeout = 60     # segundos por comando`,
      },
    },
  },
  {
    id: 'export',
    demo: 'export',
    docs: 'guides/results',
    title: { en: 'Copy in 8 formats, export to a file', 'pt-br': 'Cópia em 8 formatos e exportação' },
    tagline: {
      en: 'CSV, TSV, JSON, JSON Lines, Markdown, SQL INSERT, HTML and aligned text.',
      'pt-br': 'CSV, TSV, JSON, JSON Lines, Markdown, SQL INSERT, HTML e texto alinhado.',
    },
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
    demo: 'find-replace',
    docs: 'guides/editor',
    title: { en: 'Find and replace', 'pt-br': 'Buscar e substituir' },
    tagline: {
      en: 'Case, whole word and regex, with groups in the replacement.',
      'pt-br': 'Maiúsculas, palavra inteira e regex, com grupos na substituição.',
    },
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
    demo: 'palette',
    docs: 'guides/editor',
    title: { en: 'Command palette', 'pt-br': 'Paleta de comandos' },
    tagline: {
      en: 'Every action in one list, with fuzzy search.',
      'pt-br': 'Todas as ações em uma lista, com busca aproximada.',
    },
    body: {
      en: '`Ctrl+P` opens a fuzzy-searchable list of every action, and `Enter` runs it: typing `exp` finds “Export…”.',
      'pt-br':
        '`Ctrl+P` abre uma lista de todas as ações com busca aproximada, e `Enter` executa: digitar `exp` acha “Exportar…”.',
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
    demo: 'vim',
    docs: 'guides/vim-mode',
    title: { en: 'Vim mode', 'pt-br': 'Modo vim' },
    tagline: {
      en: 'An optional vim keymap: motions, operators, text objects, visual block and `:s`.',
      'pt-br': 'Um teclado vim opcional: movimentos, operadores, objetos de texto, visual de bloco e `:s`.',
    },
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
    demo: 'mouse',
    docs: 'guides/mouse',
    title: { en: 'Mouse', 'pt-br': 'Mouse' },
    tagline: {
      en: 'Clicks, double clicks, drags and the wheel in the panels and the editor.',
      'pt-br': 'Cliques, cliques duplos, arrastos e a roda nos painéis e no editor.',
    },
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
    demo: 'themes',
    docs: 'customization/theme',
    title: { en: 'Themes and colors', 'pt-br': 'Temas e cores' },
    tagline: {
      en: 'Dark and light palettes in truecolor, a 256-color fallback and your own colors.',
      'pt-br': 'Paletas escura e clara em truecolor, alternativa de 256 cores e as suas cores.',
    },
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
    docs: 'customization/remapping-keys',
    title: { en: 'Remappable keys', 'pt-br': 'Teclas remapeáveis' },
    tagline: {
      en: 'Change any shortcut in `config.toml`, palette-only actions included.',
      'pt-br': 'Mude qualquer atalho no `config.toml`, inclusive das ações que só estão na paleta.',
    },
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
    docs: 'customization/language',
    title: { en: 'English and Portuguese', 'pt-br': 'Inglês e português' },
    tagline: {
      en: 'The interface is in English and Brazilian Portuguese.',
      'pt-br': 'A interface está em inglês e português do Brasil.',
    },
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
    demo: 'session',
    docs: 'guides/editor',
    title: { en: 'Session and drafts', 'pt-br': 'Sessão e rascunhos' },
    tagline: {
      en: 'Tabs, connections and cursors come back when you reopen it; drafts survive a crash.',
      'pt-br': 'Abas, conexões e cursores voltam quando você reabre; rascunhos sobrevivem a uma falha.',
    },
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
    demo: 'output',
    docs: 'guides/output-history',
    title: { en: 'Output and history', 'pt-br': 'Saída e histórico' },
    tagline: {
      en: 'Every run recorded, with row counts, times and errors.',
      'pt-br': 'Cada execução registrada, com contagem de linhas, tempos e erros.',
    },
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
  {
    id: 'install',
    docs: 'getting-started/installation',
    title: { en: 'One-line install', 'pt-br': 'Instalação em uma linha' },
    tagline: {
      en: 'Prebuilt binaries for Linux and macOS, and Android through Termux.',
      'pt-br': 'Binários prontos para Linux e macOS, e Android pelo Termux.',
    },
    body: {
      en: 'The installer picks the build for your machine, checks its SHA-256 and copies `databasetui` into `~/.local/bin`. It never uses `sudo`.',
      'pt-br':
        'O instalador escolhe o build da sua máquina, confere o SHA-256 e copia o `databasetui` para `~/.local/bin`. Ele nunca usa `sudo`.',
    },
    points: {
      en: [
        'Linux x86_64 and aarch64, static, for any distribution',
        'macOS on Apple silicon and Intel',
        'Android in Termux, with the same installer',
        'A signed build provenance attestation for every release archive',
        'Or from source: `cargo install --locked --git https://github.com/brabao/DatabaseTUI`',
      ],
      'pt-br': [
        'Linux x86_64 e aarch64, estático, para qualquer distribuição',
        'macOS em Apple silicon e Intel',
        'Android no Termux, com o mesmo instalador',
        'Uma atestação assinada de proveniência do build para cada arquivo da versão',
        'Ou a partir do código: `cargo install --locked --git https://github.com/brabao/DatabaseTUI`',
      ],
    },
    snippet: {
      title: 'sh',
      code: {
        en: `# a given release, another directory:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.2.0 --to ~/bin

# where an archive came from:
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \\
  --source-ref refs/tags/v0.2.0 \\
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml`,
        'pt-br': `# um release específico, outra pasta:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.2.0 --to ~/bin

# de onde veio um arquivo:
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \\
  --source-ref refs/tags/v0.2.0 \\
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml`,
      },
    },
  },
];
