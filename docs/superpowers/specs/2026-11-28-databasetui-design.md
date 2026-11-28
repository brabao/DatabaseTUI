# DatabaseTUI — Design v1

Data: 2026-11-28
Status: rascunho para aprovação

## 1. Intenção

O usuário trabalha o dia inteiro no terminal Linux e usa o DataGrip como cliente de
banco de dados. Falta uma ferramenta que leve a experiência do DataGrip para o
terminal com a estética e a fluidez das TUIs modernas (btop): bordas arredondadas,
painéis que aparecem e somem, modais, tudo responsivo.

O objetivo da v1 é cobrir "99% do que o usuário usa no DataGrip" para os bancos que
ele usa de verdade. A partir daí, tudo é melhoria incremental.

## 2. Objetivos (v1)

1. **File explorer**: uma pasta de trabalho (workspace) onde o usuário cria, abre,
   renomeia, apaga e organiza arquivos `.sql` em subpastas.
2. **Database explorer**: árvore com múltiplas conexões de tipos diferentes:
   conexão → database/schema → tabelas/views → colunas, índices e chaves.
   Permite criar, editar, testar e remover conexões.
3. **Query editor**:
   - edição de texto com syntax highlighting SQL;
   - autocomplete ciente do schema (tabelas, colunas, aliases, palavras-chave);
   - **sugestões de JOIN** a partir das foreign keys (ao digitar `JOIN`, sugerir
     `customers c ON c.id = o.customer_id`);
   - snippets (embutidos e definidos pelo usuário, com placeholders navegáveis).
4. **Query result**: grade com os resultados, navegável por teclado, com
   **copiar e exportar** em múltiplos formatos.
5. **Interface com painéis ocultáveis**: cada painel (Files, Databases, Result,
   Output) abre e fecha com um atalho; um atalho deixa o editor em tela cheia.
6. **Múltiplas abas de editor**, cada uma ligada a uma conexão diferente, rodando
   queries de forma independente.
7. **Dois esquemas de teclado: padrão e vim**. No modo vim, o editor tem os modos
   normal/insert/visual e os painéis navegam com `hjkl`, `gg`/`G` e `/` (§7.7).
8. **Buscar e substituir** no editor, nos dois modos de teclado.
9. **Painel Output**: histórico das últimas queries executadas, com conexão, tempo,
   linhas retornadas ou afetadas (inseridas/atualizadas/apagadas) e erros (§7.13).
10. **EXPLAIN**: plano de execução do statement sob o cursor, exibido como árvore
    (§7.14).
11. **Formatar SQL**, respeitando `.editorconfig` (§7.15).
12. **Transações**: autocommit por padrão, com um modo manual opcional de
    Commit/Rollback e um indicador de transação aberta (§7.16).

Bancos suportados na v1: **PostgreSQL, MySQL, MariaDB, SQLite**, nas versões
mínimas de §5. Conexões podem passar por **túnel SSH**.

## 3. Não-objetivos (v1)

Ficam para depois e **não** devem ser construídos agora, embora a arquitetura não
deva impedi-los:

- edição de dados direto na grade de resultados;
- comparação de schemas (diff), diagramas ER, refactoring;
- Redis e outros bancos não-SQL;
- download de drivers extras (ADBC/ODBC). A **interface** de driver deve ficar
  pronta para isso, mas o carregador dinâmico não entra na v1;
- telas e modais para ver os dados de uma tabela, ver o DDL, criar ou alterar
  tabelas. O usuário faz tudo isso por query;
- partes avançadas do vim: macros, registradores nomeados além do clipboard
  e `:` com comandos além de `:w`, `:q`, `:e`, `:s`, `:noh` e
  `:<linha>`;
- Windows. Linux é o alvo; macOS deve funcionar sem esforço extra, mas não é
  testado na v1.

## 4. Anti-objetivos (falhas mesmo que "funcione")

- **UI travando**: uma query lenta, a conexão SSH caindo ou a carga de metadados
  nunca podem congelar a interface. Toda E/S de banco é assíncrona e cancelável.
- **Senhas em texto puro** em arquivo de configuração.
- **Perder trabalho**: fechar o app ou uma aba com texto não salvo sem aviso.
- **Inicialização lenta**: o app abre em menos de ~200 ms (sem contar conexões).
- **Rodar comando destrutivo por engano em produção**: conexões podem ser marcadas
  como `production`; nelas, `UPDATE`/`DELETE` sem `WHERE`, `DROP` e `TRUNCATE` pedem
  confirmação (decisão minha, ver §9).

## 5. Restrições

- Terminal mínimo: 80×24. Truecolor quando disponível, com fallback para 256 cores.
- Funciona por SSH num servidor remoto (o próprio app rodando remotamente), então
  copiar para o clipboard precisa funcionar sem acesso ao X11/Wayland local.
- Distribuição como binário único (sem runtime externo).
- **Versões mínimas suportadas** (escolha minha; o usuário delegou):
  - **PostgreSQL 13+**. Cobre as versões ainda em uso real. O catálogo
    (`pg_catalog`) é estável a partir daí.
  - **MySQL 8.0+**. O 5.7 está sem suporte desde 2023, e o único cliente em 5.6
    vai migrar para Postgres. Isso permite `information_schema` moderno,
    `EXPLAIN FORMAT=TREE/JSON` e autenticação `caching_sha2_password`, mantendo
    também `mysql_native_password`.
  - **MariaDB 10.6+**, a LTS mais antiga ainda comum.
  - **SQLite**: a biblioteca vem embutida no binário (3.45+), e qualquer arquivo
    SQLite 3 abre.
  - Ao conectar numa versão mais antiga, o app **avisa mas deixa tentar**.

## 6. Abordagens consideradas

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Rust + ratatui, drivers nativos embutidos (sqlx) atrás de um trait `Driver`, ADBC/ODBC no futuro** | binário único e rápido; drivers maduros para os 4 bancos; metadados completos (FKs) | mais trabalho inicial; editor e autocomplete feitos do zero | **Escolhida** |
| B) Rust, todos os bancos via ADBC desde o início | modelo "baixar driver" igual ao DataGrip | driver ADBC MySQL imaturo; metadados limitados prejudicam sugestão de JOIN | descartada |
| C) Go + Bubble Tea | desenvolvimento rápido; muitos drivers | carregar drivers dinamicamente é ruim em Go | descartada |
| Python + Textual | ecossistema pronto (harlequin) | distribuição e desempenho inferiores | descartada |

O usuário escolheu a abordagem A.

## 7. Arquitetura

### 7.1 Stack

- **Linguagem**: Rust (edição 2021, stable).
- **TUI**: `ratatui` + `crossterm`.
- **Async**: `tokio`.
- **Drivers**: `sqlx` (features `postgres`, `mysql`, `sqlite`, TLS via `rustls`).
- **SSH**: `russh` (+ `russh-keys`) para port forwarding local embutido.
- **Parsing SQL**: tokenizer do `sqlparser` para highlighting e análise de contexto
  do autocomplete (o parser completo falha em SQL incompleto, então o autocomplete
  trabalha sobre tokens, não sobre AST).
- **Texto do editor**: `ropey` como buffer.
- **Config**: `serde` + `toml`; diretórios via `directories`.
- **EditorConfig**: `ec4rs` (ou equivalente) para resolver `.editorconfig`.
- **Segredos**: `keyring` (Secret Service no Linux), com fallback descrito em §7.6.
- **Clipboard**: OSC 52 (funciona por SSH e no tmux) com fallback para `arboard`.

### 7.2 Módulos

```
src/
  main.rs            # bootstrap, terminal setup/teardown, panic hook
  app/               # estado global, loop de eventos, ações, foco
  ui/                # layout, painéis, modais, tema
  editor/            # buffer, cursor, seleção, undo/redo, highlighting, busca
  keymap/            # esquema padrão e esquema vim (modos, operadores, motions)
  output/            # histórico de execução (painel Output, persistência)
  format/            # formatador SQL + leitura de .editorconfig
  plan/              # PlanNode e parsers de EXPLAIN por banco
  completion/        # contexto do cursor, cache de schema, JOIN, snippets
  db/
    mod.rs           # trait Driver, tipos neutros (Value, Column, Schema…)
    postgres.rs
    mysql.rs         # MySQL e MariaDB
    sqlite.rs
  ssh/               # túnel SSH (local port forward)
  export/            # serializadores de resultado
  workspace/         # file explorer, IO de arquivos
  config/            # conexões, preferências, keybindings, tema
```

### 7.3 Modelo de concorrência

- A thread principal roda o loop de UI: lê eventos do terminal, despacha ações,
  desenha. Nunca faz E/S de rede.
- Cada **sessão** (aba de editor ligada a uma conexão) tem uma task tokio que
  recebe comandos (`Execute`, `Explain`, `Cancel`, `FetchMore`, `Commit`,
  `Rollback`, `SetAutocommit`, `LoadMetadata`) por canal e devolve eventos
  (`Rows`, `Done`, `Error`, `Plan`, `TxState`, `Metadata`) por outro canal.
- Enquanto um resultado está paginado ("fetch more" pendente), a conexão da aba
  fica presa a ele. Executar outra query na mesma aba descarta o cursor anterior.
- O cancelamento usa o mecanismo nativo de cada banco (`pg_cancel_backend` /
  `KILL QUERY` / interrupt do SQLite) e não apenas descarta o future.
- Várias abas podem compartilhar a mesma conexão salva, mas **cada aba tem sua
  própria conexão física**, para que transações e variáveis de sessão não vazem
  entre abas (como no DataGrip).

### 7.3.1 Conexão, database e aba

- Uma **conexão salva** aponta para um servidor (ou um arquivo, no SQLite). No
  Postgres, a árvore lista **todos os databases** do servidor; cada database
  expandido abre sua própria conexão física sob demanda e tem seu próprio cache de
  metadados. No MySQL/MariaDB, a árvore lista todos os schemas de uma só conexão.
- Cada aba escolhe **conexão + database/schema padrão** (no MySQL, aplicado com
  `USE`). O seletor da aba mostra ambos.
- Cada `.sql` **lembra a última conexão e database** com que foi usado (guardado
  num índice em `~/.local/share/databasetui/file-connections.toml`, separado do
  estado da sessão) e reabre já ligado a ela.
- Existem **consoles avulsos** (abas sem arquivo, como os consoles do DataGrip),
  que podem ser salvos como arquivo depois. Uma aba pode existir sem conexão; nesse
  caso executar abre o seletor de conexão.

### 7.4 Trait de driver

Esboço da interface comum. É ela que permite plugar ADBC/ODBC no futuro:

```rust
#[async_trait]
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;
    async fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Session>>;
}

#[async_trait]
pub trait Session: Send {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary>;
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<PlanNode>;
    fn cancel_handle(&self) -> CancelHandle;
    fn server_version(&self) -> &ServerVersion;
    async fn set_autocommit(&mut self, on: bool) -> Result<()>;
    async fn commit(&mut self) -> Result<()>;
    async fn rollback(&mut self) -> Result<()>;
    fn in_transaction(&self) -> bool;
    async fn list_databases(&mut self) -> Result<Vec<String>>;
    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>>;
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>>;
    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail>;
    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>>;
}
```

Os valores chegam num tipo neutro `Value` (Null, Bool, Int, Float, Decimal, Text,
Bytes, Date, Time, Timestamp, Json, Uuid, Other(String)). Tipos não mapeados viram
texto e nunca fazem a query falhar.

### 7.5 Túnel SSH

- A conexão pode ter um bloco `ssh` (host, porta, usuário, autenticação por chave,
  ssh-agent ou senha).
- O app abre uma porta local efêmera, encaminha para `db_host:db_port` através do
  bastion e conecta o driver em `127.0.0.1:<porta>`.
- Valida `known_hosts`. Num host desconhecido, mostra o fingerprint num modal e
  pergunta se deve confiar.
- Lê `~/.ssh/config` para resolver aliases (`Host`, `HostName`, `User`, `Port`,
  `IdentityFile`). `ProxyJump` fica fora da v1.

### 7.6 Configuração e segredos

- `~/.config/databasetui/config.toml`: preferências, tema, keybindings.
- `~/.config/databasetui/connections.toml`: conexões (sem senhas).
- Senhas e passphrases ficam no keyring do sistema. Se não houver Secret Service
  (servidor headless), o app pergunta a senha na hora de conectar e a mantém só em
  memória durante a sessão. Nunca grava em texto puro.
- Workspace padrão: `~/.local/share/databasetui/workspace/`, configurável.
- Estado da sessão (abas abertas, conexão de cada aba, painéis visíveis) é salvo e
  restaurado ao reabrir.

### 7.7 Editor

Há dois esquemas de teclado, escolhidos em `config.toml` (`keymap = "standard"`
ou `"vim"`) e alternáveis em tempo de execução pela paleta de comandos.

**Esquema padrão** (sem modos): setas, Shift+setas para selecionar,
Ctrl+C/X/V, Ctrl+Z/Y, Ctrl+A, Home/End, Ctrl+←/→ por palavra, `Ctrl+F` para
buscar e `Ctrl+H` para substituir.

**Esquema vim**: o editor tem modos normal, insert, visual, visual-line e
**visual block** (`Ctrl+v`), com o
modo atual na barra de status e cursor diferente por modo. O subconjunto da v1
(escolha minha):
- movimentos `h j k l w b e W B E 0 ^ $ gg G f F t T ; , %`, `{ }` e
  `Ctrl+d/u`, com contadores (`3w`, `5j`);
- operadores `d c y` com movimentos e text objects (`iw aw i" a" i' a' i( a(
  ip ap`), mais `dd cc yy D C x p P J r ~ o O`;
- `u` e `Ctrl+r` para desfazer e refazer, e `.` para repetir a última edição;
- busca `/` `?` `n` `N` `*` `#` com destaque;
- comandos `:w`, `:q`, `:wq`, `:e <arquivo>`, `:<linha>`, `:s` e `:%s`
  (substituir) e `:noh`;
- registrador padrão ligado ao clipboard do sistema (OSC 52);
- **visual block** (`Ctrl+v`), que o usuário usa bastante, especialmente para
  transformar listas em SQL (ex.: envolver IDs em aspas e vírgulas). Entram:
  - seleção retangular, que se estende com `$` até o fim de cada linha;
  - `I` e `A` para inserir texto em todas as linhas da seleção (o texto
    aparece em todas ao sair do insert, como no vim);
  - `c`, `d`, `y`, `p`, `r` e `~` sobre o bloco;
  - `o` e `O` para trocar o canto ativo da seleção;
  - linhas mais curtas que a coluna do bloco tratadas como no vim.

  Além disso, `.` repete a edição em bloco, e `gv` reseleciona a última
  seleção visual.

No esquema vim, os painéis também navegam ao estilo vim: `j/k` sobem e descem,
`h/l` recolhem e expandem na árvore e andam entre colunas na grade, `gg/G` vão
ao início e ao fim, e `/` filtra a árvore ou busca na grade. As setas funcionam
sempre, nos dois esquemas. No modo normal, `Esc` não sai do app nem do painel.
A implementação é uma camada própria sobre o buffer `ropey`, não uma dependência
externa de emulação.

- **Executar**: `Ctrl+Enter` roda o statement sob o cursor (delimitado por `;` e
  linhas em branco, como no DataGrip) ou a seleção, se houver. Muitos terminais não
  distinguem `Ctrl+Enter` de `Enter`, então o app ativa o protocolo de teclado
  estendido (kitty) quando disponível e sempre oferece `F5` como alternativa.
  No esquema vim, o modo normal também executa com `<leader>r`
  (leader = espaço por padrão).
- Highlighting por tokens. Comentários `--`, `/* */`, strings, dollar-quoting do
  Postgres e backticks do MySQL tratados corretamente.
- Autosave do buffer em rascunho a cada poucos segundos, para não perder trabalho
  em crash. O arquivo em si só é salvo com `Ctrl+S`.

### 7.8 Autocomplete

- Ao abrir uma aba, o cache de metadados da conexão (schemas, tabelas, colunas,
  FKs) é carregado em segundo plano e compartilhado entre abas da mesma conexão.
  Há um comando para recarregar.
- O contexto vem dos tokens ao redor do cursor: após `FROM`/`JOIN` sugere tabelas;
  após `alias.` sugere colunas daquela tabela; em `SELECT`/`WHERE` sugere colunas
  das tabelas já presentes na query, além de palavras-chave e funções.
- **Sugestão de JOIN**: depois de `JOIN`, além das tabelas, aparecem como primeiras
  opções as cláusulas completas derivadas das FKs entre as tabelas já referenciadas
  e as candidatas, com alias gerado (iniciais) e `ON` preenchido. Vale para FKs
  nos dois sentidos.
- Matching fuzzy (`custid` → `customer_id`).
- Abre automaticamente ao digitar (com pequeno debounce) e manualmente com
  `Ctrl+Space`.

### 7.9 Snippets

- Snippets embutidos para o básico (`sel`, `selw`, `ins`, `upd`, `del`, `cte`,
  `cnt`…) e snippets do usuário em `~/.config/databasetui/snippets.toml`.
- Sintaxe de placeholders: `${1:tabela}`, `${2}`, `$0` (estilo VS Code/TextMate).
- Aparecem na lista de autocomplete, marcados como snippet. `Tab` expande e `Tab`
  e `Shift+Tab` navegam entre os placeholders.

### 7.10 Resultado

- Grade com cabeçalho fixo, rolagem horizontal e vertical, largura de coluna
  automática (com limite) e ajustável, e `NULL` com estilo distinto.
- **Paginação**: busca as primeiras 500 linhas e carrega mais ao rolar até o fim
  ("fetch more"), como no DataGrip. Exportar pergunta se exporta só as linhas
  carregadas ou re-executa a query para exportar tudo, em streaming para arquivo.
- Seleção de célula, linha, coluna e intervalo.
- Ver valor completo de uma célula num modal (útil para JSON e texto longo).
- Várias queries executadas de uma vez geram várias abas de resultado.
- Barra de status com linhas, tempo de execução e linhas afetadas (DML).

**Formatos de copiar/exportar**: CSV, TSV, JSON (array de objetos), JSON Lines,
Markdown (tabela), SQL `INSERT`, HTML (tabela) e texto alinhado (estilo `psql`).
Copiar vai para o clipboard; exportar grava arquivo e pergunta o caminho.

### 7.11 Interface e layout

```
┌ Files ──────┬ [pg:prod] orders.sql │ [mysql:app] fix.sql ── NORMAL ── TX ┐
│ ▸ reports/  │ SELECT o.id, c.name                                     │
│   orders.sql│ FROM orders o                                           │
├ Databases ──┤ JOIN customers c ON c.id = o.customer_id                │
│ ▾ pg:prod   │                                                         │
│   ▾ public  ├ Result │ Output ─ 142 linhas · 38ms ─ [y]copiar [e]exportar ┤
│     orders  │ id   │ name        │ total                              │
│ ▸ mysql:app │ 1021 │ Ana Souza   │ 310.00                             │
└─────────────┴─────────────────────────────────────────────────────────┘
 F1 files  F2 db  F3 result  F4 output  F11 tela cheia  F5 executar  ? ajuda
```

- Coluna esquerda: Files em cima, Databases embaixo (cada um ocultável; se ambos
  ocultos, a coluna some). Direita: abas de editor em cima e, embaixo, a área
  inferior com as abas **Result** e **Output**.
- `F3` e `F4` mostram a área inferior na aba correspondente. Se ela já está
  visível naquela aba, a tecla esconde a área.
- O cabeçalho do editor mostra o modo vim (quando ativo) e `TX` quando há
  transação aberta.
- Divisórias redimensionáveis por teclado (e mouse, se habilitado).
- Foco entre painéis com `Alt+←/→/↑/↓` ou `Tab`/`Shift+Tab`. O painel em foco tem a
  borda destacada.
- Modais: nova conexão, seletor de conexão da aba, exportar, confirmação, ajuda
  com todos os atalhos, e uma **paleta de comandos** (`Ctrl+P`) para achar
  qualquer ação pelo nome.
- Suporte a mouse: clicar para focar, rolar, clicar em abas e na árvore.
- Tema configurável. O padrão é escuro, inspirado no btop.
- Todos os atalhos são remapeáveis em `config.toml`.

### 7.12 Conexões marcadas como produção

Uma conexão pode ter `production = true`. Nela a aba ganha um indicador vermelho,
e os comandos destrutivos listados em §4 pedem confirmação antes de executar.

### 7.13 Painel Output (histórico de execução)

- Cada execução gera uma linha com: horário, conexão/database, início do statement,
  duração, status (ok, erro, cancelada) e resultado:
  - `SELECT`: linhas retornadas;
  - `INSERT`, `UPDATE`, `DELETE`: "N inseridas", "N atualizadas" ou
    "N apagadas", conforme o tipo do statement;
  - DDL e outros: "ok".
- Erros mostram a mensagem do banco, com linha e posição quando o banco informar.
  Selecionar o erro leva o cursor do editor ao ponto do erro.
- Mostra as execuções de **todas as abas**, com filtro pela aba ou conexão atual.
- Ações numa linha: reabrir o statement no editor, copiar o SQL, ver o texto
  completo num modal.
- O histórico é persistido em `~/.local/share/databasetui/history.sqlite`
  (permissão 0600), limitado às últimas 5.000 execuções (configurável), e
  pesquisável com `/`.

### 7.14 EXPLAIN

- Um atalho (`Ctrl+E`; `<leader>e` no vim) roda o plano do statement sob o
  cursor. Uma variante roda `EXPLAIN ANALYZE`, que executa a query de verdade e
  pede confirmação se o statement modificar dados.
- Cada banco usa a forma mais rica disponível, convertida para uma árvore
  neutra `PlanNode`: Postgres `EXPLAIN (FORMAT JSON [, ANALYZE, BUFFERS])`,
  MySQL 8 `EXPLAIN FORMAT=JSON` / `EXPLAIN ANALYZE`, MariaDB
  `EXPLAIN FORMAT=JSON` / `ANALYZE FORMAT=JSON` e SQLite `EXPLAIN QUERY PLAN`.
- O plano aparece numa aba de resultado do tipo "Plan": uma árvore recolhível com
  operação, objeto, custo estimado, linhas estimadas/reais e tempo. O nó mais caro
  fica destacado. Um atalho alterna para o texto bruto do banco.

### 7.15 Formatação de SQL

- Um atalho (`Ctrl+Alt+L`, como no DataGrip; `<leader>f` ou `=` em visual no
  vim) formata o arquivo inteiro ou a seleção.
- Estilo de indentação (`indent_style`, `indent_size`, `max_line_length`) vem do
  `.editorconfig` mais próximo do arquivo (procurando a partir da pasta do arquivo
  até a raiz do workspace). Sem `.editorconfig`, usa `config.toml`.
- Opções próprias em `config.toml`: caixa das palavras-chave (UPPER, lower ou
  manter) e linhas em branco entre statements.
- Nunca altera o conteúdo de strings, comentários e identificadores entre aspas.
  Se o formatador não conseguir lidar com o trecho, ele não muda nada e avisa.
- O `.editorconfig` também vale para o editor: indentação com Tab, tamanho do
  tab, newline no fim do arquivo e remoção de espaços sobrando ao salvar.

### 7.16 Transações

- **Autocommit é o padrão**, como hoje: quem escreve `BEGIN … COMMIT` à mão
  continua trabalhando do mesmo jeito.
- Cada aba pode alternar para **modo manual**. Nele, cada statement fica dentro
  de uma transação até o usuário confirmar (`Commit`) ou desfazer (`Rollback`)
  pela paleta ou por atalho.
- O indicador `TX` aparece no cabeçalho da aba **sempre que houver transação
  aberta**, inclusive quando o usuário abriu com `BEGIN`/`START TRANSACTION`
  manual no modo autocommit. A detecção usa o estado informado pelo protocolo do
  banco quando disponível; senão, acompanha os statements de controle de
  transação executados.
- Fechar uma aba ou o app com transação aberta pede confirmação: fazer commit,
  rollback ou cancelar.
- Conexões marcadas como `production` abrem em modo manual por padrão
  (configurável por conexão).

## 8. Testes

- Unitários:
  - tokenizer e contexto do autocomplete, sugestões de JOIN e expansão de
    snippets;
  - delimitação do statement sob o cursor e todos os formatos de export;
  - comandos e movimentos vim (tabela de "estado + teclas → estado esperado");
  - formatador (idempotência e preservação de strings e comentários) e leitura
    de `.editorconfig`;
  - conversão dos planos de EXPLAIN de cada banco para `PlanNode`.
- Integração dos drivers via Docker (`docker compose` no repositório), na versão
  mínima e na mais recente de cada banco: Postgres 13 e 18, MySQL 8.0 e 8.4 LTS,
  MariaDB 10.6 e 11.4 LTS. SQLite roda em arquivo temporário. Inclui transações,
  cancelamento e EXPLAIN.
- Túnel SSH testado contra um container `openssh-server` na mesma compose.
- Snapshot tests de renderização de UI com o `TestBackend` do ratatui para layouts
  principais (painéis visíveis/ocultos, tela cheia, modais).

## 9. Decisões tomadas por mim (não discutidas explicitamente)

- Nome do binário: `dbtui` (provisório).
- Subconjunto vim da v1 (§7.7), incluindo visual block (pedido do usuário), e navegação estilo vim também nos painéis.
- Versões mínimas: PostgreSQL 13, MySQL 8.0, MariaDB 10.6 (o usuário delegou).
- Output e Result como abas da mesma área inferior (`F3`/`F4`).
- Histórico do Output persistido (5.000 execuções) e mostrando todas as abas.
- Atalhos: `Ctrl+E` para EXPLAIN, `Ctrl+Alt+L` para formatar, `<leader>` =
  espaço no vim.
- Transações: autocommit por padrão, modo manual opcional, `TX` também para
  `BEGIN` manual, e conexões de produção abrindo em modo manual.
- Cada aba tem sua própria conexão física.
- Paginação de 500 linhas com "fetch more".
- Confirmação de comandos destrutivos em conexões marcadas como produção.
- Senhas no keyring do sistema; sem keyring, pede na hora e guarda só em memória.
- Autosave de rascunho para recuperação em crash.
- Clipboard via OSC 52 para funcionar por SSH/tmux.
- Restaurar a sessão (abas e painéis) ao reabrir.
- No Postgres, a árvore mostra todos os databases do servidor (uma conexão física
  por database, sob demanda); cada aba escolhe conexão + database/schema.
- Cada arquivo `.sql` lembra sua última conexão; existem consoles avulsos sem
  arquivo.

## 10. Deixado para quem for construir

- Ordem dos marcos de implementação (sugestão: esqueleto de UI e painéis → SQLite
  ponta a ponta → editor padrão → resultado, Output e export → modo vim →
  Postgres/MySQL/MariaDB → transações → SSH → autocomplete → snippets →
  EXPLAIN → formatação → polimento).
- Escolha exata de crates auxiliares não listadas aqui, incluindo o formatador.
  Se nenhuma crate atender §7.15, escreva um formatador próprio sobre o
  tokenizer.
- Paleta de cores e detalhes visuais do tema padrão, dentro do espírito do btop.
- Estrutura interna de estado e de mensagens da UI.
