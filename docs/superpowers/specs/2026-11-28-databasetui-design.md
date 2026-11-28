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
5. **Interface com painéis ocultáveis**: cada painel (Files, Databases, Result)
   abre e fecha com um atalho; um atalho deixa o editor em tela cheia.
6. **Múltiplas abas de editor**, cada uma ligada a uma conexão diferente, rodando
   queries de forma independente.

Bancos suportados na v1: **PostgreSQL, MySQL, MariaDB, SQLite**.
Conexões podem passar por **túnel SSH**.

## 3. Não-objetivos (v1)

Ficam para depois e **não** devem ser construídos agora, embora a arquitetura não
deva impedi-los:

- edição de dados direto na grade de resultados;
- comparação de schemas (diff), diagramas ER, refactoring;
- Redis e outros bancos não-SQL;
- download de drivers extras (ADBC/ODBC). A **interface** de driver deve ficar
  pronta para isso, mas o carregador dinâmico não entra na v1;
- modo vim no editor;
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
- **Segredos**: `keyring` (Secret Service no Linux), com fallback descrito em §7.6.
- **Clipboard**: OSC 52 (funciona por SSH e no tmux) com fallback para `arboard`.

### 7.2 Módulos

```
src/
  main.rs            # bootstrap, terminal setup/teardown, panic hook
  app/               # estado global, loop de eventos, ações, foco
  ui/                # layout, painéis, modais, tema
  editor/            # buffer, cursor, seleção, undo/redo, highlighting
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
  recebe comandos (`Execute`, `Cancel`, `FetchMore`, `LoadMetadata`) por canal e
  devolve eventos (`Rows`, `Done`, `Error`, `Metadata`) por outro canal.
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
    fn cancel_handle(&self) -> CancelHandle;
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

- Sem modos (não é vim): teclas padrão (setas, Shift+setas para selecionar,
  Ctrl+C/X/V, Ctrl+Z/Y, Ctrl+A, Home/End, Ctrl+←/→ por palavra).
- **Executar**: `Ctrl+Enter` roda o statement sob o cursor (delimitado por `;` e
  linhas em branco, como no DataGrip) ou a seleção, se houver. Muitos terminais não
  distinguem `Ctrl+Enter` de `Enter`, então o app ativa o protocolo de teclado
  estendido (kitty) quando disponível e sempre oferece `F5` como alternativa.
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
┌ Files ──────┬ [pg:prod] orders.sql │ [mysql:legacy] fix.sql ─────────┐
│ ▸ reports/  │ SELECT o.id, c.name                                     │
│   orders.sql│ FROM orders o                                           │
├ Databases ──┤ JOIN customers c ON c.id = o.customer_id                │
│ ▾ pg:prod   │                                                         │
│   ▾ public  ├ Result (142 linhas · 38ms) ────── [y]copiar [e]exportar ┤
│     orders  │ id   │ name        │ total                              │
│ ▸ mysql:leg │ 1021 │ Ana Souza   │ 310.00                             │
└─────────────┴─────────────────────────────────────────────────────────┘
 F1 files  F2 db  F3 result  F11 tela cheia  F5 executar  ? ajuda
```

- Coluna esquerda: Files em cima, Databases embaixo (cada um ocultável; se ambos
  ocultos, a coluna some). Direita: abas de editor em cima, Result embaixo.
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

## 8. Testes

- Unitários: tokenizer/contexto do autocomplete, sugestões de JOIN, expansão de
  snippets, delimitação do statement sob o cursor, todos os formatos de export.
- Integração dos drivers contra Postgres, MySQL 8 e MariaDB reais via Docker
  (`docker compose` no repositório) e SQLite em arquivo temporário.
- Túnel SSH testado contra um container `openssh-server` na mesma compose.
- Snapshot tests de renderização de UI com o `TestBackend` do ratatui para layouts
  principais (painéis visíveis/ocultos, tela cheia, modais).

## 9. Decisões tomadas por mim (não discutidas explicitamente)

- Nome do binário: `dbtui` (provisório).
- Editor sem modos com atalhos padrão; vim fica para depois.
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
  ponta a ponta → editor → resultado e export → Postgres/MySQL → SSH →
  autocomplete → snippets → polimento).
- Escolha exata de crates auxiliares não listadas aqui.
- Paleta de cores e detalhes visuais do tema padrão, dentro do espírito do btop.
- Estrutura interna de estado e de mensagens da UI.
