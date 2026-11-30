# M4 — Postgres, MySQL e MariaDB — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ligar o `dbtui` a PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+ pelo mesmo trait de driver, com senhas no keyring, árvore com databases, conexão + database por aba, cancelamento nativo, transações (auto/manual, `TX`), proteção de produção, erro com posição e testes de integração contra a matriz de versões em Docker.

**Architecture:** Continua uma crate única (`lib` + `bin`), UI síncrona e um worker tokio por sessão (`db::worker`). Os drivers de rede usam `sqlx` com o **protocolo de texto** (`sqlx::raw_sql`) para os statements do usuário e queries preparadas para metadados; o que é comum aos dois fica em `db::net`. Senhas passam por `secrets` (memória do processo + keyring, sempre fora da thread de UI) e nunca entram em `ConnectionConfig`. O estado de transação é real no SQLite (`sqlite3_get_autocommit`) e acompanhado por um módulo puro (`db::tx::Tracker`) nos bancos de rede, com consultas de sincronização no MySQL/MariaDB quando o acompanhamento não basta.

**Tech Stack:** o do M3 mais:
- `sqlx 0.9` com as features `postgres`, `mysql` e `tls-rustls-ring-native-roots`, além das atuais;
- `keyring-core 1` com os backends `zbus-secret-service-keyring-store 1` (só Linux, Secret Service em Rust puro sobre `zbus`, runtime tokio e criptografia Rust, nunca `libdbus`) e `apple-native-keyring-store 1` (só macOS, keychain);
- `zeroize 1`.

**Spec:** `docs/superpowers/specs/2026-11-30-m4-bancos-de-rede-design.md` (manda neste marco) · Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` · Pendências: a seção "M4" de `2026-11-28-m1-followups.md` e o item "Exports: connect is not cancellable" de `2026-11-29-m2-followups.md` fazem parte deste plano (mapa no design §7).

## Global Constraints

- Nome do binário: `dbtui`. Nome do pacote: `databasetui`.
- Terminal mínimo 80×24; abaixo disso, renderizar só o aviso `Msg::TerminalTooSmall`.
- A thread de UI nunca faz E/S de banco, de rede nem de keyring (§7.3, design §4). Toda chamada a `Session`, ao keyring e a conexões auxiliares de cancelamento acontece em tasks tokio (`spawn_blocking` para o keyring).
- Limites de tempo: conectar **10 s** (`connect_timeout_secs` no `config.toml`), keyring **5 s**, conexão auxiliar de cancelamento **5 s**, Commit/Rollback ao fechar **10 s**.
- Página de resultado: **500** linhas (`PAGE_SIZE`).
- Versões mínimas: **PostgreSQL 13**, **MySQL 8.0**, **MariaDB 10.6**; abaixo disso, avisa e deixa conectar.
- Matriz de integração: Postgres **13** e **18**, MySQL **8.0** e **8.4**, MariaDB **10.6** e **11.4**.
- Senha nunca aparece em arquivo, log, histórico, mensagem, `Debug` ou snapshot. `connections.toml` nunca tem senha; arquivos antigos continuam lendo sem alteração.
- Diretórios: config `~/.config/databasetui/`, dados `~/.local/share/databasetui/`; `DATABASETUI_HOME=<dir>` sobrepõe tudo (testes).
- Bordas `BorderType::Rounded`; paleta de 256 cores (`Color::Indexed`).
- **Projeto open source profissional:**
  - **Idioma:** código, identificadores, comentários, rustdoc, mensagens de commit, `README.md`, `CONTRIBUTING.md` e `docs/ARCHITECTURE.md` em **inglês**.
  - **Licença:** `MIT OR Apache-2.0`.
  - **Commits:** Conventional Commits.
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]`).
  - **Robustez:** nada de `unwrap()`/`expect()` fora de testes, exceto em invariantes comentadas. `unsafe` só para chamadas FFI do SQLite, com comentário `SAFETY`.
  - **Dependências:** só as do Tech Stack; licenças aceitas pelo `deny.toml` (ajustá-lo só para acrescentar uma licença permissiva exigida por uma dependência nova, com justificativa no commit).
- **Textos via i18n** (`crate::i18n`, `en` e `pt-BR`). Os textos citados neste plano são os valores `pt-BR`; o implementador escreve também o `en`. Rótulos de teclas (`F7`, `Ctrl+T`) são literais. Testes nunca comparam com texto traduzido literal: usam `tr(Msg::…)`/`trf(…)`, com `i18n::init(Locale::PtBr)`.
- Testes de app: clipboard `osc52`; segredos com `MemorySecretStore` (nunca o keyring real).
- O comportamento com SQLite não muda, exceto pelas correções listadas. Todos os testes do M1–M3 continuam passando (ajustes mecânicos de API só onde a task diz).
- **Testes de integração de rede** (`tests/net_*.rs`): rodam quando `DBTUI_IT=1`; sem a variável, cada teste imprime `skipped: set DBTUI_IT=1 (see CONTRIBUTING.md)` e passa. Nesta sessão o Docker funciona: o implementador **roda** `scripts/it.sh` nas tasks que mexem em driver de rede.
- Ao fim de **cada** task: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` e `cargo +1.94 check --all-targets --locked` limpos; `cargo deny check` se mexer em `Cargo.toml`/`Cargo.lock`; `scripts/it.sh` se mexer em `src/db/`.
- **Commit e push a cada task** (`git push -u origin claude/cool-galileo-2wywqo`).

## Decisões deste plano (complementam o design)

1. **Atalhos:** `F7` = Commit, `F8` = Rollback (globais, os dois esquemas); "Alternar autocommit/manual" (`Action::ToggleTxMode`) só na paleta, como `ToggleKeymap`. `Ctrl+T` **dentro do formulário de conexão** = Testar conexão (o `Ctrl+T` global não age com modal aberto).
2. **`TxState`** (em `db::types`): `Idle`, `Open`, `Failed`, `Unknown`. **`TxMode`**: `Auto`, `Manual`. Indicadores no cabeçalho do editor e no rótulo da aba: `TX` (Open, cor de destaque), `TX!` (Failed, cor de erro), `TX?` (Unknown, cor de aviso), `MANUAL` (modo manual e Idle, cor discreta).
3. **Rótulo da aba:** `[{conexão}/{database}] {título}`, com `●` vermelho antes de `[` em conexão de produção. Sem database escolhida: `[{conexão}]`.
4. **Modal de senha** (`Modal::Password`): título `Senha de {conexão}`, campo mascarado (`•`), a mensagem do servidor quando a anterior falhou, `Enter` conecta, `Esc` desiste (a ação pendente é descartada, com `tr(Msg::ConnectAborted)`, `Conexão cancelada`).
5. **Ação pendente de conexão:** `enum PendingConnect { Execute { tab: u64 }, Metadata { conn: String, database: Option<String>, request: MetadataRequest }, Export(ExportRequest), Test(ConnectionFormState), Databases { tab: u64 } }`. Guardada pelo `App` enquanto o modal de senha estiver aberto, e refeita depois.
6. **`connections.toml`:** os campos de rede novos ficam em `ConnectionParams::Network`, com `#[serde(default)]`: `password: PasswordMode` (padrão `Keyring`), `tls: TlsMode` (padrão `Prefer`) e `tls_ca: Option<PathBuf>`. `transactions: TxDefault` (padrão `Default`) fica em `ConnectionConfig`, porque também vale para o SQLite. Como o TOML é plano, o arquivo continua com todos os campos no mesmo `[[connection]]`. `serde(rename_all = "kebab-case")` nos enums (`verify-ca`, `verify-full`).
7. **Histórico:** colunas novas `stmt_offset INTEGER`, `error_pos INTEGER` e `database TEXT`, acrescentadas pela migração por coluna que já existe em `output.rs`.
8. **Fechar com transação:** `Modal::TxClose { tab: u64, then: AfterTx }`, com `enum AfterTx { CloseTab, Quit, SwitchConnection(usize), SwitchDatabase(Option<String>), EditConnection(ConnectionConfig), DeleteConnection(String), ToggleMode }`. Botões: `[C]ommit`, `[R]ollback`, `Esc` cancela. Quit com várias abas abre um modal por aba, em ordem de abas.
9. **Confirmação de produção:** `Modal::ConfirmDestructive { tab: u64, items: Vec<(String /*início do statement*/, DestructiveReason)> }`. `Enter` roda o run inteiro, `Esc` cancela tudo. Título `Conexão de produção`.
10. **Exportar tudo** usa `db::open_session` (senha e timeout iguais aos da aba). Enquanto conecta, o diálogo de exportação mostra `Conectando…` e `Esc` cancela.

## Review Focus

1. **Servidor some no meio** (container parado durante uma query longa, com página pendente, durante metadados, durante o Commit do "fechar com TX"): a UI nunca fica em "rodando" ou "conectando" para sempre. A aba sai com `Disconnected`, reconecta na próxima execução, e o Commit que falhou mantém a aba aberta com o erro. → testes `net_pg::server_restart_*` (Task 7) e `app_flow::tx_close_commit_fails_keeps_tab` (Task 14).
2. **Senhas difíceis** (`p@ss:w/ord ção"'\`, vazia com modo `keyring`, senha errada guardada, keyring travado): conecta, pede de novo ou avisa, e a senha nunca aparece. → usuário de teste com senha especial na compose (Task 6); `secrets::keyring_timeout_falls_back` (Task 2); `app_flow::wrong_password_reprompts` e `password_never_rendered` (Task 11).
3. **Valores esquisitos** (`numeric` com 1000 dígitos, `BIGINT UNSIGNED` máximo, `NaN`/`Infinity`, data `infinity`, `bytea` vazio, enum, array, `NULL` vs `''`, `SELECT;` sem colunas no PG, `CALL` com vários result sets no MySQL): aparecem como texto e nunca derrubam a query. → `net_pg::odd_values` (Task 7) e `net_mysql::odd_values_and_multi_results` (Task 8).
4. **Transação e ações da UI em sequência** (`F7` com página pendente no PG, `F8` durante uma query, trocar database com TX, sair com 3 abas em TX): nada fica preso e nenhum commit acontece sem confirmação. → `worker::commit_with_pending_page_drains` (Task 5), `net_pg::manual_mode_*` (Task 7) e `app_flow::quit_with_open_transactions` (Task 14).
5. **Posições com texto não ASCII** (`ação` antes do erro, CRLF, comentário antes do statement, executar uma seleção no meio da linha): o cursor vai ao byte certo. → `exec::error_cursor_maps_chars_to_bytes` (Task 16) e `net_pg::error_position_after_multibyte` (Task 7).

---

## File Structure

```
src/sql/lexer.rs, src/sql/statement.rs   # E'', comentários aninhados, dollar-quote linear, `-- ` do MySQL, CTE de escrita
src/sql/safety.rs                        # destructive(), runs_outside_transaction() — novo
src/config/connections.rs                # PasswordMode, TlsMode, TxDefault, campos novos de Network
src/config/settings.rs                   # connect_timeout_secs
src/secrets.rs                           # Secret, SecretStore, MemorySecretStore, KeyringStore, Secrets — novo
src/db/mod.rs                            # Driver/Session novos, ConnectTarget, open_session, DbError novos
src/db/types.rs                          # TxState, TxMode, ServerVersion { product, version, numeric }
src/db/tx.rs                             # Tracker (puro) — novo
src/db/net.rs                            # TLS, timeouts, conversão texto -> Value, filtro de segredo, cancel auxiliar — novo
src/db/postgres.rs                       # driver PostgreSQL — novo
src/db/mysql.rs                          # driver MySQL/MariaDB — novo
src/db/sqlite.rs                         # API nova, TxState real, error_offset, pendências
src/db/worker.rs                         # cancel aguardado, liberar sessão, comandos/eventos de transação, vigia de pânico
src/metadata.rs                          # chave (conexão, database)
src/ui/db_tree.rs                        # nível database (PG), NodeKey com database
src/ui/modal.rs                          # formulário de rede, Testar, Password, TxClose, ConfirmDestructive, seletor de database
src/ui/tabs_bar.rs, src/app/draw.rs      # rótulo [conn/db], ●, TX/TX!/TX?/MANUAL
src/app/dbpanel.rs                       # workers de metadados por (conexão, database), senha pendente
src/app/connect.rs                       # PendingConnect, modal de senha, Testar conexão, avisos de versão — novo
src/app/tx.rs                            # modos, F7/F8, fechar com TX, produção — novo
src/app/exec.rs, src/app/tabs.rs         # offsets, Disconnected/WorkerDied, database da aba
src/output.rs, src/app/history.rs        # colunas novas, ir para o erro
src/export/job.rs                        # open_session cancelável
compose.yaml, scripts/it.sh              # matriz de integração — novos
tests/common/net.rs                      # alvos da matriz, skip sem DBTUI_IT — novo
tests/net_pg.rs, tests/net_mysql.rs      # integração — novos
.github/workflows/ci.yml                 # job integration
```

---

### Task 1: Lexer, classificação e regras de segurança de statements

**Files:**
- Modify: `src/sql/lexer.rs`, `src/sql/statement.rs`, `src/sql/mod.rs`
- Create: `src/sql/safety.rs`
- Test: os mesmos arquivos

**Interfaces:**
- Produces:
  - `tokenize` (Postgres): `E'…'`/`e'…'` com barra invertida como escape; `/* /* */ */` aninhado. A tag dollar-quote é procurada uma vez a partir da abertura (custo linear: um texto com 100.000 `$` isolados tokeniza em menos de 50 ms no teste). MySQL: `--` só abre comentário seguido de espaço, tab, quebra de linha ou fim do texto; `#` comentário; barra invertida em strings (já existe).
  - `classify`: `WITH … (DELETE|UPDATE|INSERT …) SELECT` → o tipo da escrita mais forte encontrada em qualquer profundidade da lista de CTEs (`Delete` > `Update` > `Insert`); sem escrita, a instrução principal (regra atual).
  - `pub enum DestructiveReason { DeleteWithoutWhere, UpdateWithoutWhere, Drop, Truncate }` e `pub fn destructive(sql: &str, dialect: Dialect) -> Option<DestructiveReason>` em `sql::safety`. Regras do design §6.8: `WHERE` precisa estar na profundidade de parênteses do próprio `DELETE`/`UPDATE` (dentro de uma CTE, a profundidade da CTE); `DELETE t1 FROM t1 JOIN t2 …` sem `WHERE` (MySQL) conta. Mensagens: `Msg::DestructiveDeleteNoWhere` (`DELETE sem WHERE`), `Msg::DestructiveUpdateNoWhere` (`UPDATE sem WHERE`), `Msg::DestructiveDrop` (`DROP`), `Msg::DestructiveTruncate` (`TRUNCATE`).
  - `pub fn runs_outside_transaction(sql: &str) -> bool` (só Postgres): `VACUUM`, `CREATE INDEX CONCURRENTLY`, `DROP INDEX CONCURRENTLY`, `REINDEX … CONCURRENTLY`, `CREATE DATABASE`, `DROP DATABASE`, `CREATE TABLESPACE`, `DROP TABLESPACE`, `ALTER SYSTEM`, `CLUSTER` sem argumentos, `ALTER DATABASE … SET TABLESPACE`.
  - `pub fn implicit_commit(sql: &str) -> bool` (MySQL/MariaDB): DDL (`CREATE`, `ALTER`, `DROP`, `RENAME`, `TRUNCATE`, exceto `CREATE/DROP TEMPORARY TABLE`), `LOCK TABLES`, `UNLOCK TABLES`, `GRANT`, `REVOKE`, `CREATE/ALTER/DROP USER`, `SET PASSWORD`, `ANALYZE/OPTIMIZE/REPAIR/CHECK TABLE`, `LOAD INDEX`, `FLUSH`, `RESET`, `START TRANSACTION`/`BEGIN` (abre outra), `SET autocommit = 1`.

- [ ] **Step 1: Escrever os testes**
  - `lexer::postgres_escape_string`: `select E'it\'s' ; x` → um único token `String` até o segundo `'`; com `Dialect::Generic`, `\'` não escapa.
  - `lexer::nested_comments_postgres`: `/* a /* b */ c */ select 1` → o comentário termina no segundo `*/`; no MySQL termina no primeiro.
  - `lexer::dollar_quote_is_linear`: 100.000 repetições de `$a ` → `tokenize` em < 50 ms (medido com `Instant`; o limite vale no build de debug).
  - `lexer::mysql_double_dash_needs_space`: `select 1--2` no MySQL → sem comentário; `select 1 -- x` → comentário.
  - `statement::classify_data_modifying_cte`: `WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d` → `Delete`; `WITH u AS (UPDATE t SET a=1 RETURNING *), i AS (INSERT INTO l SELECT * FROM u) SELECT 1` → `Update`; `WITH x AS (SELECT 1) SELECT * FROM x` → `Select`.
  - `safety::destructive_cases` (tabela): `delete from t` → `DeleteWithoutWhere`; `delete from t where id = 1` → `None`; `update t set a = (select b from u where u.id = 1)` → `UpdateWithoutWhere`; `with d as (delete from t returning *) select * from d` → `DeleteWithoutWhere`; `delete t1 from t1 join t2 on t1.id = t2.id` (MySQL) → `DeleteWithoutWhere`; `drop table t` → `Drop`; `truncate t` → `Truncate`; `select 'delete from t'` → `None`; `-- delete from t\nselect 1` → `None`.
  - `safety::outside_transaction_cases`: `vacuum`, `VACUUM ANALYZE t`, `create index concurrently i on t(a)`, `create database x` → `true`; `create index i on t(a)`, `select 1` → `false`.
  - `safety::implicit_commit_cases`: `create table t(a int)`, `lock tables t write`, `set autocommit = 1`, `SET AUTOCOMMIT=1` → `true`; `create temporary table t(a int)`, `insert into t values (1)`, `set autocommit = 0` → `false`.
- [ ] **Step 2: Rodar** `cargo test sql::` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(sql): postgres lexer gaps, data-modifying CTEs and statement safety rules`.

---

### Task 2: Modelo de conexão de rede e segredos

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`, `deny.toml` (se preciso), `src/config/connections.rs`, `src/config/settings.rs`, `src/lib.rs`
- Create: `src/secrets.rs`
- Test: `src/config/connections.rs`, `src/secrets.rs`

**Interfaces:**
- Produces:
  - Em `config::connections`: `enum PasswordMode { Keyring, Ask, None }`, `enum TlsMode { Disable, Prefer, Require, VerifyCa, VerifyFull }` e `enum TxDefault { Default, Auto, Manual }`, todos com `Default` e `serde(rename_all = "kebab-case")`. Campos novos em `ConnectionParams::Network`: `password`, `tls` e `tls_ca: Option<PathBuf>`, todos `#[serde(default)]`; `database` continua igual. `ConnectionConfig.transactions: TxDefault` (`#[serde(default)]`). `impl ConnectionConfig { pub fn initial_tx_mode(&self) -> TxMode }`: Auto/Manual explícitos valem como estão; Default → Manual se `production`, senão Auto.
  - `Settings.connect_timeout: Duration` (`connect_timeout_secs`, padrão 10, mínimo 1, máximo 120; valor inválido → padrão + aviso, como os outros).
  - `secrets::Secret`: `pub fn new(String) -> Secret`, `pub fn expose(&self) -> &str`. `Debug` e `Display` imprimem `***`; `Zeroize` ao descartar; `Clone` só por `expose` + `new` explícitos (sem `derive(Clone)`).
  - `pub trait SecretStore: Send + Sync { fn get(&self, conn_id: &str) -> Result<Option<Secret>, SecretError>; fn set(&self, conn_id: &str, s: &Secret) -> Result<(), SecretError>; fn delete(&self, conn_id: &str) -> Result<(), SecretError>; }` (bloqueante; só chamado em `spawn_blocking`).
  - `MemorySecretStore` (para testes e como camada de memória) e `KeyringStore` (serviço `databasetui`, usuário = id da conexão; backends do Tech Stack por `cfg(target_os)`; nos outros SOs, sempre `Unavailable`).
  - `#[derive(Clone)] pub struct Secrets` (handle `Arc`): `pub fn new(keyring: Arc<dyn SecretStore>) -> Secrets`, `pub async fn lookup(&self, conn_id: &str) -> Result<Option<Secret>, SecretError>` (memória → keyring com timeout de 5 s; uma resposta do keyring fica guardada na memória), `pub fn remember(&self, conn_id: &str, s: Secret)` (só memória, síncrono), `pub async fn store(&self, conn_id: &str, s: Secret) -> Result<(), SecretError>` (memória + keyring), `pub async fn forget(&self, conn_id: &str)` (memória + keyring, erros ignorados), `pub fn keyring_unavailable(&self) -> bool`. Depois do primeiro `Unavailable` ou timeout, o keyring não é mais consultado até o fim do processo.
  - `enum SecretError { Unavailable(String), Timeout, Backend(String) }`.

- [ ] **Step 1: Escrever os testes**
  - `connections::old_network_toml_reads_with_defaults`: o TOML de `toml_is_flat_and_round_trips` (sem os campos novos) → `password == Keyring`, `tls == Prefer`, `transactions == Default`.
  - `connections::network_fields_round_trip`: `tls = "verify-full"`, `password = "ask"`, `tls_ca = "/x/ca.pem"`, `transactions = "manual"` → ida e volta iguais; o texto gravado não contém `secret`, `password = "` só com o modo.
  - `connections::initial_tx_mode_rules`: produção + Default → Manual; não produção + Default → Auto; produção + Auto → Auto.
  - `secrets::secret_never_prints`: `format!("{:?} {}", s, s)` não contém o texto da senha.
  - `secrets::lookup_order_and_cache`: keyring falso com `a → "k"`; `remember("b", "m")`; `lookup("a")` → `"k"` e o falso conta 1 chamada; `lookup("a")` de novo → 1 chamada; `lookup("b")` → `"m"` sem chamar o keyring.
  - `secrets::keyring_timeout_falls_back`: keyring falso que dorme 6 s → `lookup` devolve `Err(Timeout)` em ~5 s (tokio `start_paused`); depois disso, `keyring_unavailable()` e `lookup` de outra conexão volta `Ok(None)` sem chamar o falso.
  - `settings::connect_timeout_bounds`: `0` e `999` → padrão + aviso; `30` → 30 s.
- [ ] **Step 2: Rodar** `cargo test connections secrets settings` → FAIL.
- [ ] **Step 3: Implementar** (incluindo as dependências do Tech Stack; o formulário só muda na Task 10).
- [ ] **Step 4: Rodar** `cargo test && cargo deny check` → PASS.
- [ ] **Step 5: Commit e push** `feat(config): network connection fields and the secrets store`.

---

### Task 3: API de driver nova e SQLite sobre ela

**Files:**
- Modify: `src/db/mod.rs`, `src/db/types.rs`, `src/db/sqlite.rs`, `src/db/worker.rs` (só o mecânico), `src/export/job.rs` (só o mecânico), `src/i18n.rs`
- Test: `src/db/sqlite.rs`, `tests/sqlite_driver.rs`

**Interfaces:**
- Produces:
  - `pub struct ConnectTarget { pub config: ConnectionConfig, pub database: Option<String>, pub password: Option<Secret>, pub timeout: Duration }`. `Driver::connect(&self, t: &ConnectTarget)` substitui `connect(&ConnectionConfig)`.
  - `pub async fn open_session(cfg: &ConnectionConfig, database: Option<&str>, secrets: &Secrets, timeout: Duration) -> Result<Box<dyn Session>, DbError>` em `db`: resolve a senha conforme `PasswordMode` (Keyring/Ask → `secrets.lookup`; sem senha → `Err(PasswordRequired)`; None → sem senha) e conecta com `tokio::time::timeout` → `Err(Timeout)`. Worker e exportação passam a usar só ela.
  - `DbError` ganha `PasswordRequired`, `AuthFailed(String)`, `Timeout`, `ConnectionLost(String)`, cada um com `localized()` (`Senha necessária`, `Autenticação falhou: {msg}`, `Tempo esgotado ao conectar`, `Conexão perdida: {msg}`). `Query.position` passa a ser **offset em bytes no statement**.
  - `ServerVersion { product: Product, version: String, numeric: Option<(u32, u32, u32)> }` com `enum Product { Sqlite, Postgres, Mysql, Mariadb }`, `pub fn below_minimum(&self) -> bool` (PG < 13, MySQL < 8.0, MariaDB < 10.6, SQLite nunca).
  - `TxState` e `TxMode` (Decisão 2) em `db::types`.
  - `CancelHandle` vira assíncrono: `pub fn new(f: impl Fn() -> BoxFuture<'static, Result<(), DbError>> + Send + Sync + 'static)`, `pub async fn cancel(&self) -> Result<(), DbError>`, `CancelHandle::noop()`. SQLite: interrupção imediata (o worker continua reenviando a cada 50 ms só para o SQLite, via `Session::cancel_retry() -> Option<Duration>`: `Some(50 ms)` no SQLite, `None` nos de rede).
  - Métodos novos em `Session`:
    - `fn tx_state(&self) -> TxState`;
    - `async fn set_tx_mode(&mut self, m: TxMode) -> Result<(), DbError>`;
    - `async fn commit(&mut self) -> Result<(), DbError>`;
    - `async fn rollback(&mut self) -> Result<(), DbError>`;
    - `async fn use_database(&mut self, db: &str) -> Result<(), DbError>` (padrão: `Unsupported`);
    - `fn current_database(&self) -> Option<&str>`;
    - `fn sync_after(&self) -> bool` (padrão `false`), mais `async fn sync_state(&mut self) -> Result<SyncedState, DbError>`, com `SyncedState { tx: Option<TxState>, mode: Option<TxMode>, database: Option<String> }` (usado no MySQL, Task 9);
    - `fn release_policy(&self) -> Release` (padrão `Release::CancelThenDrain`), com `enum Release { CancelThenDrain, DrainOnly }`; o Postgres com transação aberta devolve `DrainOnly`.
  - SQLite: `tx_state` lido com `sqlite3_get_autocommit` no handle bruto depois de cada `execute`/`commit`/`rollback` (`Idle`/`Open`); modo manual: o próprio `execute` envia `BEGIN` antes do statement quando o modo é Manual, o estado é `Idle` e o statement não é de controle de transação (a regra fica no driver, não no worker); `Query.position` vem de `sqlite3_error_offset` (melhor esforço, convertido para byte do statement).

- [ ] **Step 1: Escrever os testes**
  - `sqlite_driver::tx_state_follows_begin_commit`: `BEGIN` → `Open`; `COMMIT` → `Idle`; `set_tx_mode(Manual)`, `INSERT` → `Open`; `rollback()` → `Idle` e a linha não está lá.
  - `sqlite_driver::syntax_error_has_byte_position`: `select ação from` → `Query { position: Some(p) }`, com `p` apontando para o fim do texto ou para o token errado (byte, não char).
  - `sqlite_driver::open_session_password_modes_ignored`: SQLite conecta por `open_session` com `Secrets` vazio.
  - `db::server_version_minimums`: PG 12.9 → `below_minimum`; 13.0 → não; MySQL 5.7.44 → sim; MariaDB 10.5 → sim; 10.6.1 → não.
  - `db::open_session_timeout`: driver falso que nunca conecta → `Err(Timeout)` em `timeout` (tokio pausado).
- [ ] **Step 2: Rodar** `cargo test --test sqlite_driver && cargo test db::` → FAIL.
- [ ] **Step 3: Implementar.** O worker e a exportação mudam só o necessário para compilar (`open_session` com `Secrets` vindo do chamador; o `App` cria um `Secrets` com `KeyringStore` em `main` e com `MemorySecretStore` nos testes; `App::new` passa a recebê-lo).
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `refactor(db): connect targets, async cancel handles, transaction and version API`.

---

### Task 4: Pendências do driver SQLite

**Files:**
- Modify: `src/db/sqlite.rs`, `src/db/worker.rs`
- Test: `tests/sqlite_driver.rs`, `tests/worker.rs`

**Interfaces:**
- Produces (design §6.11):
  - Re-preparar um resultado vazio (para ler as colunas) devolve o erro real em vez de engolir.
  - `describe_table` usa `pragma_table_xinfo` e inclui colunas ocultas/geradas (`ColumnInfo.generated: bool`, novo, padrão `false` nos outros drivers).
  - `list_schemas` devolve `main` mais os bancos anexados (`pragma_database_list`, sem `temp` vazio); `list_tables`/`describe_table`/`foreign_keys` respeitam `schema` (`"{schema}".sqlite_master`, `pragma_table_xinfo(?1, ?2)`).
  - Sink fechado pelo receptor no meio da entrega → `DbError::Query` com a mensagem real, se houver; senão o resultado do driver; `Cancelled` só quando o usuário cancelou.
  - `INSERT … RETURNING` cancelado durante a entrega e já gravado → `Done` com o `rows_affected` conhecido (o worker sabe que foi escrita: `classify` ≠ Select; o driver informa se o statement terminou).

- [ ] **Step 1: Escrever os testes**
  - `sqlite_driver::empty_result_reprepare_reports_error`: `select * from tabela_que_some where 0` depois de `drop table` noutra conexão → `Err(Query)`, não `Ok` com zero colunas.
  - `sqlite_driver::generated_columns_listed`: `create table g(a int, b int generated always as (a*2))` → `describe_table` lista `b` com `generated`.
  - `sqlite_driver::attached_schema_is_listed_and_used`: `attach '<tmp>/o.db' as other`, tabela `other.t` → `list_schemas` contém `other`; `list_tables("other")` → `[t]`; `describe_table("other", "t")` funciona.
  - `worker::cancelled_returning_write_reports_done`: `insert into n select … returning *` com 1200 linhas, `Cancel` depois do primeiro `Rows` → `Done` (e a contagem na tabela confirma a gravação), não `Failed(Cancelled)`.
- [ ] **Step 2: Rodar** os testes → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `fix(sqlite): attached schemas, generated columns and honest cancel outcomes`.

---

### Task 5: Worker — cancelar com espera, liberar sessão, transações e vigia de pânico

**Files:**
- Modify: `src/db/worker.rs`, `src/app/exec.rs` (só para compilar os eventos novos), `src/i18n.rs`
- Create: `src/db/tx.rs`
- Test: `src/db/tx.rs`, `tests/worker.rs`

**Interfaces:**
- Consumes: `Session` da Task 3, `sql::safety` da Task 1.
- Produces:
  - `db::tx::Tracker`: `pub fn new(engine: Product, mode: TxMode) -> Tracker`, `pub fn before(&self, sql: &str) -> Before` com `enum Before { Run, BeginFirst, Refuse }` (Manual + Idle + statement comum → `BeginFirst` no Postgres; `runs_outside_transaction` com `Open`/`Failed` → `Refuse`, e com `Idle` → `Run` sem `BEGIN`), `pub fn after(&mut self, sql: &str, ok: bool, lost: bool) -> TxState`, `pub fn set_mode(&mut self, m: TxMode)`, `pub fn needs_sync(&self, sql: &str) -> bool` (MySQL/MariaDB: `CALL`, `SET` contendo `autocommit`, `USE`), `pub fn state(&self) -> TxState` e `pub fn apply_sync(&mut self, s: &SyncedState)`. Regras: design §6.7 e Task 1 (`implicit_commit`).
  - `SessionCommand` ganha `Commit`, `Rollback`, `SetTxMode(TxMode)`, `UseDatabase(String)` e `ConfirmAbortTx` (o `F9` confirmado durante um dreno); `Execute` passa a recusar statement por statement com `Failed { error: DbError::Refused(Msg) }` quando o `Tracker` diz `Refuse` (`DbError::Refused`, novo; texto `tr(Msg::TxBlocksStatement)`, `Este comando não roda dentro de uma transação: faça commit ou rollback antes`).
  - `SessionEvent` ganha:
    - `TxState { state: TxState, mode: TxMode }`, emitido só quando muda e uma vez depois de `Connected`;
    - `TxDone { op: TxOp, result: Result<(), DbError> }`, com `enum TxOp { Commit, Rollback, SetMode, UseDatabase }`;
    - `Draining { run_id }`;
    - `Disconnected { error: DbError, tx_lost: bool }`;
    - `WorkerDied { message: String }`;
    - `DatabaseChanged { database: Option<String> }`.
  - `Connected` ganha `database: Option<String>` (a database efetiva).
  - Cancelamento: o worker chama `cancel().await` com timeout de 5 s e **não começa** outro statement nem comando antes disso. Se der timeout, fecha a sessão e emite `Disconnected { error: Timeout, tx_lost }`. Para o SQLite, o reenvio a cada 50 ms continua (`cancel_retry`).
  - **Liberar a sessão** com resultado pendente (`Execute` novo, `Commit`, `Rollback`, `UseDatabase`, `SetTxMode`, corte R16 de SELECT não final):
    - `release_policy() == CancelThenDrain` ou o comando é `Rollback` → cancelar com espera e drenar;
    - `DrainOnly` → emitir `Draining` e drenar sem cancelar. Um `Cancel` durante o dreno não cancela; o worker emite `Draining` de novo e espera `ConfirmAbortTx` (a UI pergunta) para cancelar.
    - Commit/Rollback/UseDatabase/SetTxMode recebidos durante um run ficam enfileirados como o metadado e rodam depois da liberação, **sem** esperar `FetchMore`.
  - Erro classificado como `ConnectionLost` em qualquer operação → `Disconnected` e fim do worker.
  - `spawn_session(rt, id, spec: SessionSpec, events) -> SessionHandle`, com `SessionSpec { config, database: Option<String>, secrets: Secrets, timeout: Duration, mode: TxMode }`. O worker roda dentro de um `tokio::spawn` cujo `JoinHandle` é aguardado por uma segunda task; `JoinError::is_panic` → `WorkerDied { message }` (a mensagem do pânico, se for `&str`/`String`).

- [ ] **Step 1: Escrever os testes**
  - `tx::tracker_table` (tabela engine × modo × sequência de statements/ok → estado final): PG auto `BEGIN; insert; COMMIT` → `Idle`; PG auto `BEGIN; erro` → `Failed`, `ROLLBACK` → `Idle`; PG manual `insert` → `before == BeginFirst`, depois `Open`; PG manual `vacuum` com `Idle` → `Run` e continua `Idle`; com `Open` → `Refuse`; MySQL manual `select 1` → `Open`; MySQL manual `select 1; create table x(a int)` → `Open` (reabre no manual; `Idle` no auto); MySQL auto `START TRANSACTION; CALL p()` → `Unknown`; `ROLLBACK TO SAVEPOINT s` não fecha; `after(.., lost = true)` → `Idle`.
  - `worker::cancel_is_awaited_before_next_statement`: sessão falsa cujo `cancel` demora 200 ms e registra a hora; `Execute [long, "select 1"]` + `Cancel` → o `Started` do 2º statement nunca acontece (o run termina), e um `Execute` novo só emite `Started` depois da hora registrada.
  - `worker::hung_cancel_closes_connection`: `cancel` que nunca termina → `Disconnected { error: Timeout, .. }` em ~5 s (tokio pausado).
  - `worker::commit_with_pending_page_drains`: sessão falsa com `release_policy() == DrainOnly` e um resultado de 1200 linhas; página pendente, `Commit` → `Draining`, depois `TxDone { Commit, Ok }`, e o falso registra que `commit` rodou e `cancel` **não**.
  - `worker::rollback_with_pending_page_cancels`: mesmo cenário com `Rollback` → o falso registra `cancel` e depois `rollback`.
  - `worker::refused_statement_fails_without_running`: falso com `Tracker` PG em `Open` e `Execute ["vacuum"]` → `Failed { error: Refused(_) }` e o falso não viu o SQL.
  - `worker::panic_reports_worker_died`: sessão falsa que entra em pânico em `execute` → `WorkerDied { message }` contendo o texto do pânico.
  - `worker::connection_lost_reports_disconnected`: `execute` → `Err(ConnectionLost)` com `TxState` `Open` → `Disconnected { tx_lost: true }`.
- [ ] **Step 2: Rodar** `cargo test db::tx && cargo test --test worker` → FAIL.
- [ ] **Step 3: Implementar.** As sessões falsas ficam em `tests/common/fake_session.rs` (implementam `Session` com roteiro configurável), e `spawn_session_with(rt, id, open: impl FnOnce() -> BoxFuture<Result<Box<dyn Session>, DbError>>, mode, events)` é a forma usada pelos testes (`#[doc(hidden)] pub`).
- [ ] **Step 4: Rodar** `cargo test` → PASS (os testes atuais de `tests/worker.rs` continuam iguais, exceto a chamada de `spawn_session`).
- [ ] **Step 5: Commit e push** `feat(worker): awaited cancels, session release rules, transaction commands and panic watch`.

---

### Task 6: Infraestrutura de integração e driver PostgreSQL (conexão e execução)

**Files:**
- Create: `compose.yaml`, `scripts/it.sh`, `src/db/net.rs`, `src/db/postgres.rs`, `tests/common/net.rs`, `tests/net_pg.rs`
- Modify: `src/db/mod.rs` (`driver_for`), `.github/workflows/ci.yml`, `CONTRIBUTING.md` (seção "Integration tests")
- Test: `src/db/net.rs`, `tests/net_pg.rs`

**Interfaces:**
- Produces:
  - `compose.yaml`: serviços `pg13` (`postgres:13`, porta host 54313), `pg18` (`postgres:18`, 54318), `mysql80` (`mysql:8.0`, 33080), `mysql84` (`mysql:8.4`, 33084), `mariadb106` (`mariadb:10.6`, 33106) e `mariadb114` (`mariadb:11.4`, 33114), todos com healthcheck. Usuário `dbtui`, senha `p@ss:w/ord ção"'\`, database `dbtui`, e um segundo database `other` no Postgres. Postgres com TLS ligado (certificado autoassinado; usar o snakeoil da imagem Debian ou um gerado por `scripts/it.sh`, conferindo que `require` conecta).
  - `scripts/it.sh [serviços…]`: `docker compose up -d --wait`, depois `DBTUI_IT=1 cargo test --test 'net_*' -- --test-threads=4` e `docker compose down` só com `--down`. Sai com o código do `cargo test`.
  - `tests/common/net.rs`: `pub struct Target { pub name: &'static str, pub kind: DriverKind, pub port: u16 }`, `pub const PG: [Target; 2]`, `pub const MY: [Target; 4]` (MySQL e MariaDB), `pub fn enabled() -> bool` (lê `DBTUI_IT` e imprime o aviso de skip), `pub fn config(t: &Target) -> ConnectionConfig` e `pub fn secrets() -> Secrets` (memória com a senha da compose).
  - Job `integration` na CI (ubuntu, PR e `main`, timeout 30 min) rodando `scripts/it.sh`.
  - `db::net`:
    - `pub fn text_value(kind: TextType, s: &str) -> Value`, com `enum TextType { Int, UInt, Float, Decimal, Bool, Bytes, Json, Uuid, Date, Time, Timestamp, Text, Other }` e as regras do design §6.1 (o que não converte vira `Other(s)`; `Bytes` aceita `\x…` hex do Postgres e bytes crus do MySQL);
    - `pub fn redact(msg: &str, secret: Option<&Secret>) -> String`;
    - `pub fn is_connection_lost(e: &sqlx::Error) -> bool` (E/S, `PoolClosed`, protocolo; Postgres SQLSTATE `57P01`/`57P02`/`57P03`/`08*`);
    - `pub async fn with_side_connection<F>(target: &ConnectTarget, f: F) -> Result<(), DbError>` (conecta com timeout de 5 s e roda uma ação).
  - `db::postgres::PostgresDriver`/`PgSession`:
    - `PgConnectOptions::new_without_pgpass()`, campos explícitos, `application_name = "dbtui"`, `TlsMode` → `PgSslMode` (Disable/Prefer/Require/VerifyCa/VerifyFull) e `tls_ca` → `ssl_root_cert`;
    - pid em `pg_backend_pid()` no connect e versão em `server_version_num`;
    - `execute` com `raw_sql(..).fetch_many` sobre um único statement; colunas pelo OID (`TypeInfo::name()`); valores por `PgValueRef::as_str` → `text_value`; `rows_affected` só para Insert/Update/Delete (pelo `classify`);
    - erros: `PgDatabaseError::position()` `Original(n)` → byte do statement (char `n-1` → byte), `Internal` → `None`; auth (SQLSTATE `28P01`/`28000`) → `AuthFailed`; perda → `ConnectionLost`; mensagens passam por `redact`;
    - `cancel_handle` → `with_side_connection` + `SELECT pg_cancel_backend($1)`;
    - `release_policy`: `DrainOnly` se o `Tracker` está `Open`/`Failed`, senão `CancelThenDrain`. O `Tracker` vive na sessão e o `execute` aplica `Before`/`after`.

- [ ] **Step 1: Escrever os testes**
  - `net::text_value_table`: `("Int", "42")` → `Int(42)`; `("Int", "99999999999999999999")` → `Decimal`; `("UInt", "18446744073709551615")` → `Decimal`; `("Float", "NaN")` → `Float(NaN)` (comparado por `is_nan`); `("Bool", "t")` → `Bool(true)`; `("Bytes", "\\x00ff")` → `Bytes([0, 255])`; `("Date", "infinity")` → `Date("infinity")`; `("Int", "abc")` → `Other("abc")`.
  - `net::redact_removes_secret`: `redact("bad p@ss:w/ord ção\"'\\ here", Some(&s))` não contém a senha.
  - `net_pg::connects_and_reports_version` (para cada alvo de `PG`): `Connected` com `Product::Postgres` e `numeric.0 == 13` ou `18`; `!below_minimum()`.
  - `net_pg::tls_require_connects`: `tls = Require` → conecta.
  - `net_pg::wrong_password_is_auth_failed`: senha `wrong-pw` → `AuthFailed`, com a mensagem do servidor e sem `wrong-pw`.
  - `net_pg::types_round_trip`: `select 1::int, 2::bigint, 1.5::float8, 12.30::numeric, true, 'a'::text, '\x00ff'::bytea, '{"a":1}'::jsonb, gen_random_uuid(), date '2024-01-02', time '10:00', timestamptz '2024-01-02 10:00+00', null` → as variantes certas (`Int`, `Int`, `Float`, `Decimal("12.30")`, `Bool`, `Text`, `Bytes`, `Json`, `Uuid`, `Date`, `Time`, `Timestamp`, `Null`).
  - `net_pg::odd_values` (Review Focus 3): `numeric` com 1000 dígitos → `Decimal` com os 1000 dígitos; `'NaN'::float8` e `'infinity'::date` → texto; `array[1,2]`, `'(1,2)'::point`, um enum criado no teste → `Other("{1,2}")` etc.; `select;` → zero colunas sem erro.
  - `net_pg::paging_and_cancel`: `generate_series(1, 1200)` → 500 + `FetchMore` + 500 + 200 com `complete`; `select pg_sleep(30)` + `Cancel` → `Failed(Cancelled)` em menos de 3 s, e o próximo `select 1` funciona.
  - `net_pg::discard_pending_page_is_fast`: `generate_series(1, 5000000)`, uma página, e depois `Execute ["select 1"]` → o `Done` do `select 1` chega em menos de 3 s (o cancelamento evita drenar 5 milhões de linhas).
  - `net_pg::error_position_after_multibyte` (Review Focus 5): `select 'ação', from x` → `position` = byte da `,` + 1 dentro do statement (verificado com `sql[..p]`).
  - `net_pg::server_restart_reports_disconnected` (Review Focus 1): `select pg_sleep(30)` numa sessão; outra conexão roda `pg_terminate_backend(pid)` → `Disconnected` em menos de 3 s.
- [ ] **Step 2: Rodar** `cargo test db::net && scripts/it.sh pg13 pg18` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test && scripts/it.sh pg13 pg18` → PASS.
- [ ] **Step 5: Commit e push** `feat(db): postgres driver and the docker integration matrix`.

---

### Task 7: PostgreSQL — metadados, databases e transações

**Files:**
- Modify: `src/db/postgres.rs`
- Test: `tests/net_pg.rs`

**Interfaces:**
- Produces:
  - `list_databases`: `pg_database` sem templates e sem `datallowconn = false`, em ordem de nome.
  - `list_schemas`: os de `pg_namespace` sem `pg_*` e sem `information_schema`.
  - `list_tables`: `relkind` `r`, `p`, `f` → `Table`; `v`, `m` → `View`.
  - `describe_table`: colunas com `format_type`, nulidade e PK, mais `generated` (`attgenerated <> ''`); índices pelas colunas de `pg_index`; FKs com colunas ordenadas por `conkey`/`confkey`.
  - `foreign_keys(schema)`.
  - Tudo com queries preparadas e parâmetros.
  - `set_tx_mode`, `commit` e `rollback` (`COMMIT` em `Failed` → o driver devolve `Ok` e o worker emite um aviso `tr(Msg::TxFailedRolledBack)` (`A transação tinha falhado: o COMMIT desfez tudo`) via `TxDone { result: Ok }` + `TxState Idle`; o aviso é exibido pela UI na Task 14).
  - `current_database` lido no connect.

- [ ] **Step 1: Escrever os testes** (para cada alvo de `PG`)
  - `net_pg::metadata_lists`: com `create schema s; create table s.p(id int primary key); create table s.c(id int, p_id int references s.p(id), g int generated always as (id*2) stored); create index ci on s.c(p_id); create view s.v as select 1` → `list_databases` contém `dbtui` e `other` e não contém `template0`; `list_schemas` contém `s` e não contém `pg_catalog`; `list_tables("s")` = `c`, `p`, `v` (com `View`); `describe_table("s","c")` com `g` gerada, índice `ci` e FK `p_id → s.p(id)`.
  - `net_pg::manual_mode_commit_and_rollback`: `set_tx_mode(Manual)`, `insert` → `TxState Open`; `Rollback` → `Idle` e a linha some; `insert`, `Commit` → a linha fica (verificado noutra conexão).
  - `net_pg::failed_transaction_state`: `BEGIN; select 1/0` → `TxState Failed`; `Commit` → `TxDone Ok` + `Idle`; nada gravado.
  - `net_pg::manual_mode_vacuum`: modo manual, `Idle`, `vacuum` → sucesso e `Idle`; depois `insert` (`Open`) e `vacuum` → `Failed { Refused }`, ainda `Open`.
  - `net_pg::manual_mode_pending_page_commit` (Review Focus 4): manual, `insert`, `select generate_series(1, 2000)` (página pendente), `Commit` → `Draining`, `TxDone Commit Ok`, e o `insert` gravado.
  - `net_pg::second_database_session`: `open_session(.., Some("other"), ..)` → `current_database() == Some("other")`.
- [ ] **Step 2: Rodar** `scripts/it.sh pg13 pg18` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test && scripts/it.sh pg13 pg18` → PASS.
- [ ] **Step 5: Commit e push** `feat(postgres): catalog metadata, databases and transactions`.

---

### Task 8: Driver MySQL/MariaDB (conexão e execução)

**Files:**
- Create: `src/db/mysql.rs`, `tests/net_mysql.rs`
- Modify: `src/db/mod.rs`, `src/i18n.rs`
- Test: `tests/net_mysql.rs`, `src/db/mysql.rs`

**Interfaces:**
- Consumes: `db::net` (Task 6).
- Produces:
  - `MySqlDriver` atende `DriverKind::Mysql` e `Mariadb`. `MySqlConnectOptions` com `pipes_as_concat(false)`, `no_engine_substitution(false)`, `timezone(None)` e charset `utf8mb4`; `TlsMode` → `MySqlSslMode` (Disable → Disabled, Prefer → Preferred, Require → Required, VerifyCa → VerifyCa, VerifyFull → VerifyIdentity); `tls_ca` → `ssl_ca`.
  - Produto pela string de versão (`…-MariaDB…` → `Mariadb`). Divergência com o `kind` escolhido → `Connected` segue o servidor, e o app avisa (`trf(Msg::KindMismatch, chosen, server)`: `Conexão marcada como {chosen}, mas o servidor é {server}`; exibido na Task 13).
  - Id da conexão em `CONNECTION_ID()`; cancelamento por `with_side_connection` + `KILL QUERY {id}` (o id é `u64`, formatado direto); `release_policy` sempre `CancelThenDrain`.
  - Tipos por `TypeInfo::name()`: `TINYINT`…`BIGINT` → `Int` (`… UNSIGNED` → `UInt`), `DECIMAL` → `Decimal`, `FLOAT`/`DOUBLE` → `Float`, `BLOB`/`BINARY`/`VARBINARY` (e `TEXT` com collation `binary`) → `Bytes`, `JSON` → `Json`, `DATE`/`TIME`/`DATETIME`/`TIMESTAMP`/`YEAR` → `Date`/`Time`/`Timestamp`/`Int`, `BIT`/`GEOMETRY`/outros → `Other` (hex para `BIT`), o resto → `Text`.
  - **Vários result sets** (`CALL`): só o primeiro vai para a grade. Os outros são lidos e descartados, e o `ExecSummary` ganha `extra_results: usize` (o app mostra `trf(Msg::ExtraResultsDropped, n)`, `O procedimento devolveu mais {n} resultados, não exibidos`, na Task 13).
  - Erros: posição por `at line N` (regex `at line (\d+)$`) → byte do início da linha N do statement; códigos 1045 → `AuthFailed`; 2006/2013/E/S → `ConnectionLost`; 1317 (`Query execution was interrupted`) → `Cancelled`.

- [ ] **Step 1: Escrever os testes**
  - `mysql::error_line_to_byte`: `"select 1,\n  from x"` com `at line 2` → byte do início da linha 2.
  - `net_mysql::connects_and_detects_product` (cada alvo de `MY`): MySQL 8.0/8.4 → `Product::Mysql`; MariaDB 10.6/11.4 → `Product::Mariadb`; config `kind = mysql` apontando para MariaDB → `Connected` com `Mariadb`.
  - `net_mysql::server_defaults_kept`: `select 'a' || 'b'` → `Int(0)` (`||` é OR com o `sql_mode` padrão do servidor; nunca `"ab"`); `select @@session.time_zone` → igual a `@@global.time_zone`.
  - `net_mysql::types_round_trip`: `select 1, cast(18446744073709551615 as unsigned), 1.5e0, 12.30, x'00ff', json_object('a',1), date '2024-01-02', time '10:00:00', timestamp '2024-01-02 10:00:00', null` → `Int`, `Decimal`, `Float`, `Decimal("12.30")`, `Bytes`, `Json`, `Date`, `Time`, `Timestamp`, `Null`.
  - `net_mysql::odd_values_and_multi_results` (Review Focus 3): `create procedure two() begin select 1; select 2; end` e `call two()` → a grade com `1`, `extra_results == 1` (o `OK` final do `CALL` não conta), e a sessão continua usável (`select 3` → `3`).
  - `net_mysql::paging_and_cancel`: 1200 linhas com recursive CTE → paginação 500/500/200; `select sleep(30)` + `Cancel` → `Failed(Cancelled)` em menos de 3 s; `select 1` em seguida funciona.
  - `net_mysql::wrong_password_is_auth_failed`.
  - `net_mysql::tls_require_connects`.
- [ ] **Step 2: Rodar** `cargo test mysql:: && scripts/it.sh mysql80 mysql84 mariadb106 mariadb114` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test && scripts/it.sh` → PASS.
- [ ] **Step 5: Commit e push** `feat(db): mysql and mariadb driver`.

---

### Task 9: MySQL/MariaDB — metadados, transações e sincronização

**Files:**
- Modify: `src/db/mysql.rs`
- Test: `tests/net_mysql.rs`

**Interfaces:**
- Produces:
  - Metadados por `information_schema` (schemas sem `mysql`, `sys`, `performance_schema`, `information_schema`; tabelas `BASE TABLE` → `Table`, `VIEW`/`SYSTEM VIEW` → `View`; colunas com `COLUMN_TYPE`, nulidade, PK e `generated` (`EXTRA` contém `GENERATED`); índices por `STATISTICS`; FKs por `KEY_COLUMN_USAGE` + `REFERENTIAL_CONSTRAINTS`, colunas por `ORDINAL_POSITION`). `has_database_level() == false`; `list_databases` devolve os schemas também.
  - `set_tx_mode` → `SET autocommit = 0|1`; `commit`/`rollback`; `use_database(db)` → ``USE `db` `` (crase duplicada no nome); `current_database`.
  - `sync_after() == true` quando o `Tracker` pede (`needs_sync`); `sync_state` → `SELECT @@autocommit, DATABASE()` mais `@@in_transaction` só no MariaDB; no MySQL, `CALL` com estado incerto → `Unknown`. O worker (Task 5) chama `sync_state` depois do statement e emite `TxState`/`DatabaseChanged` quando mudar.

- [ ] **Step 1: Escrever os testes** (cada alvo de `MY`)
  - `net_mysql::metadata_lists`: tabelas `p`/`c` com FK, coluna gerada, índice e view → as mesmas checagens de `net_pg::metadata_lists`; `list_schemas` contém `dbtui` e não contém `mysql`.
  - `net_mysql::implicit_commit_ends_tx`: auto, `START TRANSACTION; insert; create table z(a int)` → `TxState Idle` e o `insert` gravado.
  - `net_mysql::manual_mode_select_opens`: `SetTxMode(Manual)`, `select 1` → `Open`; `Rollback` → `Idle`.
  - `net_mysql::user_set_autocommit_syncs_mode`: auto, `set autocommit = 0` → `TxState { mode: Manual, .. }`.
  - `net_mysql::use_changes_database`: `create database d2`, `use d2` → `DatabaseChanged { database: Some("d2") }`; `UseDatabase("dbtui")` → `TxDone UseDatabase Ok` e `current_database() == Some("dbtui")`.
  - `net_mysql::call_leaving_tx_open`: procedure com `start transaction; insert …` → MariaDB `Open`; MySQL `Unknown`.
- [ ] **Step 2: Rodar** `scripts/it.sh mysql80 mysql84 mariadb106 mariadb114` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test && scripts/it.sh` → PASS.
- [ ] **Step 5: Commit e push** `feat(mysql): information_schema metadata, transactions and server sync`.

---

### Task 10: Formulário de conexão de rede e Testar conexão

**Files:**
- Modify: `src/ui/modal.rs`, `src/app/dbpanel.rs`, `src/i18n.rs`
- Create: `src/app/connect.rs`
- Test: `src/ui/modal.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `ConnectionParams::Network` e os enums (Task 2), `open_session` (Task 3).
- Produces:
  - `FormField` ganha `Host`, `Port`, `User`, `Password`, `Database`, `PasswordMode`, `Tls`, `TlsCa` e `Transactions`. A ordem visível depende do tipo: SQLite = Nome, Tipo, Caminho, Produção, Transações; rede = Nome, Tipo, Host, Porta, Usuário, Senha, Modo da senha, Database, TLS, CA (só com `verify-*`), Produção, Transações. Tipo, modos, TLS e Transações alternam com `←`/`→`/`Espaço`, como o Tipo hoje. Todos os 4 tipos ficam habilitados.
  - Ao mudar o tipo sem a porta editada à mão: 5432 (PG) ou 3306 (MySQL/MariaDB).
  - O campo Senha mostra `•` por char. Ao editar, vem vazio com a dica `tr(Msg::FormPasswordKeep)` (`deixe vazio para manter a senha salva`). `ConnectionFormState.password: Option<Secret>` nunca aparece em `Debug` (o `Secret` cuida disso).
  - `validate` (rede): nome, host e usuário obrigatórios (`Msg::FormHostRequired` `Informe o host`, `Msg::FormUserRequired` `Informe o usuário`); porta 1–65535 (`Msg::FormPortInvalid` `Porta inválida`); a CA é opcional. Devolve `(ConnectionConfig, Option<Secret>)`.
  - Salvar: grava o TOML. Com senha digitada e modo `Keyring` → `secrets.store` numa task; falha → aviso `tr(Msg::KeyringStoreFailed)` (`Não foi possível guardar a senha no keyring: ela fica só nesta sessão`) e `remember`. Modo `Ask` → só `remember`. Mudar o tipo de uma conexão existente ou passar para `None` → `secrets.forget`. Apagar a conexão → `secrets.forget`.
  - `Ctrl+T` no formulário: `ConnectionFormState.test: TestState` (`Idle`, `Running`, `Ok(String)` ou `Failed(String)`), mostrado numa linha abaixo dos campos (`Testando…`, `OK — {produto} {versão}`, o erro). Roda `open_session` com a senha digitada (ou a guardada) numa task (`App::test_connection`), e o resultado chega como `AppEvent::ConnectTest { form_id, result }`. Um `Esc` durante o teste aborta a task e mantém o formulário. Linha de ações do formulário: `Enter salvar · Ctrl+T testar · Esc cancelar`.

- [ ] **Step 1: Escrever os testes**
  - `modal::network_form_validates`: tipo Postgres sem host → `FormHostRequired`; porta `70000` → `FormPortInvalid`; completo → `ConnectionParams::Network` com os campos e `Some(secret)`.
  - `modal::kind_switch_sets_default_port`: SQLite → Postgres → porta `5432`; → MySQL → `3306`; porta digitada `6000` e troca de tipo → continua `6000`.
  - `modal::password_masked_in_render`: snapshot do formulário com senha `abc` → a tela contém `•••` e não contém `abc`.
  - `app_flow::save_network_connection_stores_secret`: preencher o formulário (Postgres, senha `s3`) e salvar → o `MemorySecretStore` do teste tem `s3` para o id novo, e `connections.toml` não contém `s3`.
  - `app_flow::test_connection_reports_failure_without_saving`: SQLite com caminho inexistente, `Ctrl+T` → em até 2 s a linha de teste mostra o erro, e `connections.toml` continua sem a conexão.
  - `app_flow::delete_connection_forgets_secret`.
- [ ] **Step 2: Rodar** `cargo test modal && cargo test --test app_flow network_connection test_connection delete_connection_forgets` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(ui): network connection form with password, TLS and test connection`.

---

### Task 11: Pedido de senha e reconexão da ação pendente

**Files:**
- Modify: `src/app/connect.rs`, `src/app/exec.rs`, `src/app/dbpanel.rs`, `src/ui/modal.rs`, `src/i18n.rs`
- Test: `tests/app_flow.rs`

**Interfaces:**
- Consumes: Decisões 4 e 5; `DbError::PasswordRequired`/`AuthFailed` (Task 3).
- Produces:
  - `ConnectFailed(PasswordRequired)` ou `ConnectFailed(AuthFailed(msg))` numa aba, num worker de metadados ou num teste de conexão → `Modal::Password { conn_id, conn_name, error: Option<String>, input: String }` e `App.pending_connect: Option<PendingConnect>`. Se o modal já estiver aberto para a mesma conexão, a nova ação pendente substitui a anterior.
  - `Enter`: `secrets.remember(conn, s)`; no modo Keyring e depois de um `AuthFailed`, também `secrets.store` em task; depois refaz a ação pendente (`Execute` → `App::execute` na aba guardada; `Metadata` → `request_metadata`; `Test` → reabre o formulário com o teste rodando; `Export`; `Databases`).
  - Erros de conexão comuns (`Timeout`, `Connect`) continuam indo para a barra de status e o Output (como hoje), sem modal.
  - Keyring indisponível pela primeira vez no processo → aviso único `tr(Msg::KeyringUnavailable)` (`Keyring indisponível: senhas serão pedidas e guardadas só nesta sessão`).

- [ ] **Step 1: Escrever os testes** (com um driver falso registrado para o teste: `db::testing::register_fake(kind, behaviour)`, `#[doc(hidden)]`, que exige a senha `ok`)
  - `app_flow::missing_password_prompts_then_runs`: conexão falsa com modo Keyring e sem segredo; `F5` → `Modal::Password`; digitar `ok`, `Enter` → o run acontece (`Done` chega) e o modal fecha.
  - `app_flow::wrong_password_reprompts` (Review Focus 2): digitar `no`, `Enter` → o modal volta com `error` preenchido; `ok` → roda.
  - `app_flow::password_never_rendered` (Review Focus 2): com o modal aberto e `ok` digitado, `screen()` contém `••` e não contém `ok`.
  - `app_flow::escape_password_drops_action`: `Esc` → sem run e status `tr(Msg::ConnectAborted)`.
  - `app_flow::tree_expand_prompts_password`: expandir a conexão na árvore → modal; senha → os schemas aparecem.
- [ ] **Step 2: Rodar** `cargo test --test app_flow password` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(app): password prompt and retry of the action that needed the connection`.

---

### Task 12: Databases na árvore e metadados por (conexão, database)

**Files:**
- Modify: `src/metadata.rs`, `src/ui/db_tree.rs`, `src/app/dbpanel.rs`, `src/db/worker.rs` (só `MetadataRequest` se preciso)
- Test: `src/metadata.rs`, `src/ui/db_tree.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `pub struct MetaKey { pub conn: String, pub database: Option<String> }` (`Hash`, `Eq`). `MetadataCache::apply(&MetaKey, MetadataResponse)`, os getters recebem `&MetaKey`, `clear_conn(conn)` e `clear(&MetaKey)`. `databases(conn)` continua por conexão (`MetaKey { database: None }`).
  - `NodeKey` ganha `Database { conn, database }`, e `Schema`/`Table`/`Folder` ganham `database: Option<String>`.
  - Árvore do Postgres: `conexão → databases` (expandir a conexão pede `Databases` ao worker da database padrão; a database padrão aparece primeiro, com `*`) → `schemas`… As outras engines continuam `conexão → schemas`.
  - `App.meta: HashMap<MetaKey, SessionHandle>`. Expandir uma database abre o worker daquela `(conn, Some(db))` sob demanda (`SessionSpec.database`). `Reload` na conexão fecha todos os workers dela; numa database, só aquele.
  - `DbTreeAction::Request { key: MetaKey, request }`.

- [ ] **Step 1: Escrever os testes**
  - `metadata::cache_keyed_by_database`: tabelas para `(c, Some(a))` e `(c, Some(b))` → independentes; `clear_conn(c)` limpa as duas.
  - `db_tree::postgres_shows_database_level`: conexão PG com `Databases(["app","other"])` no cache → linhas `conn`, `app *`, `other`; expandir `other` → `Request { key: (conn, Some("other")), request: Schemas }`.
  - `db_tree::sqlite_tree_unchanged`: os snapshots atuais da árvore SQLite continuam iguais.
  - `app_flow::reload_database_closes_only_its_worker` (com o driver falso da Task 11 em modo PG): expandir `app` e `other`, `Reload` em `other` → o worker de `app` continua (mesmo `SessionId`).
- [ ] **Step 2: Rodar** `cargo test metadata db_tree && cargo test --test app_flow reload_database` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(tree): postgres databases and metadata keyed by connection and database`.

---

### Task 13: Conexão + database por aba e eventos de sessão na UI

**Files:**
- Modify: `src/app/tabs.rs`, `src/app/dbpanel.rs`, `src/app/exec.rs`, `src/app/connect.rs`, `src/ui/modal.rs`, `src/ui/tabs_bar.rs`, `src/app/draw.rs`, `src/session.rs`, `src/config/file_connections.rs`, `src/app/persist.rs`, `src/i18n.rs`
- Test: `src/ui/tabs_bar.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `EditorTab.database: Option<String>`, `EditorTab.tx: TxState`, `EditorTab.tx_mode: TxMode` e `EditorTab.draining: bool`. A sessão salva (`session.rs`, campo `database` com `#[serde(default)]`) e o `file-connections.toml` (`database`, que já existe) guardam e restauram a database da aba.
  - Seletor (`F6`): escolher uma conexão PG/MySQL/MariaDB abre o passo 2, `Modal::DatabasePicker { conn_id, items: Option<Vec<String>> /*None = carregando*/, selected }`, alimentado pelo cache ou por um pedido `Databases` (`PendingConnect::Databases`). `Enter` escolhe; `Esc` volta ao passo 1. SQLite pula o passo 2.
  - Trocar a database: Postgres fecha a sessão (a próxima execução abre na nova); MySQL/MariaDB enviam `UseDatabase` se houver sessão. Com `tx` ≠ `Idle`, passa pelo modal da Task 14 (`AfterTx::SwitchDatabase`).
  - `DatabaseChanged` → atualiza `tab.database` e o `file-connections.toml` do arquivo.
  - Rótulo e cabeçalho (Decisões 2 e 3): `TabLabel` ganha `database: Option<String>`, `tx: TxState`, `tx_mode: TxMode` e `production` (que já existe), com o `●`.
  - `Connected`: versão abaixo do mínimo → `trf(Msg::ServerTooOld, product, version, min)` (`{product} {version} é anterior à versão mínima suportada ({min}); alguns recursos podem falhar`), aviso uma vez por conexão por processo (`App.version_warned: HashSet<String>`); divergência de produto → `Msg::KindMismatch` (Task 8).
  - `Disconnected { error, tx_lost }` → a aba perde a sessão (`session = None`), `running = None`, a entrada do Output fica como erro, e o status mostra `error.localized()` mais, se `tx_lost`, `tr(Msg::TxLost)` (`A transação aberta foi desfeita pelo servidor`). A próxima execução reconecta.
  - `WorkerDied { message }` → igual, com `trf(Msg::WorkerDied, message)` (`Erro interno na sessão: {message}`).
  - `Done` com `extra_results > 0` → status `Msg::ExtraResultsDropped`.

- [ ] **Step 1: Escrever os testes**
  - `tabs_bar::label_shows_database_and_tx`: `[pg/app] q.sql` com `TX`; produção com `●` na cor de produção; `MANUAL` quando manual e `Idle`.
  - `app_flow::picker_two_steps_for_postgres` (driver falso PG): `F6`, `Enter` na conexão → `DatabasePicker` carregando e depois com `app`/`other`; escolher `other` → `tab.database == Some("other")` e o rótulo mostra `/other`; reiniciar o app (`restart`) → a aba volta com `other`.
  - `app_flow::disconnect_frees_tab` (Review Focus 1): o driver falso emite `ConnectionLost` no meio de um run → `running.is_none()`, status com `Msg::TxLost` quando havia transação, e um `F5` novo cria outra sessão (outro `SessionId`).
  - `app_flow::worker_panic_frees_tab`: o driver falso entra em pânico → `running.is_none()`, e o Output registra o erro.
  - `app_flow::old_server_warns_once`: o falso reporta PG 12 → o aviso aparece no primeiro `Connected` e não no segundo (outra aba, mesma conexão).
- [ ] **Step 2: Rodar** `cargo test tabs_bar && cargo test --test app_flow picker_two_steps disconnect_frees worker_panic old_server` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(app): connection and database per tab, version warnings and lost sessions`.

---

### Task 14: Transações na UI

**Files:**
- Create: `src/app/tx.rs`
- Modify: `src/app/keys.rs`, `src/app/tabs.rs`, `src/app/vim.rs` (`:q`/`:q!`), `src/app/mod.rs` (sair), `src/app/dbpanel.rs` (editar/apagar conexão em uso), `src/app/exec.rs` (`F9` durante o dreno), `src/ui/modal.rs`, `src/i18n.rs`, `README` só na Task 18
- Test: `tests/app_flow.rs`, `tests/vim_flow.rs`

**Interfaces:**
- Consumes: eventos da Task 5, Decisões 1, 2 e 8.
- Produces:
  - `Action::Commit` (`F7`, `Msg::KeyCommit` `Commit`), `Action::Rollback` (`F8`, `Msg::KeyRollback` `Rollback`) e `Action::ToggleTxMode` (só na paleta, `Msg::KeyToggleTxMode` `Alternar autocommit/manual`). Sem sessão ou com `Idle` → status `tr(Msg::NoTransaction)` (`Nenhuma transação aberta`).
  - Aba nova ou conexão trocada → `tx_mode = cfg.initial_tx_mode()`, enviado no `SessionSpec`.
  - `TxDone` com erro → status com o erro; `TxDone` de um Commit em `Failed` → `Msg::TxFailedRolledBack` (Task 7).
  - Fechar com `tx` ∈ {`Open`, `Failed`, `Unknown`} → `Modal::TxClose` (Decisão 8). Commit/Rollback esperam `TxDone` com timeout de 10 s (`App.tx_wait: Option<(u64 /*tab*/, AfterTx, Instant)>`, verificado a cada tick); sucesso → continua a ação; erro ou timeout → mantém a aba, status com o erro. Vale para `Ctrl+W`, `:q`, `:wq`/`:x`, `Ctrl+Q` (um modal por aba, em ordem), trocar conexão/database, editar ou apagar uma conexão usada por abas com TX e `ToggleTxMode` de Manual para Auto. `:q!` com TX → `Rollback` e fecha sem perguntar (se o rollback falhar, fecha mesmo assim: a conexão é encerrada e o servidor desfaz).
  - `Draining` → `tab.draining = true` (status `tr(Msg::Draining)`, `Descartando resultado…`). `F9` com `draining` → `Modal::Confirm` (`Cancelar agora aborta a transação aberta. Continuar?`) → `ConfirmAbortTx`.

- [ ] **Step 1: Escrever os testes** (SQLite real, salvo indicação)
  - `app_flow::manual_mode_commit_with_f7`: conexão SQLite com `transactions = "manual"`; `insert` + `F5` → rótulo com `TX`; `F7` → sem `TX`, e a linha gravada (verificado com outra conexão sqlx).
  - `app_flow::rollback_with_f8`: idem com `F8` → a linha não está lá.
  - `app_flow::close_tab_with_tx_asks`: `BEGIN; insert` em modo auto, `Ctrl+W` → `Modal::TxClose`; `R` → a aba fecha e a linha não existe.
  - `app_flow::quit_with_open_transactions` (Review Focus 4): três abas, duas com TX; `Ctrl+Q` → modal da 1ª com TX; `C` → modal da 2ª; `Esc` → o app **não** sai, a 2ª aba continua com TX, e a 1ª fez commit.
  - `app_flow::tx_close_commit_fails_keeps_tab` (Review Focus 1, driver falso): o commit devolve erro → a aba continua aberta e o status mostra o erro.
  - `vim_flow::force_quit_rolls_back`: vim, `BEGIN; insert`, `:q!` → a aba fecha sem modal e a linha não existe.
  - `app_flow::production_opens_manual`: conexão `production = true` → `tab.tx_mode == Manual` e o rótulo mostra `MANUAL`.
  - `app_flow::f9_while_draining_asks` (driver falso com `DrainOnly`): página pendente + `F7` → `draining`; `F9` → `Modal::Confirm`.
- [ ] **Step 2: Rodar** `cargo test --test app_flow manual_mode rollback_with close_tab_with quit_with tx_close production_opens f9_while && cargo test --test vim_flow force_quit` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(app): manual transactions, commit and rollback, and transaction-aware closing`.

---

### Task 15: Confirmação de comandos destrutivos em produção

**Files:**
- Modify: `src/app/tx.rs`, `src/app/exec.rs`, `src/ui/modal.rs`, `src/i18n.rs`
- Test: `tests/app_flow.rs`, `tests/vim_flow.rs`

**Interfaces:**
- Consumes: `sql::safety::destructive` (Task 1), Decisão 9.
- Produces: em `App::execute`, antes de enviar, se `cfg.production` e algum statement for destrutivo → `Modal::ConfirmDestructive`. O texto lista até 10 statements (os primeiros 60 chars de cada, com o motivo) e `… e mais {n}`. `Enter` → envia o run inteiro como estava; `Esc` → nada roda (status `tr(Msg::RunCancelledByUser)`, `Execução cancelada`). Vale para `F5`, `Ctrl+Enter`, `<leader>r`, seleção e visual.

- [ ] **Step 1: Escrever os testes**
  - `app_flow::production_delete_without_where_asks`: conexão SQLite com produção, `delete from customers;` + `F5` → modal com o motivo `tr(Msg::DestructiveDeleteNoWhere)`; `Esc` → a contagem de `customers` não muda; de novo + `Enter` → apagou.
  - `app_flow::production_safe_statement_runs`: `delete from customers where id = 1` → sem modal.
  - `app_flow::non_production_never_asks`: `drop table orders` numa conexão comum → sem modal.
  - `vim_flow::leader_r_asks_in_production`: vim, `<Space>r` sobre `truncate x` (SQLite não tem TRUNCATE: o modal aparece e, com `Enter`, o erro do banco vai para o Output).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(app): confirm destructive statements on production connections`.

---

### Task 16: Erro com posição e "ir para o erro"

**Files:**
- Modify: `src/app/tabs.rs` (`PendingStatement`), `src/app/exec.rs`, `src/output.rs`, `src/app/history.rs`, `src/ui/output_panel.rs`, `src/app/keys.rs`, `src/i18n.rs`
- Test: `src/app/exec.rs`, `src/output.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `statements_to_run` devolve `Vec<(String, usize /*offset em bytes no buffer*/)>` (seleção → offset do início da seleção mais o offset no trecho; CRLF: o buffer interno já é LF, e o offset é no buffer). `PendingStatement.offset: usize` e `PendingRun.buffer_version: u64`.
  - `NewEntry` e a tabela `history` ganham `stmt_offset`, `error_pos` (byte no statement) e `database` (Decisão 7).
  - `Failed` com `position` → status `trf(Msg::ErrorAt, line, col, msg)` (`Linha {line}, coluna {col}: {msg}`), com linha e coluna 1-based e coluna em chars, calculadas no buffer.
  - `Action::OutputGoToError` (`Enter` numa entrada de erro do Output, `Panel(Output)`, `Msg::KeyGoToError` `Ir para o erro`). O `Enter` de hoje (reabrir) passa para `o`, que também fica na ajuda. A ação ativa a aba da entrada (pela `tab_key`) e confere se o buffer, em `stmt_offset`, ainda começa com o SQL da entrada. Se começar, põe o cursor em `stmt_offset + error_pos` (ou no início do statement, sem posição). Senão, procura a primeira ocorrência do SQL no buffer; não achando, mostra `tr(Msg::ErrorStatementGone)` (`O statement não está mais no editor`). Uma aba que não existe mais → `tr(Msg::ErrorTabGone)` (`A aba desse erro foi fechada`).

- [ ] **Step 1: Escrever os testes**
  - `exec::error_cursor_maps_chars_to_bytes` (Review Focus 5): buffer `"-- c\nselect 'ação' frm x;"`, statement com offset 5 e `error_pos` igual ao byte de `frm` no statement → o cursor vai para a linha 1 e a coluna de `frm` em chars (14).
  - `exec::selection_offsets`: selecionar `select 2` no meio de `select 1; select 2;` → offset 10.
  - `output::history_columns_migrate`: um `history.sqlite` antigo (esquema do M3) abre e ganha as colunas novas; entradas antigas com `NULL`.
  - `app_flow::go_to_error_moves_cursor`: SQLite, `select 1;\nselect nope from customers;`, `F5` (executar tudo: `Ctrl+A` + `F5`) → status com `Linha 2`; `F4`, selecionar o erro, `Enter` → cursor na linha 1 (0-based) na coluna de `nope` (ou no início do statement, se o SQLite não der a posição: o teste aceita os dois, mas exige a linha certa).
  - `app_flow::go_to_error_after_edit_searches`: inserir uma linha no topo antes do `Enter` → o cursor ainda vai para o statement certo.
  - `app_flow::go_to_error_statement_gone`: apagar o texto → status `ErrorStatementGone`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `feat(output): error positions and go to error`.

---

### Task 17: Exportar tudo com conexão cancelável

**Files:**
- Modify: `src/export/job.rs`, `src/app/` (o ponto que dispara a exportação), `src/ui/modal.rs`, `src/i18n.rs`
- Test: `src/export/job.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `open_session` (Task 3), `PendingConnect::Export` (Task 11).
- Produces: "exportar tudo" abre a sessão com `open_session(cfg, tab.database, secrets, timeout)` dentro do job. O estado `Connecting` aparece no diálogo (`Conectando…`). `Esc` em qualquer fase cancela (a fase de conexão aborta a task) e remove o `.part`. `PasswordRequired`/`AuthFailed` → modal de senha e, depois, a exportação refeita. Pendência do M2: um pânico no job → entrada de exportação como erro (`trf(Msg::WorkerDied, …)`), nunca presa.

- [ ] **Step 1: Escrever os testes**
  - `job::connect_phase_is_cancellable`: driver falso que nunca conecta; cancelar → o job termina em < 500 ms como cancelado, e nenhum `.part` fica.
  - `job::panic_reports_error`: driver falso que entra em pânico → o resultado do job é erro, não cancelado.
  - `app_flow::export_all_prompts_password` (driver falso): exportar tudo → modal de senha → `ok` → o arquivo é escrito.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `fix(export): cancellable connect, password prompt and panics reported as errors`.

---

### Task 18: Verificação manual e documentação

**Files:**
- Modify: `README.md`, `docs/README.pt-BR.md`, `CHANGELOG.md`, `docs/ARCHITECTURE.md`, `CONTRIBUTING.md`, `docs/superpowers/plans/2026-11-28-m1-followups.md` (marcar a seção M4 resolvida, item a item), `docs/superpowers/plans/2026-11-29-m2-followups.md` (o item de exportação; acrescentar o que surgir nas revisões), `docs/superpowers/plans/2026-11-28-roadmap.md` (M4 ✔)

- [ ] **Step 1: Verificação manual no tmux** (`DATABASETUI_HOME=$(mktemp -d)`, `docker compose up -d --wait`, `tmux new-session -d -x 120 -y 40 'cargo run --release'`, `send-keys`/`capture-pane -p`):
  - criar uma conexão `pg18` pelo formulário (`Ctrl+T` → OK com a versão), outra `mariadb114` com senha no modo `ask`;
  - árvore do PG com `dbtui` e `other`; expandir as duas;
  - `F6` → conexão → database `other`; o rótulo mostra `[pg18/other]`;
  - `select pg_sleep(30)` + `F9` → cancelado em < 3 s;
  - modo manual pela paleta, `insert`, `TX` no rótulo, `F8`;
  - `begin; select 1/0` → `TX!`;
  - `Ctrl+Q` com TX → modal; `Esc` mantém o app aberto;
  - conexão marcada como produção: `delete from t` → modal;
  - erro de sintaxe → status `Linha L, coluna C`; Output `Enter` → cursor no erro;
  - `docker compose restart pg18` durante uma query → a aba volta a ficar livre e reconecta no próximo `F5`;
  - sem Secret Service (o container não tem) → o aviso de keyring aparece uma vez e a senha é pedida.
- [ ] **Step 2: Atualizar a documentação:**
  - **README (en e pt-BR):**
    - status "milestone M4";
    - seção "Connecting to PostgreSQL, MySQL and MariaDB": campos, TLS, modos de senha, keyring e fallback, túnel manual com `ssh -L` até o M5;
    - seção "Transactions": modos, `F7`/`F8`, indicadores, fechar com TX, `:q!`;
    - seção "Production connections";
    - "Errors and positions";
    - atalhos novos nas tabelas;
    - `connect_timeout_secs` no exemplo de `config.toml`;
    - limitações: `DELIMITER` não existe, só o primeiro result set de `CALL`, `TX?` no MySQL depois de `CALL`, detecção destrutiva lexical, senha zerada em melhor esforço, posição do SQLite em melhor esforço.
  - **ARCHITECTURE:** drivers e protocolo de texto, `db::net`, `secrets`, cancelamento aguardado, regras de liberação da sessão, `Tracker` e sincronização, chave `(conexão, database)`.
  - **CONTRIBUTING:** como rodar `scripts/it.sh` e acrescentar um alvo na matriz.
  - **CHANGELOG:** `[Unreleased]` com Added, Changed e Fixed do M4.
- [ ] **Step 3: Rodar** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check && cargo +1.94 check --all-targets --locked && cargo deny check && scripts/it.sh` → limpo.
- [ ] **Step 4: Commit e push** `docs: M4 network databases usage, transactions and architecture`.
