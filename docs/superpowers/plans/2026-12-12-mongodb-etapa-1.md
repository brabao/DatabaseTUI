# MongoDB, etapa 1 (núcleo neutro) — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Preparar o núcleo para um banco que não fala SQL, sem nenhuma mudança visível
para quem usa o app: a linguagem de uma conexão (`lang`), capacidades por tipo de banco,
um campo "ausente" nos valores e colunas que crescem durante a leitura.

**Architecture:** Um módulo novo `src/lang/` vira a porta de entrada das funções de texto
que dependem da linguagem (lexer, divisão de statements, statement sob o cursor,
classificação). Por enquanto só existe `Language::Sql(Dialect)`, e tudo delega ao `sql` de
hoje. As funções que são recursos do SQL (formatador, `EXPLAIN`, parâmetros, subquery sob
o cursor, regras de produção, guarda do agente) continuam no `sql` e recebem o `Dialect`
por `Language::sql_dialect()`. `DriverKind::caps()` responde as perguntas de capacidade
que hoje são `== DriverKind::Postgres`/`Sqlite`. `Value::Missing` e
`SinkMsg::MoreColumns` entram no modelo de resultado, mas nenhum driver os emite ainda.

**Tech Stack:** Rust 2021, ratatui, tokio, insta. Nenhuma dependência nova.

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§6, e §7.5/§7.6 para o
porquê de `Missing` e `MoreColumns`).

## Global Constraints

- Nenhuma mudança visível: `cargo test` passa **sem nenhum snapshot `insta` alterado** e
  sem nenhum teste existente editado, a não ser trocas mecânicas de caminho de import
  (`crate::sql::TokenKind` → `crate::lang::TokenKind`).
- Os cinco comandos do `CONTRIBUTING.md` limpos: `cargo fmt`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo +1.94 check --all-targets --locked`.
  Também `cargo clippy --all-targets --features demo -- -D warnings` (job do CI).
- Nenhuma dependência nova no `Cargo.toml`.
- Todo item público tem doc comment em inglês, no estilo dos módulos vizinhos (frases
  completas, sem "TODO").
- O `sql` não muda de comportamento; só ganha reexports.
- Um desvio consciente do spec §6.1: `parts_at`, `is_explain` e `destructive` **não**
  ganham porta em `lang`, porque são recursos do SQL (no Mongo, a confirmação de produção
  acontece em tempo de execução, spec §7.8). Quem os usa pede o dialeto com
  `Language::sql_dialect()`. Registrar isso na seção 6.1 do spec no commit da Task 7.

## Review Focus

1. **Recriar o cache de tokens a cada tecla.** `TokenCache::sync` relexa tudo quando a
   linguagem muda; se dois consumidores calcularem a `Language` da aba de jeitos
   diferentes, o editor relexa o arquivo inteiro a cada desenho. Todos passam por
   `App::language_of` (Task 2, teste `language_of_is_the_single_source`).
2. **`MoreColumns` com o cursor da grade, a seleção e a largura em cache.** Colunas
   novas depois de linhas carregadas não podem deslocar o cursor nem a seleção, e as
   larguras precisam refletir as colunas novas (Task 6,
   `extend_columns_keeps_cursor_and_widths`).
3. **`Missing` nos oito formatos de cópia e de exportação e nos agregados da seleção.**
   É fácil cobrir CSV e esquecer Markdown, HTML ou texto alinhado (Task 5, tabela de
   teste com os oito formatos).
4. **Exportar tudo (`export::job`) quando colunas aparecem depois do cabeçalho.** Os
   formatos tabulares já escreveram o cabeçalho (Task 6, regra e teste
   `late_columns_in_streamed_csv`).
5. **CLI e MCP (`headless::run`) recebendo `MoreColumns`.** As linhas já guardadas
   precisam ganhar a célula `Missing`, ou a renderização Markdown/CSV desalinha (Task 6,
   `headless_collect_pads_rows`).

---

### Task 1: módulo `lang` (linguagem, tokens, portas de entrada)

**Files:**
- Create: `src/lang/mod.rs`, `src/lang/token.rs`
- Modify: `src/lib.rs` (declarar `pub mod lang;`), `src/sql/lexer.rs` (tirar `Token` e
  `TokenKind`, importar de `lang::token`), `src/sql/mod.rs` (reexportar
  `pub use crate::lang::token::{Token, TokenKind};` no lugar do reexport do lexer)
- Test: `src/lang/mod.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Produces:
  - `crate::lang::token::{Token, TokenKind}`, reexportados como `crate::lang::{Token, TokenKind}`
    (mesmas definições de hoje, movidas sem mudança; `sql::{Token, TokenKind}` continua
    funcionando pelo reexport).
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub enum Language { Sql(Dialect) }`
  - `impl Language { pub const GENERIC: Language = Language::Sql(Dialect::Generic); pub fn for_kind(k: DriverKind) -> Language; pub fn sql_dialect(self) -> Option<Dialect>; }`
  - `#[derive(Debug, Clone, PartialEq, Eq, Default)] pub enum LexState { Sql(sql::LexState) }`
    com `Default` = `Sql(sql::LexState::Normal)`, `pub fn is_normal(&self) -> bool` e
    `pub fn initial(lang: Language) -> LexState`.
  - `pub fn tokenize(src: &str, lang: Language) -> Vec<Token>`
  - `pub fn tokenize_from(src: &str, lang: Language, state: LexState) -> (Vec<Token>, LexState)`
  - `pub fn split_statements(src: &str, lang: Language) -> Vec<Range<usize>>`
  - `pub fn statement_at(src: &str, offset: usize, lang: Language) -> Option<Range<usize>>`
  - `pub fn classify(sql: &str, lang: Language) -> StatementKind`

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[test]
fn for_kind_matches_the_sql_dialect() {
    use crate::db::types::DriverKind::*;
    for k in [Sqlite, Postgres, Mysql, Mariadb] {
        assert_eq!(Language::for_kind(k), Language::Sql(Dialect::for_kind(k)));
        assert_eq!(Language::for_kind(k).sql_dialect(), Some(Dialect::for_kind(k)));
    }
    assert_eq!(Language::GENERIC.sql_dialect(), Some(Dialect::Generic));
}

#[test]
fn entry_points_delegate_to_sql() {
    let src = "select 1; -- x\nupdate t set a = 1 where b";
    for d in [Dialect::Generic, Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
        let l = Language::Sql(d);
        assert_eq!(tokenize(src, l), crate::sql::tokenize(src, d));
        assert_eq!(split_statements(src, l), crate::sql::split_statements(src, d));
        assert_eq!(statement_at(src, 12, l), crate::sql::statement_at(src, 12, d));
        assert_eq!(classify("update t set a = 1", l), crate::sql::classify("update t set a = 1", d));
        let (t1, s1) = tokenize_from("/* a", l, LexState::initial(l));
        let (t2, s2) = crate::sql::tokenize_from("/* a", d, crate::sql::LexState::Normal);
        assert_eq!(t1, t2);
        assert_eq!(s1, LexState::Sql(s2));
        assert!(!s1.is_normal());
    }
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib lang::tests`
Expected: FAIL (módulo `lang` não existe).

- [ ] **Step 3: Implementar `src/lang/token.rs` e `src/lang/mod.rs`**

Mover `Token` e `TokenKind` para `token.rs` sem mudar nada (derives, docs, variantes).
As funções de `mod.rs` são `match lang { Language::Sql(d) => crate::sql::… }`. O doc do
módulo diz que `lang` é a porta das funções de texto que dependem da linguagem da
conexão, e que recursos exclusivos do SQL ficam em `sql` (ver Global Constraints).

- [ ] **Step 4: Rodar e ver passar; rodar a suíte inteira**

Run: `cargo test --lib lang::tests && cargo test`
Expected: PASS, nenhum snapshot pendente (`cargo insta pending-snapshots` vazio, ou
nenhum arquivo `.snap.new`).

- [ ] **Step 5: Commit**

```bash
git add src/lang src/lib.rs src/sql/lexer.rs src/sql/mod.rs
git commit -m "refactor(lang): language of a connection and text entry points"
```

### Task 2: o editor e o realce passam a usar `Language`

**Files:**
- Modify: `src/editor/tokens.rs`, `src/editor/view.rs`, `src/app/tabs.rs`,
  `src/app/completion/meta.rs`, `src/app/completion/keys.rs`, `src/app/format.rs`,
  `src/app/draw.rs`, `src/app/exec.rs`, `src/app/ai/calls.rs`, `src/ui/modal.rs`
  (só o `tokenize` da linha ~320)
- Test: `src/editor/tokens.rs` (testes existentes), `src/app/completion/meta.rs` ou o
  arquivo de testes do app onde `dialect_of` é testado hoje

**Interfaces:**
- Consumes: Task 1 (`Language`, `LexState`, `lang::tokenize_from`, `lang::Token`).
- Produces:
  - `TokenCache::sync(&mut self, buf: &Buffer, lang: Language)` (o campo `synced`
    guarda `Language`); `TokenCache::line_start_state(&self, line: usize) -> Option<&lang::LexState>`.
  - `EditorTab::sync_tokens(&mut self, lang: Language)`.
  - `pub fn language_for(cfg: Option<&ConnectionConfig>) -> Language` em `src/lang/mod.rs`
    (`Language::GENERIC` para `None`, `Language::for_kind(cfg.kind)` para `Some`): a
    única regra, usada por todos os caminhos abaixo.
  - `App::tab_language(&self, tab_id: u64) -> Option<Language>` e
    `App::language_of(&self, tab_id: u64) -> Language`, substituindo `tab_dialect` e
    `dialect_of`, ambos por `language_for`. `App::sql_dialect_of(&self, tab_id: u64) -> Option<Dialect>`
    = `self.language_of(tab_id).sql_dialect()`, para os recursos de SQL. O
    `active_dialect` de `src/app/results.rs` também passa por `language_for`.

- [ ] **Step 1: Escrever o teste que falha** (em `src/lang/mod.rs`)

```rust
#[test]
fn language_of_is_the_single_source() {
    assert_eq!(language_for(None), Language::GENERIC);
    let sqlite = ConnectionConfig { kind: DriverKind::Sqlite, ..test_config() };
    let pg = ConnectionConfig { kind: DriverKind::Postgres, ..test_config() };
    assert_eq!(language_for(Some(&sqlite)), Language::Sql(Dialect::Sqlite));
    assert_eq!(language_for(Some(&pg)), Language::Sql(Dialect::Postgres));
}
```

`test_config()` é um `ConnectionConfig` mínimo montado no próprio teste (os testes de
`src/config/connections.rs` mostram os campos obrigatórios). Depois do Step 3, este
comando não pode listar nenhuma linha fora de `src/lang/`:
`grep -rn "Language::for_kind\|Dialect::for_kind" src/app`.

O teste existente `dialect_change_rebuilds` de `src/editor/tokens.rs` passa a chamar
`sync` com `Language::Sql(..)` e continua afirmando o mesmo.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib language_of_is_the_single_source`
Expected: FAIL (`language_for` não existe).

- [ ] **Step 3: Trocar `Dialect` por `Language` no caminho do realce**

`TokenCache` usa `lang::tokenize_from` e `lang::LexState`. A lógica de `Scan`/`Cut`
(separadores `;` e linha em branco) continua igual e passa a ser a da `Language::Sql`;
deixar um doc comment dizendo que a divisão por linhas é a do SQL e que outra linguagem
traz a sua (spec §7.5). `app/format.rs` troca `*s != LexState::Normal` por
`!s.is_normal()` e pede o dialeto com `sql_dialect_of`. Os chamadores de `dialect_of`
que só querem tokens passam a `language_of`; os que alimentam um recurso de SQL
(formatar, completar SQL, parâmetros) usam `sql_dialect_of(..).unwrap_or(Dialect::Generic)`
até a etapa 2 dar outro caminho às abas Mongo.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src
git commit -m "refactor(editor): tabs lex with their connection's Language"
```

### Task 3: execução, worker, CLI e MCP pela porta `lang`

**Files:**
- Modify: `src/app/exec.rs`, `src/app/tabs.rs`, `src/app/plan.rs`, `src/app/results.rs`,
  `src/app/ai/session.rs`, `src/app/completion/meta.rs` (o `classify`),
  `src/db/worker.rs`, `src/headless/run.rs`, `src/cli/exec.rs`, `src/mcp/server.rs`,
  `src/export/job.rs`
- Não mudar: `src/sql/**`, `src/format/**`, `src/db/{postgres,mysql,sqlite,net,tx}.rs`,
  `src/ai/guard.rs`, `src/headless/access.rs`, `src/mcp/access.rs`, `src/export/mod.rs`
  (`SQL INSERT` e `quote_ident` são de SQL), `src/snippets/**`
- Test: `src/db/worker.rs` (testes existentes)

**Interfaces:**
- Consumes: Task 1 (`lang::{split_statements, statement_at, classify}`,
  `Language::for_kind`, `sql_dialect`), Task 2 (`App::language_of`, `sql_dialect_of`).
- Produces: `worker::language_of(product: Product) -> Language` no lugar de
  `worker::dialect_of(product)`; o campo do worker que hoje é `dialect: Dialect` vira
  `lang: Language`.

Regra para cada chamada: dividir statements, achar o statement sob o cursor ou
classificar o texto **de um statement que vai rodar** → `lang`. Recurso exclusivo de SQL
(`parts_at`, `is_explain`, `destructive`, `params`, guarda do agente, `access::decide`) →
continua em `sql`, com o `Dialect` vindo de `sql_dialect()`. Onde `sql_dialect()` daria
`None` (impossível nesta etapa), o recurso não roda; escrever esses ramos como
`let Some(d) = … else { return … }` com o retorno neutro do lugar (lista vazia, nenhuma
confirmação), sem mensagem nova.

- [ ] **Step 1: Trocar as chamadas, arquivo por arquivo, compilando a cada arquivo**

Run depois de cada arquivo: `cargo check --all-targets`
Expected: compila.

- [ ] **Step 2: Conferir que não sobrou `Dialect::for_kind` fora dos lugares permitidos**

Run: `grep -rn "Dialect::for_kind" src | grep -v "^src/sql/\|^src/lang/"`
Expected: nenhuma linha.

- [ ] **Step 3: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 4: Commit**

```bash
git add -u src
git commit -m "refactor: run paths split and classify through lang"
```

### Task 4: capacidades por tipo de banco

**Files:**
- Create: `src/db/caps.rs` (declarado em `src/db/mod.rs`, reexportado como `crate::db::Caps`)
- Modify: `src/db/types.rs` (`impl DriverKind { pub fn caps(self) -> Caps }`),
  `src/metadata.rs` (`has_database_level`), `src/ui/modal/connection_form.rs`
  (porta padrão das linhas ~129–131 e os testes `== DriverKind::Sqlite` que perguntam
  "é arquivo?": ~600, 642, 729, 749, 931, 1247), `src/config/connections.rs` (porta das
  linhas ~317–318), `src/docker/detect.rs` (`default_port`)
- Test: `src/db/caps.rs`

**Interfaces:**
- Produces:

```rust
/// What an engine can do, known before connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// The Databases tree has a database level above schemas (PostgreSQL).
    pub database_level: bool,
    /// The connection is a local file, without host, port, user, TLS or SSH (SQLite).
    pub file_based: bool,
    /// The server's default port; `None` for file-based engines.
    pub default_port: Option<u16>,
}
```

Valores: SQLite `{false, true, None}`; PostgreSQL `{true, false, Some(5432)}`; MySQL e
MariaDB `{false, false, Some(3306)}`.

Atenção: `config/connections.rs` e `docker/detect.rs` hoje devolvem 3306 também para
SQLite. Manter esse comportamento nesses dois lugares com
`kind.caps().default_port.unwrap_or(3306)`, para não mudar nada visível.

- [ ] **Step 1: Escrever o teste que falha**

```rust
#[test]
fn caps_of_every_kind() {
    use crate::db::types::DriverKind::*;
    assert_eq!(Sqlite.caps(), Caps { database_level: false, file_based: true, default_port: None });
    assert_eq!(Postgres.caps(), Caps { database_level: true, file_based: false, default_port: Some(5432) });
    for k in [Mysql, Mariadb] {
        assert_eq!(k.caps(), Caps { database_level: false, file_based: false, default_port: Some(3306) });
    }
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib caps_of_every_kind`
Expected: FAIL (`caps` não existe).

- [ ] **Step 3: Implementar e trocar os usos**

As perguntas de identidade do produto (ícones, cores, nomes no formulário, imagens do
Docker, `config/settings.rs` por tipo) **continuam** com `match`; elas devem quebrar a
compilação na etapa 2, quando `Mongodb` entrar.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add src/db/caps.rs -u src
git commit -m "refactor(db): engine capabilities instead of kind checks"
```

### Task 5: `Value::Missing`

**Files:**
- Modify: `src/db/types.rs` (variante, `display`, `full_text`), `src/export/mod.rs`
  (`csv_value`, `tsv_value`, `json_object`/`json_value`, `sql_value`, Markdown, HTML,
  texto alinhado), `src/result.rs` (`pretty_value`), `src/aggregate.rs`,
  `src/ui/result_panel.rs` (estilo da célula), `src/ui/theme.rs` só se não houver um
  estilo "apagado" que já sirva
- Test: `src/db/types.rs`, `src/export/mod.rs`, `src/aggregate.rs`

**Interfaces:**
- Produces: `Value::Missing` (doc: "The field is absent from this row's document
  (document databases); distinct from `Null`. No SQL driver produces it."), posta
  **antes** de `Null` na declaração.

Regras (spec §6.4): `display()` e `full_text()` → `""`; grade desenha vazio no estilo
usado hoje para `NULL` (procurar em `result_panel.rs` como `Value::Null` é estilizado e
reaproveitar o mesmo estilo); CSV, TSV, Markdown, HTML e texto alinhado → vazio; JSON e
JSON Lines → a chave é **omitida** do objeto; `SQL INSERT` → `NULL`; agregados da
seleção → ignorado como `Null` (não conta em `count` de valores, nem em soma/média);
`pretty_value` → `""`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/export/mod.rs
#[test]
fn missing_in_every_format() {
    let cols = cols(&["a", "b"]);
    let rows = vec![vec![Value::Int(1), Value::Missing]];
    // Para cada um dos oito formatos, o texto gerado com Missing é igual ao gerado
    // com uma célula vazia, exceto JSON/JSON Lines (chave omitida) e SQL INSERT (NULL).
    assert_eq!(render(Format::Json, &cols, &rows), "[\n  {\"a\": 1}\n]\n"); // ajustar ao layout atual do JSON
    assert_eq!(render(Format::JsonLines, &cols, &rows), "{\"a\":1}\n");
    assert!(render(Format::SqlInsert, &cols, &rows).contains("(1, NULL)"));
    assert_eq!(render(Format::Csv, &cols, &rows), "a,b\n1,\n");
    // TSV, Markdown, HTML e texto alinhado: iguais ao resultado com Value::Text("".into())
}

// src/aggregate.rs
#[test]
fn missing_is_ignored_like_null() { /* seleção [Int(1), Missing, Int(3)]: soma 4, contagem de valores 2 */ }

// src/db/types.rs
#[test]
fn missing_displays_empty() {
    assert_eq!(Value::Missing.display(), "");
    assert_eq!(Value::Missing.full_text(), "");
}
```

Os nomes `render`, `Format::*` e `cols` são os helpers que os testes de
`src/export/mod.rs` já usam; o implementador ajusta às assinaturas reais. O JSON esperado
segue o layout que o exportador já produz para `{"a": 1}`.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib missing_`
Expected: FAIL (variante não existe).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src
git commit -m "feat(result): Value::Missing for absent document fields"
```

### Task 6: colunas que crescem (`MoreColumns`)

**Files:**
- Modify: `src/db/types.rs` (`SinkMsg::MoreColumns`), `src/db/worker.rs`
  (`SessionEvent::MoreColumns`, `Statement::accept`), `src/result.rs`
  (`ResultSet::extend_columns`), `src/app/exec.rs` (tratar o evento na aba de
  resultado), `src/app/ai/session.rs` (tratar o evento nos resultados do agente),
  `src/headless/run.rs` (coleta), `src/export/job.rs` (exportar tudo),
  `src/db/testing.rs` (o driver falso consegue emitir colunas tardias)
- Test: `src/result.rs`, `src/db/worker.rs`, `src/headless/run.rs`, `src/export/job.rs`

**Interfaces:**
- Consumes: Task 5 (`Value::Missing`).
- Produces:
  - `SinkMsg::MoreColumns(Vec<Column>)` — doc: "Columns that appear after rows were
    sent (document databases); they go after the existing ones, and rows sent before
    have no value for them."
  - `SessionEvent::MoreColumns { run_id: u64, columns: Vec<Column> }`
  - `ResultSet::extend_columns(&mut self, more: Vec<Column>)`: acrescenta no fim,
    completa cada linha já carregada com `Value::Missing` e atualiza `widths`.
  - `FakeExec::RowsThenColumns { columns: Vec<String>, rows: Vec<Vec<Value>>, more: Vec<String>, later: Vec<Vec<Value>> }`
    no driver falso: manda `Columns(columns)`, `Rows(rows)`, `MoreColumns(more)` e
    `Rows(later)` (cada linha de `later` tem `columns.len() + more.len()` valores).

Regras:
- O worker repassa `MoreColumns` na hora, como `Columns` (não entra em `carry`). Um
  `MoreColumns` antes de `Columns` é bug do driver: `debug_assert!` e tratar como
  `Columns`.
- A aba de resultado chama `extend_columns`; o cursor (`grid.row`, `grid.col`) e a
  seleção não mudam.
- `headless::run` estende as colunas coletadas e completa as linhas já guardadas com
  `Missing`.
- `export::job` (exportar tudo): JSON e JSON Lines incluem as colunas novas
  normalmente. Os formatos tabulares já escreveram o cabeçalho: as colunas novas ficam
  de fora, e o job termina com sucesso e um aviso (mensagem nova em `i18n`, en e pt-BR:
  "N column(s) appeared after the header and were left out; JSON and JSON Lines include
  every column." / "N coluna(s) apareceram depois do cabeçalho e ficaram de fora; JSON e
  JSON Lines incluem todas as colunas."), mostrado na barra de status como os outros
  avisos do export. Nenhum driver SQL dispara isso.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/result.rs
#[test]
fn extend_columns_keeps_cursor_and_widths() {
    let mut rs = ResultSet::new(vec![col("a")]);
    rs.push_rows(vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
    rs.extend_columns(vec![col("endereco_completo")]);
    assert_eq!(rs.columns().len(), 2);
    assert_eq!(rs.rows()[0], vec![Value::Int(1), Value::Missing]);
    assert!(rs.widths()[1] >= "endereco_completo".len() as u16);
    // E na aba: grid.row = 1, grid.col = 0 antes; os mesmos depois.
}

// src/db/worker.rs
#[tokio::test]
async fn more_columns_are_forwarded_in_order() {
    // FakeExec::RowsThenColumns { columns: ["a"], rows: [[1]], more: ["b"], later: [[2, "x"]] }
    // Eventos: Columns([a]), Rows([[1]]), MoreColumns([b]), Rows([[2, x]]), Done.
}

// src/headless/run.rs
#[test]
fn headless_collect_pads_rows() { /* colunas [a, b] e a primeira linha [1, Missing] */ }

// src/export/job.rs
#[tokio::test]
async fn late_columns_in_streamed_csv() {
    // CSV: cabeçalho "a", linhas "1" e "2"; o job termina com o aviso de 1 coluna.
    // JSON Lines: {"a":1} e {"a":2,"b":"x"}.
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test more_columns extend_columns headless_collect_pads late_columns`
(um por vez, se o filtro não aceitar vários)
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src
git commit -m "feat(result): columns that appear after the first rows"
```

### Task 7: documentação e verificação final

**Files:**
- Modify: `docs/ARCHITECTURE.md` (linha nova na tabela de módulos para `lang`; a linha
  de `sql` diz que os recursos exclusivos de SQL ficam ali; parágrafo curto em "Driver
  trait" sobre `Caps`, `Value::Missing` e `MoreColumns`), `CHANGELOG.md` (sob
  `[Unreleased]`, seção `### Changed`: "Internal: the core no longer assumes every
  connection speaks SQL (`lang`, engine capabilities, absent fields and late columns in
  results), preparing MongoDB support. No visible change."),
  `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§6.1: o desvio registrado em
  Global Constraints; Status: "aprovado (2026-12-12); etapa 1 implementada")
- Test: nenhum novo

- [ ] **Step 1: Escrever a documentação**

- [ ] **Step 2: Rodar a verificação completa do CONTRIBUTING**

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features demo -- -D warnings
cargo test
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo +1.94 check --all-targets --locked
git status --short | grep '\.snap' ; echo "snapshots alterados acima (deve estar vazio)"
```

Expected: tudo limpo; nenhuma linha de `.snap`. Se o toolchain 1.94 não estiver
instalado, instalar com `rustup toolchain install 1.94 --profile minimal`.

- [ ] **Step 3: Commit**

```bash
git add docs/ARCHITECTURE.md CHANGELOG.md docs/superpowers/specs/2026-12-12-mongodb-design.md
git commit -m "docs: core without SQL assumptions (MongoDB stage 1)"
```
