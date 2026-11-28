# M1 — Fundação + SQLite ponta a ponta — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Um binário `dbtui` que abre uma TUI com painéis Files, Databases, Result e Output ocultáveis, abas de editor com teclado padrão, conexões SQLite, execução do statement sob o cursor com grade paginada e histórico de execução persistido.

**Architecture:** Crate única (`lib` + `bin`). A thread principal roda o loop de UI (ratatui + crossterm) e consome um canal único de `AppEvent` (entrada do terminal + eventos de sessões). Cada aba com conexão tem um worker tokio (`db::worker`) que fala com o banco através dos traits `Driver`/`Session`; o painel Databases usa um worker próprio por conexão só para metadados. Lógica (buffer, lexer, grade, árvore, layout) fica separada dos widgets para ser testada sem terminal.

**Tech Stack:** Rust 1.97 (edition 2021), ratatui 0.30, crossterm 0.29, tokio 1, sqlx 0.9 (`sqlite`, `runtime-tokio`, `chrono`), libsqlite3-sys 0.40 (só para `sqlite3_interrupt`), ropey 1.6, serde + toml 1, directories 6, chrono, thiserror 2, anyhow, async-trait, unicode-width 0.2; dev: insta 1, tempfile 3.

**Spec:** `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md`

## Global Constraints

- Nome do binário: `dbtui`. Nome do pacote: `databasetui`.
- Terminal mínimo 80×24; abaixo disso, renderizar só o aviso `Terminal pequeno demais (mín. 80×24)`.
- A thread de UI nunca faz E/S de banco nem de rede (§7.3). Toda chamada a `Session` acontece dentro de um worker tokio.
- Página de resultado: **500** linhas (`PAGE_SIZE`), com "fetch more" ao rolar até o fim (§7.10).
- Histórico do Output: `<data_dir>/history.sqlite`, permissão **0600**, limite **5.000** entradas (§7.13).
- Diretórios: config `~/.config/databasetui/`, dados `~/.local/share/databasetui/`, workspace `<data_dir>/workspace/` (§7.6). A variável `DATABASETUI_HOME=<dir>` sobrepõe tudo para `<dir>/config` e `<dir>/data` (usada nos testes).
- Conexões em `<config_dir>/connections.toml`, nunca com senha (§7.6).
- Bordas `BorderType::Rounded`; painel em foco com borda na cor de destaque; paleta de 256 cores (`Color::Indexed`) no M1 — truecolor fica para o M8.
- **Projeto open source profissional** (pedido do usuário):
  - **Idioma:** código, identificadores, comentários, rustdoc, mensagens de commit, `README.md`, `CONTRIBUTING.md` e `docs/ARCHITECTURE.md` em **inglês**.
  - **Licença:** dupla `MIT OR Apache-2.0` (padrão do ecossistema Rust).
  - **Commits:** [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `test:`, `chore:`, `refactor:`, `ci:`).
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]` em `lib.rs`).
  - **Robustez:** nada de `unwrap()`/`expect()` fora de testes, exceto em invariantes comentadas.
- **Textos de interface via i18n**, nunca literais espalhados:
  - todo texto visível passa por `crate::i18n`, com locales `en` (padrão) e `pt-BR`;
  - o locale vem de `language` no `config.toml` ou, sem isso, de `LANG`/`LC_ALL` começando com `pt` → `pt-BR`;
  - **os textos citados neste plano são os valores `pt-BR`**: o implementador escreve também a tradução `en`;
  - os testes chamam `i18n::init(Locale::PtBr)` antes de verificar textos.
- Cada aba tem sua própria conexão física (§7.3).
- Todos os testes passam com `cargo test`; `cargo clippy --all-targets -- -D warnings` e `cargo fmt --check` limpos ao fim de cada task.

## Decisões deste plano (não estão no spec)

- **Lexer próprio e tolerante** em vez do tokenizer do `sqlparser`: o highlighting precisa funcionar com strings e comentários não terminados enquanto o usuário digita. O `sqlparser` pode voltar no M6/M7 se fizer falta.
- **Tab/Shift+Tab** mudam o foco só quando o foco **não** está no editor (no editor, Tab indenta). `Alt+←/→/↑/↓` move o foco sempre; `Esc` em qualquer painel volta ao editor.
- **Atalhos alternativos com Alt**, porque o gnome-terminal e outros capturam `F1` e `F11`: `Alt+1` Files, `Alt+2` Databases, `Alt+3` Result, `Alt+4` Output, `Alt+m` editor em tela cheia.
- Demais atalhos do M1: `F5`/`Ctrl+Enter` executar · `F9` cancelar · `F6` escolher conexão da aba · `Ctrl+T` novo console · `Ctrl+W` fechar aba · `Ctrl+PageDown/PageUp` próxima/anterior aba · `Ctrl+S` salvar · `Ctrl+Q` sair · `F12` (ou `?` fora do editor) ajuda.
- Cursor numa linha em branco entre statements executa o **statement anterior** (o seguinte, se não houver anterior).
- Seleção com vários statements: executa todos em sequência; todos entram no Output; a grade mostra o último resultado (abas de resultado são do M2).
- Filtro do Output no M1: "todas" ou "conexão da aba atual" (filtro por aba vem no M2, junto com ids estáveis de aba).
- Árvore do Databases: nível "database" só aparece para Postgres; SQLite mostra conexão → schema `main` → tabelas/views → pastas `colunas`, `chaves`, `índices`.
- Arquivos com CRLF são normalizados para `\n` ao abrir e salvos de volta com CRLF.
- Excluir no Files um arquivo aberto numa aba transforma a aba em console sem arquivo, marcado como não salvo.

## Review Focus

1. **Texto não ASCII** (acentos, emoji, CJK) no editor e na grade: cursor, seleção e largura de coluna seguem a largura de exibição, sem desalinhar nem cortar no meio de um caractere. → testes nas Tasks 5, 6 e 9.
2. **Valores de célula enormes ou com quebra de linha** (JSON de vários KB, texto com `\n`): a célula renderiza em uma linha (`\n` → `↵`), truncada com `…` na largura da coluna. → teste na Task 9.
3. **Terminal redimensionado** para menos de 80×24, inclusive com query rodando: nada entra em pânico e o aviso aparece. → teste na Task 11.
4. **Falhas do banco**: SQL inválido, arquivo SQLite inexistente, banco travado (`SQLITE_BUSY`), erro no meio do streaming. O erro aparece no Output e na barra de status, e a aba continua usável. → testes nas Tasks 3 e 12.
5. **Trabalho não salvo**: sair, fechar aba ou excluir o arquivo de uma aba suja nunca descarta texto sem confirmação. → testes nas Tasks 7 e 12.

---

## File Structure

```
Cargo.toml
src/main.rs              # bootstrap do terminal, panic hook, loop principal
src/lib.rs               # declara os módulos
src/paths.rs             # AppPaths
src/i18n.rs              # Locale, Msg, tr/trf (en + pt-BR)
src/config/mod.rs
src/config/connections.rs# ConnectionConfig, ConnectionStore (connections.toml)
src/db/mod.rs            # traits Driver/Session, DbError, CancelHandle, driver_for()
src/db/types.rs          # Value, Column, StatementKind, ExecSummary, SinkMsg, metadados
src/db/sqlite.rs         # SqliteDriver/SqliteSession
src/db/worker.rs         # SessionCommand/SessionEvent, spawn_session(), PAGE_SIZE
src/sql/mod.rs
src/sql/lexer.rs         # tokenize() tolerante, Dialect
src/sql/statement.rs     # split_statements, statement_at, classify
src/editor/mod.rs
src/editor/buffer.rs     # Buffer (ropey), Pos, Motion, undo/redo
src/editor/keymap.rs     # teclado padrão → operações no Buffer
src/editor/view.rs       # EditorView (widget) + EditorViewState
src/workspace.rs         # Workspace: listar/criar/renomear/excluir/ler/gravar
src/metadata.rs          # MetadataCache
src/result.rs            # ResultSet, GridState, column_widths, cell_text
src/output.rs            # HistoryEntry, HistoryStore, summary_text
src/app/mod.rs           # App: estado, handle(), draw()
src/app/event.rs         # AppEvent, leitor de entrada
src/app/layout.rs        # Visibility, Focus, compute()
src/app/tabs.rs          # EditorTab, Tabs
src/app/keys.rs          # tabela de atalhos globais (fonte única p/ ajuda)
src/ui/mod.rs
src/ui/theme.rs
src/ui/files_panel.rs
src/ui/db_tree.rs        # DbTree (lógica) + widget
src/ui/result_panel.rs
src/ui/output_panel.rs
src/ui/tabs_bar.rs
src/ui/statusbar.rs
src/ui/modal.rs          # Modal: Confirm, Prompt, ConnectionForm, ConnectionPicker, Help
tests/sqlite_driver.rs
tests/worker.rs
tests/app_flow.rs
```

---

### Task 1: Esqueleto da crate, base open source, i18n e diretórios

**Files:**
- Create: `Cargo.toml`, `src/lib.rs`, `src/main.rs`, `src/paths.rs`, `src/i18n.rs`, `.gitignore`, `rust-toolchain.toml` (channel `stable`, components `rustfmt`, `clippy`)
- Create (base open source):
  - licença: `LICENSE-MIT`, `LICENSE-APACHE` (textos oficiais; copyright `2026 DatabaseTUI contributors`);
  - documentos: `README.md` (en: o que é, status "early development", roadmap resumido do `docs/superpowers/plans/2026-11-28-roadmap.md`, como compilar e testar, link para `docs/README.pt-BR.md`), `docs/README.pt-BR.md` (mesmo conteúdo em português), `CONTRIBUTING.md` (setup, `cargo fmt`/`clippy`/`test`, Conventional Commits, fluxo de PR, como adicionar um driver e textos de i18n), `CODE_OF_CONDUCT.md` (Contributor Covenant 2.1), `SECURITY.md` (reportar vulnerabilidades por GitHub Security Advisories), `CHANGELOG.md` (formato Keep a Changelog, seção `[Unreleased]`), `docs/ARCHITECTURE.md` (en: resumo dos módulos, modelo de concorrência e trait de driver do spec §7, sem duplicar o spec inteiro e apontando para ele);
  - config de estilo: `.editorconfig` (utf-8, lf, 4 espaços em `.rs`, 2 em `.yml`/`.toml`/`.md`), `rustfmt.toml` (`edition = "2021"`, `max_width = 100`), `deny.toml` (cargo-deny: licenças permissivas permitidas, advisories negam vulnerabilidades);
  - GitHub: `.github/workflows/ci.yml` (em `push` e `pull_request`: jobs `fmt`, `clippy -D warnings`, `test` em `ubuntu-latest` e `macos-latest`, e `cargo-deny`; cache via `Swatinem/rust-cache@v2`), `.github/ISSUE_TEMPLATE/bug_report.yml`, `.github/ISSUE_TEMPLATE/feature_request.yml`, `.github/pull_request_template.md` (resumo, como foi testado, checklist fmt/clippy/test/CHANGELOG).

**Interfaces:**
- Produces: `pub struct AppPaths { pub config_dir: PathBuf, pub data_dir: PathBuf, pub workspace_dir: PathBuf }` com `AppPaths::resolve() -> anyhow::Result<AppPaths>` (respeita `DATABASETUI_HOME`, cria os três diretórios) e `AppPaths::under(root: &Path) -> anyhow::Result<AppPaths>` (usado por `resolve` e pelos testes).
- Produces (`crate::i18n`):
  - `enum Locale { En, PtBr }`;
  - `fn init(locale: Locale)`: define o locale do processo uma única vez (`OnceLock`); chamadas seguintes são ignoradas;
  - `fn locale() -> Locale`: `En` se `init` não foi chamado;
  - `fn detect(config_language: Option<&str>, env_lang: Option<&str>) -> Locale`;
  - `enum Msg { … }`: uma variante por texto; cada task seguinte acrescenta as suas;
  - `fn tr(msg: Msg) -> &'static str`: `match` exaustivo por locale, então o compilador garante as duas traduções;
  - `fn trf(msg: Msg, args: &[(&str, &dyn Display)]) -> String`: substitui `{nome}`.
  - A Task 1 cria só `Msg::TerminalTooSmall` (pt-BR `Terminal pequeno demais (mín. 80×24)`, en `Terminal too small (min. 80×24)`).

- [ ] **Step 1: Criar `Cargo.toml`** com `[package] name = "databasetui"`, `[[bin]] name = "dbtui" path = "src/main.rs"` e as dependências do Tech Stack (sqlx com `default-features = false, features = ["runtime-tokio", "sqlite", "chrono"]`; tokio com `rt-multi-thread`, `macros`, `sync`, `time`). Criar `src/lib.rs` declarando `pub mod paths;` e `src/main.rs` com `fn main() {}`.
- [ ] **Step 2: Escrever o teste** em `src/paths.rs`:

```rust
#[test]
fn under_creates_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let p = AppPaths::under(tmp.path()).unwrap();
    assert_eq!(p.config_dir, tmp.path().join("config"));
    assert_eq!(p.data_dir, tmp.path().join("data"));
    assert_eq!(p.workspace_dir, tmp.path().join("data").join("workspace"));
    assert!(p.config_dir.is_dir() && p.workspace_dir.is_dir());
}
```

  E em `src/i18n.rs`:

```rust
#[test]
fn detect_locale() {
    assert_eq!(detect(Some("pt-BR"), None), Locale::PtBr);
    assert_eq!(detect(None, Some("pt_BR.UTF-8")), Locale::PtBr);
    assert_eq!(detect(Some("en"), Some("pt_BR.UTF-8")), Locale::En);
    assert_eq!(detect(None, Some("C")), Locale::En);
    assert_eq!(detect(None, None), Locale::En);
}
#[test]
fn trf_replaces_named_args() {
    // usa uma Msg com placeholder criada para o teste, ou testa a função de substituição interna
    assert_eq!(super::format_template("{n} rows", &[("n", &3)]), "3 rows");
}
```

- [ ] **Step 3: Rodar** `cargo test paths i18n` → FAIL (não compila).
- [ ] **Step 4: Implementar `AppPaths` e `i18n`**. Sem `DATABASETUI_HOME`, usar `directories::ProjectDirs::from("", "", "databasetui")` (`config_dir()` e `data_dir()`).
- [ ] **Step 5: Criar os arquivos da base open source** listados acima.
- [ ] **Step 6: Rodar** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check` → PASS. Validar o YAML do workflow com `python3 -c "import yaml,sys;[yaml.safe_load(open(f)) for f in sys.argv[1:]]" .github/workflows/ci.yml .github/ISSUE_TEMPLATE/*.yml`.
- [ ] **Step 7: Commit** `git add -A && git commit -m "chore: scaffold crate, open source foundation, i18n and app paths"`

---

### Task 2: Tipos neutros, traits de driver e driver SQLite

**Files:**
- Create: `src/db/mod.rs`, `src/db/types.rs`, `src/db/sqlite.rs`, `src/config/mod.rs`, `src/config/connections.rs` (só os tipos `ConnectionConfig`/`ConnectionParams`; o store vem na Task 8)
- Test: `tests/sqlite_driver.rs`

**Interfaces:**
- Produces (em `db::types`):
  - `enum DriverKind { Sqlite, Postgres, Mysql, Mariadb }` (serde `rename_all = "lowercase"`)
  - `enum Value { Null, Bool(bool), Int(i64), Float(f64), Decimal(String), Text(String), Bytes(Vec<u8>), Date(String), Time(String), Timestamp(String), Json(String), Uuid(String), Other(String) }` com `fn display(&self) -> Cow<'_, str>`: `Null` → `"NULL"`; `Bytes` → `0x` + hex dos primeiros 32 bytes + `…` se houver mais.
  - `struct Column { name: String, type_name: String }`
  - `enum StatementKind { Select, Insert, Update, Delete, Ddl, Transaction, Other }`
  - `struct ExecSummary { kind: StatementKind, rows_affected: Option<u64> }`
  - `enum SinkMsg { Columns(Vec<Column>), Rows(Vec<Vec<Value>>) }` e `type RowSink = tokio::sync::mpsc::Sender<SinkMsg>`
  - `struct SchemaInfo { name }`, `enum TableType { Table, View }`, `struct TableInfo { schema, name, kind: TableType }`, `struct ColumnInfo { name, type_name, nullable: bool, primary_key: bool }`, `struct IndexInfo { name, columns: Vec<String>, unique: bool }`, `struct ForeignKey { name: Option<String>, from_schema, from_table, from_columns: Vec<String>, to_schema, to_table, to_columns: Vec<String> }`, `struct TableDetail { table: TableInfo, columns: Vec<ColumnInfo>, indexes: Vec<IndexInfo>, foreign_keys: Vec<ForeignKey> }`, `struct ServerVersion { product: String, version: String }`
- Produces (em `db`):
  - `enum DbError { Connect(String), Query { message: String, position: Option<usize> }, Cancelled, Unsupported(&'static str) }` (thiserror, `Clone`)
  - `struct CancelHandle(Arc<dyn Fn() + Send + Sync>)` com `fn cancel(&self)` e `fn noop() -> Self`
  - `#[async_trait] trait Driver: Send + Sync { fn kind(&self) -> DriverKind; async fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Session>, DbError>; }`
  - `#[async_trait] trait Session: Send { async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError>; fn cancel_handle(&self) -> CancelHandle; fn server_version(&self) -> &ServerVersion; fn has_database_level(&self) -> bool; async fn list_databases(&mut self) -> Result<Vec<String>, DbError>; async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError>; async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError>; async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError>; async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError>; }`
  - `fn driver_for(kind: DriverKind) -> Result<Box<dyn Driver>, DbError>` (`Unsupported` para os não SQLite no M1)
  - Os métodos de transação e `explain` do spec §7.4 entram no trait no M4/M7.
- Produces (em `config::connections`): `struct ConnectionConfig { id: String, name: String, kind: DriverKind, production: bool, params: ConnectionParams }`, `enum ConnectionParams { Sqlite { path: PathBuf }, Network { host: String, port: u16, user: String, database: Option<String> } }` (serde com `#[serde(flatten)]` em `params`; no TOML cada `[[connection]]` fica plano: `id`, `name`, `kind = "sqlite"`, `production`, `path`).

`execute` envia `SinkMsg::Columns` uma vez antes de qualquer linha (inclusive para SELECT vazio; use `describe` do sqlx quando não vier nenhuma linha) e depois lotes de até 100 linhas. O `send` aguarda espaço no canal: a contrapressão é o que pausa a leitura do banco durante a paginação. Mapeamento SQLite: INTEGER → `Int`, REAL → `Float`, TEXT → `Text`, BLOB → `Bytes`, NULL → `Null`; DATE/DATETIME/TIMESTAMP declarados → `Date`/`Timestamp` com o texto original. Abrir arquivo inexistente é **erro** (`create_if_missing(false)`). O `CancelHandle` chama `libsqlite3_sys::sqlite3_interrupt` no handle bruto (via `lock_handle().as_raw_handle()`, guardado na conexão) e é seguro chamar de outra thread. `has_database_level()` → `false`; `list_databases()` → `["main"]`.

- [ ] **Step 1: Escrever os testes** em `tests/sqlite_driver.rs`. Uma fixture cria um arquivo SQLite temporário com `customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL)`, `orders(id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total REAL, note TEXT)`, `CREATE INDEX idx_orders_customer ON orders(customer_id)` e `CREATE VIEW v_totals AS SELECT customer_id, sum(total) t FROM orders GROUP BY 1`.
  - `select_streams_columns_then_rows`: `SELECT id, name FROM customers ORDER BY id` com 2 linhas → primeira mensagem `Columns` com nomes `["id","name"]`; as linhas juntas são `[[Int(1), Text("Ana")], [Int(2), Text("Bia")]]`; summary `kind == Select`.
  - `empty_select_still_reports_columns`: `SELECT id, name FROM customers WHERE 0` → `Columns` com 2 nomes, nenhuma linha.
  - `dml_reports_rows_affected`: `UPDATE orders SET total = 0` com 3 pedidos → `ExecSummary { kind: Update, rows_affected: Some(3) }`.
  - `invalid_sql_is_query_error`: `SELEC 1` → `Err(DbError::Query { .. })` cuja mensagem contém `syntax error`.
  - `missing_file_is_connect_error`: caminho inexistente → `Err(DbError::Connect(_))` e o arquivo continua sem existir.
  - `metadata`: `list_schemas` == `["main"]`; `list_tables("main")` contém `customers` e `orders` (`Table`) e `v_totals` (`View`); `describe_table("main","orders")` tem `id` com `primary_key`, índice `idx_orders_customer` e FK `customer_id → customers.id`; `foreign_keys("main")` tem exatamente essa FK.
  - `null_and_unicode_roundtrip`: inserir `note = NULL` e `name = 'José 🚀 東京'` → volta `Value::Null` e o texto idêntico.
  - `cancel_interrupts_long_query`: rodar `WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c` em uma task, chamar `cancel_handle().cancel()` após 200 ms → a task termina com `Err(DbError::Cancelled)` em menos de 2 s.
- [ ] **Step 2: Rodar** `cargo test --test sqlite_driver` → FAIL (não compila).
- [ ] **Step 3: Implementar os tipos, os traits e `SqliteDriver`/`SqliteSession`**. Metadados via `pragma_table_info`, `pragma_index_list`/`pragma_index_info`, `pragma_foreign_key_list` e `sqlite_master`. Erros de interrupção (`SQLITE_INTERRUPT`) viram `DbError::Cancelled`.
- [ ] **Step 4: Rodar** `cargo test --test sqlite_driver` → PASS; clippy e fmt limpos.
- [ ] **Step 5: Commit** `git commit -am "feat(db): neutral types, driver traits and SQLite driver"`

---

### Task 3: Worker de sessão com paginação e cancelamento

**Files:**
- Create: `src/db/worker.rs`
- Test: `tests/worker.rs`

**Interfaces:**
- Consumes: `driver_for`, `Session`, `SinkMsg`, `ConnectionConfig` (Task 2).
- Produces:
  - `pub const PAGE_SIZE: usize = 500;`
  - `enum SessionCommand { Execute { run_id: u64, statements: Vec<String> }, FetchMore, Cancel, LoadMetadata(MetadataRequest), Close }`
  - `enum MetadataRequest { Databases, Schemas, Tables { schema: String }, Table { schema: String, table: String }, ForeignKeys { schema: String } }`
  - `enum MetadataResponse { Databases(Vec<String>), Schemas(Vec<SchemaInfo>), Tables { schema: String, tables: Vec<TableInfo> }, Table(TableDetail), ForeignKeys { schema: String, fks: Vec<ForeignKey> } }`
  - `enum SessionEvent { Connected { version: ServerVersion, has_database_level: bool }, ConnectFailed(DbError), Started { run_id: u64, index: usize, sql: String }, Columns { run_id: u64, columns: Vec<Column> }, Rows { run_id: u64, rows: Vec<Vec<Value>>, complete: bool }, Done { run_id: u64, index: usize, summary: ExecSummary, elapsed: Duration, rows_fetched: u64 }, Failed { run_id: u64, index: usize, error: DbError, elapsed: Duration }, Metadata(Result<MetadataResponse, DbError>) }`
  - `type SessionId = u64;`
  - `struct SessionHandle { pub id: SessionId, .. }` com `fn send(&self, cmd: SessionCommand)` (ignora se o worker já morreu)
  - `fn spawn_session(rt: &tokio::runtime::Handle, id: SessionId, cfg: ConnectionConfig, events: std::sync::mpsc::Sender<(SessionId, SessionEvent)>) -> SessionHandle`

Comportamento: conecta ao iniciar (`Connected` ou `ConnectFailed`). Em `Execute`, roda os statements em ordem; para cada um emite `Started`, `Columns`, `Rows` em blocos até completar `PAGE_SIZE` linhas (`complete: false`), e então para de consumir o `RowSink` até receber `FetchMore` (mais um bloco de até `PAGE_SIZE`) ou outro comando. `Rows { complete: true }` (possivelmente com `rows` vazio) sinaliza o fim; depois vêm `Done`. Um statement que falha emite `Failed` e interrompe os seguintes. `Cancel` chama o `CancelHandle` e o run termina com `Failed { error: Cancelled }`. Um novo `Execute` enquanto há resultado paginado pendente descarta o pendente (sem `Failed`). `LoadMetadata` só é atendido entre execuções (enfileirado se houver uma em curso). Abordagem: o worker guarda o future de `execute` fixado (pinned) e faz `tokio::select!` entre ele, o receptor do `RowSink` (com capacidade 1) e o canal de comandos.

- [ ] **Step 1: Escrever os testes** em `tests/worker.rs`, usando um SQLite temporário com tabela `n(x)` de 1.200 linhas e um helper `collect_until(rx, pred, timeout_2s)`:
  - `paginates_in_pages_of_500`: `Execute` de `SELECT x FROM n ORDER BY x` → linhas acumuladas == 500 com `complete == false`, e nenhum evento a mais em 300 ms; `FetchMore` → 1.000; `FetchMore` → 1.200 com `complete == true`, seguido de `Done { rows_fetched: 1200, summary.kind: Select }`.
  - `multiple_statements_run_in_order`: `["INSERT INTO n VALUES (0)", "SELECT count(*) FROM n"]` → `Done` index 0 com `rows_affected == Some(1)`, depois `Done` index 1 com a linha `[Int(1201)]`.
  - `failure_stops_remaining_statements`: `["SELEC 1", "SELECT 1"]` → `Failed { index: 0 }` e nenhum `Started { index: 1 }`.
  - `cancel_running_query`: `Execute` da CTE recursiva infinita da Task 2, `Cancel` após 200 ms → `Failed { error: Cancelled }` em < 2 s; depois um `Execute` de `SELECT 1` funciona.
  - `new_execute_discards_pending_page`: paginação pendente (500 de 1.200), `Execute` de `SELECT 42` → recebe `Done` do run novo com `[Int(42)]`.
  - `connect_failure_reported`: arquivo inexistente → `ConnectFailed(Connect(_))`.
  - `busy_database_is_query_error`: outra conexão segura `BEGIN EXCLUSIVE`; `Execute` de `INSERT` → `Failed` com `DbError::Query` mencionando `locked`, em até 5 s (configurar `busy_timeout` de 2 s na conexão SQLite).
- [ ] **Step 2: Rodar** `cargo test --test worker` → FAIL.
- [ ] **Step 3: Implementar `spawn_session`** conforme descrito acima.
- [ ] **Step 4: Rodar** `cargo test --test worker` → PASS (rodar 5 vezes seguidas para pegar instabilidade: `for i in 1 2 3 4 5; do cargo test --test worker -q || break; done`).
- [ ] **Step 5: Commit** `git commit -am "feat(db): session worker with paging and cancel"`

---

### Task 4: Lexer SQL e delimitação de statements

**Files:**
- Create: `src/sql/mod.rs`, `src/sql/lexer.rs`, `src/sql/statement.rs`

**Interfaces:**
- Produces:
  - `enum Dialect { Generic, Postgres, Mysql, Sqlite }` com `fn for_kind(k: DriverKind) -> Dialect`
  - `enum TokenKind { Keyword, Identifier, QuotedIdentifier, String, Number, Comment, Operator, Semicolon, Punct, Whitespace, Unknown }`
  - `struct Token { kind: TokenKind, start: usize, end: usize }` (offsets em bytes)
  - `fn tokenize(src: &str, dialect: Dialect) -> Vec<Token>`: nunca falha; tokens contíguos que cobrem `src` inteiro; string ou comentário não terminado vai até o fim do texto.
  - `fn split_statements(src: &str, dialect: Dialect) -> Vec<Range<usize>>`
  - `fn statement_at(src: &str, offset: usize, dialect: Dialect) -> Option<Range<usize>>`
  - `fn classify(sql: &str) -> StatementKind`

Regras: separadores são `;` fora de strings e comentários **e** linhas em branco. Os ranges vêm sem espaços nas pontas e sem o `;`. Strings: `'…'` com `''`; identificadores: `"…"`, mais `` `…` `` em MySQL/SQLite; dollar-quoting `$tag$…$tag$` só em Postgres; comentários `--`, `/* */` e `#` (MySQL). `classify`: primeira palavra-chave fora de comentários. `SELECT`/`WITH`/`VALUES`/`SHOW`/`PRAGMA`/`EXPLAIN` → `Select`; `INSERT`/`REPLACE` → `Insert`; `UPDATE` → `Update`; `DELETE` → `Delete`; `CREATE`/`ALTER`/`DROP`/`TRUNCATE`/`RENAME` → `Ddl`; `BEGIN`/`START`/`COMMIT`/`ROLLBACK`/`SAVEPOINT`/`RELEASE` → `Transaction`; resto → `Other`.

- [ ] **Step 1: Escrever os testes** (módulos `#[cfg(test)]`); `at(src, marker)` é um helper que retorna `statement_at` com o offset da primeira ocorrência de `marker`:
  - `tokenize_covers_input_and_tolerates_unterminated`: para `"select 'abc"` e `"/* x"`, a concatenação dos tokens == entrada, e o último token é `String`/`Comment`.
  - `keywords_case_insensitive`: `SeLeCt` → `Keyword`; `customers` → `Identifier`.
  - `semicolon_splits`: `"select 1;\nselect 2;"` → ranges com texto `["select 1", "select 2"]`.
  - `blank_line_splits`: `"select 1\n\nselect 2"`, cursor em `select 2` → `"select 2"`.
  - `semicolon_inside_string_ignored`: `"select ';' as x; select 2"`, offset 3 → `"select ';' as x"`.
  - `dollar_quote_postgres`: `"do $$ begin; end $$; select 1"`, offset 2, `Postgres` → `"do $$ begin; end $$"`.
  - `cursor_after_semicolon_belongs_to_previous`: `"select 1;"`, offset 9 → `"select 1"`.
  - `blank_line_between_picks_previous`: `"select 1;\n\n\nselect 2"`, offset da linha 2 → `"select 1"`; só espaços → `None`.
  - `multiline_statement`: `"select a,\n  b\nfrom t\nwhere x = 1;"`, cursor em `from` → texto completo sem `;`.
  - `utf8_offsets`: `"select 'ção';select 2"`, cursor em `2` → `"select 2"` (offsets em bytes, sem pânico).
  - `classify_cases`: `"  -- c\nUPDATE t set a=1"` → `Update`; `"with x as (select 1) select * from x"` → `Select`; `"drop table t"` → `Ddl`; `"begin"` → `Transaction`.
- [ ] **Step 2: Rodar** `cargo test sql::` → FAIL.
- [ ] **Step 3: Implementar** com um scanner de bytes; a lista de palavras-chave é uma `&[&str]` ordenada com busca binária em maiúsculas.
- [ ] **Step 4: Rodar** `cargo test sql::` → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(sql): tolerant lexer and statement boundaries"`

---

### Task 5: Buffer de texto do editor

**Files:**
- Create: `src/editor/mod.rs`, `src/editor/buffer.rs`

**Interfaces:**
- Produces:
  - `struct Pos { line: usize, col: usize }` (`col` em chars), `Ord`
  - `enum Motion { Left, Right, Up, Down, WordLeft, WordRight, LineStart, LineEnd, PageUp(usize), PageDown(usize), DocStart, DocEnd }`
  - `struct Buffer` com: `from_text(&str) -> Self`, `text(&self) -> String`, `line_count`, `line(&self, i) -> Cow<str>` (sem `\n`), `cursor() -> Pos`, `set_cursor(Pos)` (limitado ao texto), `selection() -> Option<(Pos, Pos)>` (ordenada), `clear_selection()`, `select_all()`, `selected_text() -> Option<String>`, `byte_offset(Pos) -> usize`, `pos_at_byte(usize) -> Pos`, `insert_str(&str)` (substitui a seleção), `newline()` (copia a indentação da linha atual), `backspace()`, `delete_forward()`, `insert_tab()` (espaços até o próximo múltiplo de `tab_width`, padrão 4), `move_cursor(Motion, extend: bool)`, `cut() -> Option<String>`, `undo() -> bool`, `redo() -> bool`, `is_dirty()`, `mark_saved()`, `version() -> u64` (incrementa a cada mudança de texto; usado para re-tokenizar).

Regras: `Up`/`Down` preservam a coluna desejada; `LineStart` é "smart home" (primeiro caractere não branco; se já estiver nele, coluna 0); `WordLeft`/`WordRight` param em fronteiras entre palavra (alfanumérico + `_`) e o resto. Undo: inserções consecutivas de caracteres sem newline nem movimento entre elas formam **um** passo; qualquer outra edição é um passo. Desfazer até o estado salvo deixa `is_dirty() == false`.

- [ ] **Step 1: Escrever os testes**:
  - `insert_and_newline_keeps_indent`: texto `"  select"`, cursor no fim, `newline()` → linha 1 == `"  "`, cursor `(1,2)`.
  - `typing_groups_into_one_undo`: digitar `"abc"` char a char, depois `undo()` → texto vazio; `redo()` → `"abc"`.
  - `undo_to_saved_clears_dirty`: `mark_saved`, inserir, `undo` → `!is_dirty()`.
  - `selection_replace`: `"hello world"`, selecionar `world` com `move_cursor(Right, true)` ×5 a partir de `(0,6)`, `insert_str("rust")` → `"hello rust"`.
  - `smart_home`: `"    x"`, cursor `(0,5)`, `LineStart` → `(0,4)`, de novo → `(0,0)`.
  - `vertical_motion_keeps_desired_col`: linhas `"abcdef"`, `"ab"`, `"abcdef"`, cursor `(0,5)`, `Down` → `(1,2)`, `Down` → `(2,5)`.
  - `word_motion`: `"select o.id, c.name"`, de `(0,0)`, `WordRight` repetido para em `6, 7, 8, 9, 11, 13, 14, 15, 19` (fronteiras entre palavra e não palavra).
  - `unicode_columns`: `"ação 🚀"`, `Right` ×6 → `col == 6`; `backspace()` remove `🚀` inteiro.
  - `byte_offset_roundtrip`: para cada `Pos` válida em `"ção\nab"`, `pos_at_byte(byte_offset(p)) == p`.
- [ ] **Step 2: Rodar** `cargo test editor::buffer` → FAIL.
- [ ] **Step 3: Implementar `Buffer`** sobre `ropey::Rope`. Undo como pilha de `Edit { at: usize /*char idx*/, removed: String, inserted: String, cursor_before: Pos, cursor_after: Pos }`.
- [ ] **Step 4: Rodar** `cargo test editor::buffer` → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(editor): rope buffer with selection and undo"`

---

### Task 6: Teclado padrão e widget do editor

**Files:**
- Create: `src/editor/keymap.rs`, `src/editor/view.rs`, `src/ui/mod.rs`, `src/ui/theme.rs`

**Interfaces:**
- Consumes: `Buffer`, `Motion` (Task 5); `tokenize`, `Token`, `TokenKind`, `Dialect` (Task 4).
- Produces:
  - `enum KeyOutcome { Handled, NotHandled }`
  - `fn handle_key(buf: &mut Buffer, key: KeyEvent, clipboard: &mut String, page: usize) -> KeyOutcome`. Clipboard interno no M1 (o do sistema vem no M2). Teclas: caracteres imprimíveis, Enter, Backspace, Delete, Tab, setas, Home/End, PageUp/PageDown, `Ctrl+←/→` (palavra), `Ctrl+Home/End`, Shift+qualquer movimento estende a seleção, `Ctrl+A/C/X/V/Z/Y`, `Ctrl+Shift+Z` (= refazer). Teclas globais (F-keys, `Ctrl+T/W/S/Q`, `Ctrl+Enter`, Alt+…) devolvem `NotHandled`.
  - `fn paste(buf: &mut Buffer, text: &str)`, para `Event::Paste` (bracketed paste).
  - `struct Theme { accent, border, border_focused, text, dim, keyword, string, number, comment, identifier, null, selection_bg, cursor_line_bg, error, warning, ok, production }` (todos `Color`) com `Theme::default()` escuro em estilo btop usando `Color::Indexed`.
  - `struct EditorViewState { top_line: usize, left_col: usize, tokens: Vec<Token>, tokens_version: u64 }`
  - `struct EditorView<'a> { buf: &'a Buffer, dialect: Dialect, theme: &'a Theme, focused: bool }`, que implementa `StatefulWidget<State = EditorViewState>`. Desenha gutter de números de linha, highlighting por `TokenKind`, seleção, fundo na linha do cursor, e ajusta `top_line`/`left_col` para manter o cursor visível. Também `fn cursor_screen_pos(&self, area: Rect, state: &EditorViewState) -> Option<(u16, u16)>`, que considera largura de exibição (`unicode-width`).

- [ ] **Step 1: Escrever os testes**:
  - `keymap_shift_arrow_selects`: em `"abc"`, `Shift+Right` ×2 → `selected_text() == Some("ab")`.
  - `keymap_cut_paste`: selecionar tudo, `Ctrl+X`, `Ctrl+V` duas vezes → texto duplicado.
  - `keymap_global_keys_not_handled`: `F5`, `Ctrl+S` e `Ctrl+Q` → `NotHandled`, texto intacto.
  - `view_snapshot`: `insta::assert_snapshot!` do `TestBackend` 50×6 renderizando `"select id -- c\nfrom t where n = 'x';"` com o cursor na linha 2 (o snapshot fixa gutter e layout; as cores são verificadas no teste seguinte).
  - `view_keyword_colored`: célula da letra `s` de `select` tem `fg == theme.keyword`; a de `'x'` tem `fg == theme.string`.
  - `view_scrolls_to_cursor`: buffer de 100 linhas, cursor na linha 80, área de 10 linhas → `top_line` entre 71 e 80.
  - `cursor_pos_wide_chars`: linha `"東京x"`, cursor em `col 2` → coluna de tela = início do texto + 4.
- [ ] **Step 2: Rodar** `cargo test editor:: ui::theme` → FAIL.
- [ ] **Step 3: Implementar.** Re-tokenizar só quando `buf.version() != state.tokens_version`.
- [ ] **Step 4: Rodar** `cargo test editor::` → PASS; aprovar o snapshot com `cargo insta review` depois de conferir que está correto.
- [ ] **Step 5: Commit** `git commit -am "feat(editor): standard keymap and highlighted view"`

---

### Task 7: Workspace e painel Files

**Files:**
- Create: `src/workspace.rs`, `src/ui/files_panel.rs`

**Interfaces:**
- Produces:
  - `struct Workspace { root: PathBuf }`, `struct Entry { path: PathBuf, name: String, is_dir: bool, depth: usize }`
  - `enum WorkspaceError { OutsideWorkspace, InvalidName, AlreadyExists, NotUtf8, Io(std::io::Error) }`
  - `Workspace::new(root) -> Result<Self, WorkspaceError>`; `list(&self, expanded: &HashSet<PathBuf>) -> Result<Vec<Entry>, _>` (pastas primeiro, ordem alfabética sem diferenciar maiúsculas, ocultos excluídos, filhos só de pastas expandidas); `create_file(&self, dir: &Path, name: &str) -> Result<PathBuf, _>` (acrescenta `.sql` se não houver extensão); `create_dir`; `rename(&self, path: &Path, new_name: &str) -> Result<PathBuf, _>`; `delete(&self, path: &Path)` (pastas recursivo); `read(&self, path) -> Result<LoadedFile, _>`; `write(&self, path, text: &str, crlf: bool)` (atômico: grava `.<nome>.tmp` e renomeia).
  - `struct LoadedFile { text: String /* sempre \n */, crlf: bool }`
  - `struct FilesPanelState { expanded: HashSet<PathBuf>, selected: usize, entries: Vec<Entry> }` com `refresh(&mut self, ws: &Workspace)`, `move_selection(delta: isize)`, `toggle_selected() -> FilesAction` e um widget `FilesPanel`.
  - `enum FilesAction { None, Open(PathBuf), NewFile { dir: PathBuf }, NewDir { dir: PathBuf }, Rename(PathBuf), Delete(PathBuf) }`. Teclas no painel: `↑/↓`, `Enter`/`→` (abre arquivo ou expande), `←` (recolhe ou sobe ao pai), `a` novo arquivo, `A` nova pasta, `r` renomear, `d` excluir. Os prompts e confirmações ficam a cargo do App (Task 12).

- [ ] **Step 1: Escrever os testes**:
  - `list_dirs_first_sorted_hidden_excluded`: criar `b.sql`, `A.sql`, `zdir/`, `.hidden` → nomes `["zdir", "A.sql", "b.sql"]`.
  - `expanded_dir_shows_children_with_depth`: `zdir/x.sql` com `zdir` expandido → `x.sql` com `depth == 1` logo após `zdir`.
  - `create_file_adds_extension_and_rejects_duplicate`: `create_file(root, "q")` → `q.sql`; de novo → `AlreadyExists`.
  - `rejects_escape_and_bad_names`: `create_file(root, "../x")` → `InvalidName`; `rename(Path::new("/etc/passwd"), "x")` → `OutsideWorkspace`.
  - `crlf_roundtrip`: gravar `"a\r\nb\r\n"` direto em disco; `read` → `text == "a\nb\n"`, `crlf == true`; `write(.., crlf: true)` → bytes originais.
  - `non_utf8_is_error`: arquivo com `[0xff, 0xfe]` → `NotUtf8`.
  - `panel_left_on_child_selects_parent`: com `zdir` expandido e `x.sql` selecionado, `←` → seleção em `zdir`.
- [ ] **Step 2: Rodar** `cargo test workspace files_panel` → FAIL.
- [ ] **Step 3: Implementar.** Todos os caminhos passam por `canonicalize` e checagem `starts_with(root)`; nomes com `/`, `\` ou `..` são rejeitados.
- [ ] **Step 4: Rodar** → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(workspace): file operations and files panel"`

---

### Task 8: Conexões salvas e painel Databases

**Files:**
- Modify: `src/config/connections.rs` (acrescentar `ConnectionStore`)
- Create: `src/metadata.rs`, `src/ui/db_tree.rs`

**Interfaces:**
- Consumes: `MetadataRequest`/`MetadataResponse`/`SessionHandle`/`spawn_session` (Task 3).
- Produces:
  - `struct ConnectionStore { path: PathBuf, pub connections: Vec<ConnectionConfig> }` com `load(path) -> anyhow::Result<Self>` (arquivo ausente = vazio), `save(&self)`, `upsert(ConnectionConfig)`, `remove(id: &str)`, `get(id) -> Option<&ConnectionConfig>`. TOML com `[[connection]]`. `id` gerado por `new_connection_id() -> String` (timestamp + contador, sem dependência extra).
  - `struct MetadataCache` com `apply(&mut self, conn_id: &str, resp: MetadataResponse)`, `schemas(conn_id) -> Option<&[SchemaInfo]>`, `tables(conn_id, schema) -> Option<&[TableInfo]>`, `table(conn_id, schema, table) -> Option<&TableDetail>`, `clear(conn_id)`. Fica separada da árvore porque o autocomplete (M6) vai reusá-la.
  - `enum NodeKey { Conn(String), Schema { conn: String, schema: String }, Table { conn: String, schema: String, table: String }, Folder { conn: String, schema: String, table: String, folder: FolderKind } }`, `enum FolderKind { Columns, Keys, Indexes }`
  - `struct TreeRow { key: Option<NodeKey>, depth: usize, label: String, icon: &'static str, expandable: bool, expanded: bool, loading: bool, error: Option<String> }`
  - `struct DbTree` com `set_connections(&[ConnectionConfig])`, `rows(&self, cache: &MetadataCache) -> Vec<TreeRow>`, `toggle(&mut self, key: &NodeKey) -> Option<(String /*conn*/, MetadataRequest)>` (expandir sem dados em cache devolve o pedido a fazer e marca `loading`), `on_metadata(conn: &str, result: &Result<MetadataResponse, DbError>)` (limpa `loading` e guarda o erro), `set_conn_error(conn, String)`, `selected`/`move_selection`, e o widget `DbTreePanel`.
  - Teclas no painel: `↑/↓`, `Enter`/`→` expande, `←` recolhe ou sobe, `a` nova conexão, `e` editar, `d` excluir, `R` recarregar metadados da conexão selecionada. O App executa os efeitos.
  - Rótulos: conexão `"{name}"` (com `●` vermelho se `production`); tabela `"{name}"`, view `"{name} (view)"`; coluna `"{name}  {type}"` com `🔑` se PK; em `chaves`, `"PK (id)"` e `"FK customer_id → customers.id"`; índice `"{name} (cols)"` com `unique` quando for o caso.

- [ ] **Step 1: Escrever os testes**:
  - `store_roundtrip`: `upsert` de uma conexão SQLite com `production: true`, `save`, `load` → igual; o arquivo não contém `password`.
  - `store_missing_file_is_empty`.
  - `tree_expand_requests_schemas_then_tables`: `toggle(Conn)` → `Some((id, Schemas))` e a linha fica com `loading`; `apply` + `on_metadata` com `["main"]` → linha `main` em `depth 1`; `toggle(Schema)` → `Tables { schema: "main" }`.
  - `tree_table_folders`: com `TableDetail` de `orders` (Task 2) em cache, expandir a tabela e as três pastas → contém `"customer_id  INTEGER"`, `"FK customer_id → customers.id"` e `"idx_orders_customer (customer_id)"`.
  - `tree_error_shown_on_node`: `on_metadata` com `Err(Connect("no such file"))` → linha da conexão com `error == Some(..)`, `loading == false`.
  - `cached_expand_makes_no_request`: recolher e expandir de novo → `toggle` devolve `None`.
- [ ] **Step 2: Rodar** `cargo test connections metadata db_tree` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: saved connections, metadata cache and database tree"`

---

### Task 9: Grade de resultado

**Files:**
- Create: `src/result.rs`, `src/ui/result_panel.rs`

**Interfaces:**
- Consumes: `Column`, `Value`, `ExecSummary` (Task 2).
- Produces:
  - `struct ResultSet { columns: Vec<Column>, rows: Vec<Vec<Value>>, complete: bool, summary: Option<ExecSummary>, elapsed: Option<Duration>, error: Option<String> }` com `ResultSet::new(columns)`, `push_rows(rows, complete)`.
  - `struct GridState { row: usize, col: usize, top: usize, left_col: usize }`
  - `enum GridOutcome { Moved, NeedMore }`
  - `GridState::move_by(&mut self, rs: &ResultSet, d_row: isize, d_col: isize) -> GridOutcome`, que devolve `NeedMore` ao tentar descer da última linha carregada com `!rs.complete`. Também `page(&mut self, rs, down: bool, height: usize) -> GridOutcome`, `home`, `end` (o `end` com `!complete` devolve `NeedMore`).
  - `fn cell_text(v: &Value) -> String`: `display()` com `\n` → `↵`, `\r` removido, `\t` → espaço.
  - `fn column_widths(rs: &ResultSet) -> Vec<u16>`: `max(header, células carregadas)` em largura de exibição, limitado a **4..=40**.
  - `fn fit(s: &str, width: u16) -> String`: corta por largura de exibição terminando em `…`, ou completa com espaços.
  - Widget `ResultPanel { rs: Option<&ResultSet>, state: &mut GridState, theme, focused }`. Cabeçalho fixo em negrito; `NULL` com `theme.null` em itálico; célula selecionada em `selection_bg`. Título: `Result — {n} linhas{+ se !complete} · {ms} ms`; para DML, `"{n} linhas afetadas · {ms} ms"`; erro em `theme.error`. Teclas no painel: setas, PageUp/PageDown, Home/End, `Ctrl+Home/End`.

- [ ] **Step 1: Escrever os testes**:
  - `need_more_at_last_loaded_row`: 500 linhas carregadas, `!complete`, `row = 499`, `move_by(1,0)` → `NeedMore`; com `complete` → `Moved` e `row` continua 499.
  - `widths_clamped_and_unicode`: coluna `name` com `"東京東京"` → 8; texto de 200 chars → 40; header `"id"` com valores `1` → 4.
  - `cell_text_flattens_newlines`: `Text("a\nb\tc")` → `"a↵b c"`.
  - `fit_truncates_by_display_width`: `fit("東京東京", 5)` → `"東京…"` (largura 5); `fit("ab", 4)` → `"ab  "`.
  - `huge_value_renders_one_line`: `ResultSet` com um `Json` de 10 KB e quebras de linha, renderizado em `TestBackend` 60×8 → a linha 2 contém `…` e o render não entra em pânico.
  - `panel_snapshot`: `insta` de um resultado de 3 linhas, com um `NULL`, em 60×8.
- [ ] **Step 2: Rodar** `cargo test result` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(result): paged grid with unicode-aware widths"`

---

### Task 10: Histórico de execução e painel Output

**Files:**
- Create: `src/output.rs`, `src/ui/output_panel.rs`

**Interfaces:**
- Consumes: `StatementKind` (Task 2).
- Produces:
  - `enum RunStatus { Ok, Error, Cancelled }`
  - `struct NewEntry { at: chrono::DateTime<chrono::Local>, connection_id: String, connection_name: String, sql: String, kind: StatementKind, status: RunStatus, rows: Option<u64>, duration_ms: u64, error: Option<String> }`
  - `struct HistoryEntry { id: i64, ..NewEntry }` (mesmos campos de `NewEntry` mais `id`)
  - `fn summary_text(e: &HistoryEntry) -> String`: `Select` → `"{n} linhas"`; `Insert` → `"{n} inseridas"`; `Update` → `"{n} atualizadas"`; `Delete` → `"{n} apagadas"`; demais → `"ok"`; `Error` → `"erro: {primeira linha da mensagem}"`; `Cancelled` → `"cancelada"`.
  - `struct HistoryStore` (async, um `SqliteConnection` do sqlx): `open(path: &Path, cap: usize) -> Result<Self>` (cria o arquivo com modo 0600 antes de conectar e a tabela se não existir); `append(&mut self, e: NewEntry) -> Result<HistoryEntry>` (apaga as mais antigas além de `cap`); `recent(&mut self, limit: usize) -> Result<Vec<HistoryEntry>>` (mais novas primeiro).
  - `const HISTORY_CAP: usize = 5_000;`
  - `enum OutputFilter { All, Connection(String) }`, `struct OutputPanelState { entries: VecDeque<HistoryEntry>, filter: OutputFilter, selected: usize }` com `push_front(e)`, `visible(&self) -> Vec<&HistoryEntry>`, `toggle_filter(current_conn: Option<&str>)`. Widget `OutputPanel`, com linhas `HH:MM:SS  {conn}  {sql de uma linha, truncado}  {duração} ms  {summary_text}`; erros em `theme.error`, canceladas em `theme.warning`. Teclas: `↑/↓`, `f` alterna o filtro, `Enter` → `OutputAction::Reopen(String /*sql*/)`, para o App inserir numa aba de console nova.

- [ ] **Step 1: Escrever os testes** (`#[tokio::test]`):
  - `file_created_with_0600`: depois de `open`, `metadata.permissions().mode() & 0o777 == 0o600`.
  - `cap_prunes_oldest`: `cap = 3`, 5 appends → `recent(10)` tem 3, com o SQL das 3 últimas, mais nova primeiro.
  - `persists_across_reopen`: append, drop, open de novo → 1 entrada.
  - `summary_texts`: um caso por regra acima, incluindo um erro de várias linhas (só a primeira aparece).
  - `filter_by_connection`: entradas de `c1` e `c2`, filtro `Connection("c1")` → só as de `c1`.
- [ ] **Step 2: Rodar** `cargo test output` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(output): persisted execution history and panel"`

---

### Task 11: Layout, visibilidade dos painéis e foco

**Files:**
- Create: `src/app/mod.rs` (só o esqueleto de módulos), `src/app/layout.rs`, `src/app/keys.rs`, `src/ui/tabs_bar.rs`, `src/ui/statusbar.rs`

**Interfaces:**
- Produces:
  - `enum BottomTab { Result, Output }`, `enum Focus { Files, Databases, Editor, Bottom }`
  - `struct Visibility { files: bool, databases: bool, bottom: Option<BottomTab>, fullscreen: bool }` (padrão: tudo visível, `bottom = Some(Result)`, `fullscreen = false`) com `toggle_files()`, `toggle_databases()`, `toggle_bottom(tab: BottomTab)` (mostra nessa aba; se já estiver nela, esconde), `toggle_fullscreen()` e `is_visible(Focus) -> bool`.
  - `struct Rects { files: Option<Rect>, databases: Option<Rect>, tabs_bar: Rect, editor: Rect, bottom: Option<Rect>, status: Rect, too_small: bool }`
  - `fn compute(area: Rect, v: &Visibility) -> Rects`: status = última linha; coluna esquerda com `clamp(area.width * 22 / 100, 24, 40)` quando houver painel esquerdo visível, dividida 40/60 entre Files e Databases (ou 100% para um só); `tabs_bar` com 1 linha acima do editor; `bottom` com 40% da altura da coluna direita, mínimo 5; `fullscreen` → só `tabs_bar` + `editor` + `status`; `area < 80×24` → `too_small = true`.
  - `fn next_focus(current: Focus, v: &Visibility, dir: FocusDir) -> Focus`, com `enum FocusDir { Next, Prev, Left, Right, Up, Down }`. Pula painéis invisíveis; `Left`/`Right`/`Up`/`Down` seguem a geometria (Files ↕ Databases à esquerda; Editor ↕ Bottom à direita).
  - `const GLOBAL_KEYS: &[(&str /*tecla*/, &str /*ação*/)]`, com todos os atalhos da seção "Decisões deste plano"; é a fonte do modal de ajuda e da barra de status.
  - Widget `TabsBar { titles: &[TabTitle], active: usize, theme }` com `struct TabTitle { conn_label: Option<String>, title: String, dirty: bool, production: bool, running: bool }`, renderizado como `[conn] title●`. Widget `StatusBar { hint: &str, message: Option<(&str, MessageLevel)>, theme }` com `enum MessageLevel { Info, Warning, Error }`.

- [ ] **Step 1: Escrever os testes**:
  - `default_layout_100x30`: `compute(100×30, default)` → `files`, `databases` e `bottom` são `Some`; largura esquerda 24 (`22% de 100 = 22`, limitado a 24); `status.y == 29`.
  - `toggle_bottom_semantics`: padrão `Some(Result)`; `toggle_bottom(Output)` → `Some(Output)`; de novo → `None`; `toggle_bottom(Result)` → `Some(Result)`.
  - `hiding_both_left_panels_removes_column`: `editor.x == 0`.
  - `fullscreen_only_editor`: `files`, `databases` e `bottom` são `None`; `editor.height == 28`.
  - `too_small_flag`: 79×24 e 80×23 → `too_small`; 80×24 → não.
  - `focus_skips_hidden`: Databases oculto, `next_focus(Files, Next)` → `Editor`; `next_focus(Editor, Down)` com `bottom = None` → `Editor`.
  - `layout_snapshots`: `insta` em `TestBackend` 100×30 de um frame com bordas e títulos vazios para: padrão, sem Files, tela cheia (helper `render_frame(&Visibility)` neste módulo de testes, que desenha blocos com títulos `Files`, `Databases`, `Result`/`Output`).
  - `tiny_terminal_renders_warning`: renderizar em 40×10 → o buffer contém `Terminal pequeno demais (mín. 80×24)`, sem pânico.
- [ ] **Step 2: Rodar** `cargo test app::layout` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** → PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(app): layout, panel visibility and focus"`

---

### Task 12: App — abas, execução, modais e loop principal

**Files:**
- Create: `src/app/event.rs`, `src/app/tabs.rs`, `src/ui/modal.rs`
- Modify: `src/app/mod.rs`, `src/main.rs`
- Test: `tests/app_flow.rs`

**Interfaces:**
- Consumes: tudo o que veio antes.
- Produces:
  - `enum AppEvent { Input(crossterm::event::Event), Session(SessionId, SessionEvent), History(HistoryEntry), Tick }`
  - `fn spawn_input_thread(tx: std::sync::mpsc::Sender<AppEvent>)`
  - `struct EditorTab { id: u64, title: String, path: Option<PathBuf>, crlf: bool, buffer: Buffer, view: EditorViewState, connection_id: Option<String>, session: Option<SessionHandle>, result: Option<ResultSet>, grid: GridState, running: Option<u64>, pending: Option<PendingRun> }`. `PendingRun` guarda, por statement, o SQL e o horário de início, para montar `NewEntry` no `Done`/`Failed`.
  - `struct Tabs` com `open_console() -> u64` (título `console-{n}`), `open_file(path, LoadedFile) -> u64` (se o arquivo já estiver aberto, só ativa a aba), `close(id)`, `active()`/`active_mut()`, `next()`/`prev()`, `by_session(SessionId) -> Option<&mut EditorTab>`, `detach_path(path)` (a aba vira console suja).
  - `enum Modal { Confirm { title, message, on_yes: ModalAction }, Prompt { title, input: String, on_submit: PromptAction }, ConnectionForm(ConnectionFormState), ConnectionPicker { selected: usize }, Help }`. `ConnectionFormState` tem os campos Nome, Tipo (só `sqlite` habilitado no M1), Caminho e Produção; `Tab` alterna os campos, `Enter` salva e `Esc` cancela. Validação: nome não vazio, caminho não vazio.
  - `struct App` com `App::new(paths: AppPaths, rt: tokio::runtime::Handle, events: Sender<AppEvent>) -> anyhow::Result<App>`, `handle(&mut self, ev: AppEvent) -> Control` (`enum Control { Continue, Quit }`) e `draw(&mut self, f: &mut Frame)`.
  - `main.rs`: cria o runtime tokio, `AppPaths::resolve()`, entra em raw mode e na tela alternativa, ativa bracketed paste e `PushKeyboardEnhancementFlags(DISAMBIGUATE_ESCAPE_CODES)` quando `supports_keyboard_enhancement()`, e instala um panic hook que restaura o terminal antes de imprimir o pânico. Loop: `draw`; `recv_timeout(250 ms)`; drena o que estiver pendente; repete até `Quit`.

Comportamento:
- **Executar** (`F5`/`Ctrl+Enter`): com seleção, `split_statements(seleção)`; sem seleção, `statement_at(cursor)`. Sem conexão na aba, abre o `ConnectionPicker` e executa depois da escolha. Sem statement, mostra a mensagem `Nenhum statement sob o cursor` (Warning). Sem sessão, faz `spawn_session` na primeira execução. `running = Some(run_id)` e a aba mostra `⟳`.
- **Eventos de sessão** atualizam o `ResultSet` da aba. Quando a grade devolve `NeedMore`, envia `FetchMore`. `Done`/`Failed` criam um `NewEntry`, gravado pelo `HistoryStore` numa task tokio, que envia `AppEvent::History` de volta. `Failed` põe o erro em `ResultSet.error` e na barra de status (Error). `ConnectFailed` mostra o erro na barra e descarta a sessão (a próxima execução tenta conectar de novo).
- **Databases**: um worker de metadados por conexão (id de sessão separado, guardado num `HashMap<String, SessionHandle>`), criado ao expandir a conexão pela primeira vez.
- **Arquivos**: `Ctrl+S` grava; console sem caminho abre um `Prompt` pedindo o nome do arquivo no workspace. `Open` de `FilesAction` abre a aba. `Delete` pede `Confirm`; se o arquivo estiver aberto, chama `detach_path`.
- **Trabalho não salvo**: `Ctrl+W` numa aba suja → `Confirm` "Descartar alterações em {title}?". `Ctrl+Q` com qualquer aba suja → `Confirm` listando as abas. Fechar uma aba envia `SessionCommand::Close`.
- **Abertura**: o app começa com um console vazio, sem conexão.
- **Mensagens** na barra de status somem no próximo `Input`.

- [ ] **Step 1: Escrever os testes** em `tests/app_flow.rs`. O helper `TestApp` cria `AppPaths::under(tmp)`, um runtime tokio próprio, o canal e o `App`; `key(code, mods)` envia `AppEvent::Input`; `pump_until(pred, 3s)` repassa ao `App` os eventos que chegam no receptor até `pred(&app)` ser verdadeiro; `screen()` renderiza num `TestBackend` 120×40 e devolve o texto. Antes de cada teste, grava em `connections.toml` uma conexão SQLite apontando para a fixture da Task 2.
  - `run_query_end_to_end`: escolher a conexão (`F6`, `Enter`), digitar `select name from customers order by id;`, `F5` → a tela contém `Ana`, `Bia` e `2 linhas`; `F4` → a tela contém `2 linhas` na linha do Output com o nome da conexão.
  - `fetch_more_on_scroll`: fixture com 1.200 linhas, `F5`, foco na grade (`Alt+↓`), `Ctrl+End` repetido até que `result.rows.len() == 1200` → acontece em até 3 s.
  - `error_goes_to_output_and_status`: `selec 1` + `F5` → a barra de status contém `syntax error`; o Output tem uma entrada `erro:`; digitar `x` depois ainda edita o buffer.
  - `quit_with_dirty_tab_asks`: digitar `x`, `Ctrl+Q` → `Control::Continue` e o modal mostra `console-1`; `Esc` fecha o modal; confirmar com `Enter` num novo `Ctrl+Q` → `Control::Quit`.
  - `delete_open_file_detaches_tab`: abrir `a.sql` pelo Files, apagar pelo Files (`d`, `Enter`) → a aba fica sem `path`, `buffer.is_dirty()` e a tela mostra `●`.
  - `toggle_panels`: `F1`, `F2` e `F3` escondem Files, Databases e Result (a tela deixa de conter esses títulos); `Alt+m` → tela cheia; `Alt+m` de novo restaura.
  - `resize_tiny_while_running`: iniciar a CTE recursiva, `AppEvent::Input(Event::Resize(40, 10))`, renderizar → contém o aviso de terminal pequeno; `F9` cancela; o Output registra `cancelada`.
- [ ] **Step 2: Rodar** `cargo test --test app_flow` → FAIL.
- [ ] **Step 3: Implementar** `event.rs`, `tabs.rs`, `modal.rs`, o `App` e o `main.rs`.
- [ ] **Step 4: Rodar** `cargo test` (a suíte inteira) → PASS; clippy e fmt limpos.
- [ ] **Step 5: Commit** `git commit -am "feat(app): tabs, execution flow, modals and main loop"`

---

### Task 13: Verificação manual e README

**Files:**
- Modify: `README.md` e `docs/README.pt-BR.md` (acrescentar uso: `cargo run --release`, tabela de atalhos do M1 igual a `GLOBAL_KEYS`, onde ficam config e dados), `CHANGELOG.md` (entradas do M1 em `[Unreleased]`)
- Create: `scripts/demo-db.sh` (cria `demo.sqlite` com `customers`/`orders` e 1.200 pedidos)

- [ ] **Step 1: Gerar o banco de demonstração** com `bash scripts/demo-db.sh /tmp/demo.sqlite` e conferir que `sqlite3 /tmp/demo.sqlite 'select count(*) from orders'` imprime `1200`. Se o `sqlite3` não estiver instalado, o script usa `cargo run --example` ou o próprio binário; o implementador escolhe.
- [ ] **Step 2: Rodar o app dentro do tmux** e capturar a tela: `DATABASETUI_HOME=$(mktemp -d) tmux new-session -d -x 120 -y 40 'cargo run --release'`; criar a conexão pelo `a` no painel Databases; executar `select * from orders;`; rolar até o fim da grade; `tmux capture-pane -p`. Conferir: grade com dados, título com `1200 linhas`, Output com a execução.
- [ ] **Step 3: Conferir a restauração do terminal**: sair com `Ctrl+Q` → o shell volta normal (cursor visível, sem raw mode).
- [ ] **Step 4: Commit** `git add README.md docs/README.pt-BR.md CHANGELOG.md scripts && git commit -m "docs: usage, shortcuts and demo database script"`
