# M7 — EXPLAIN e formatação — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `Ctrl+E`/`Alt+E` mostram o plano (estimado ou com ANALYZE sempre desfeito) do statement sob o cursor numa aba "Plan" com árvore, nó mais caro e texto bruto. `Ctrl+Alt+L`/`Alt+Shift+F` (e `=`/`<leader>f` no vim) formatam o SQL no layout compacto, respeitando o `.editorconfig`, sem nunca mudar o significado. O editor deixa de re-tokenizar o arquivo inteiro a cada tecla.

**Architecture:**
- `plan` (puro): tipos neutros e um conversor por formato de banco, testados com saídas reais capturadas.
- `Session::explain` nos drivers, com o `BEGIN`/`SAVEPOINT` e o `ROLLBACK` do ANALYZE garantidos.
- `SessionCommand::Explain` no worker, como uma execução (substitui, cancela, histórico).
- Aba Plan na área de resultado (`ui::plan_view`).
- `format` (puro): estrutura rasa sobre os tokens, motor "cabe ou quebra" e verificação de tokens obrigatória.
- `sql::lexer` retomável (`LexState`) e `editor::tokens::TokenCache` por linha, usado pela view, pela execução e pelo autocomplete.

**Tech Stack:** o do M6, sem dependência nova (`serde_json` já existe, para o JSON dos planos; `ec4rs` já lê `max_line_length`).

**Spec:** `docs/superpowers/specs/2026-12-03-m7-explain-formatacao-design.md` (manda neste marco) · Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` · Pendências: mapa no design §7.

## Global Constraints

- Nome do binário: `dbtui`. Nome do pacote: `databasetui`. Plataformas: Linux e macOS.
- A thread de UI nunca faz E/S de rede nem de banco. A conversão de planos roda no worker. Formatar roda na thread de UI e tem de caber no orçamento abaixo.
- **Desempenho** (build de release, testes `#[ignore]` rodados na verificação manual):
  - tecla num arquivo de 10 mil linhas (~1 MB): atualizar os tokens e achar o statement ≤ **1 ms** (`editor_bench::keystroke_in_ten_thousand_lines_under_budget`);
  - formatar 10 mil linhas < **100 ms** (`format_bench::ten_thousand_lines_under_budget`).
- **Números do design:**
  - má estimativa a partir de **10×**;
  - `max_line_length` padrão **120** (de 40 a 1000);
  - `lines_between_statements` de **0 a 2**, padrão **1**;
  - `keyword_case` padrão **`upper`**;
  - savepoint **`dbtui_explain`**.
- **ANALYZE nunca aplica escrita** (design §4): toda saída de `Session::explain(…, true)` (ok, erro, cancelamento) desfaz antes de voltar.
- **Formatar nunca muda tokens** (design §6.6.4): toda saída passa pela verificação; um statement que falha fica intacto.
- Todos os testes do M1 ao M6 continuam passando, com ajustes mecânicos de API só onde a task diz.
- **Projeto open source profissional** (como no M6):
  - **Idioma:** código, identificadores, comentários, rustdoc, commits, `README.md`, `CONTRIBUTING.md`, `SECURITY.md` e `docs/ARCHITECTURE.md` em **inglês**. `docs/README.pt-BR.md` em português.
  - **Commits:** Conventional Commits.
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]`).
  - **Robustez:** nada de `unwrap()` nem `expect()` fora de testes, exceto em invariantes comentadas; nada de `unsafe` novo.
  - **Dependências:** nenhuma nova.
- **Textos via i18n** (`crate::i18n`, `en` e `pt-BR`). Os textos citados aqui são os valores `pt-BR`; o implementador escreve também o `en`. Os testes usam `tr(Msg::…)`/`trf(…)`, nunca texto literal traduzido.
- **Atalhos:** toda tecla nova entra em `BINDINGS` (ou na ajuda do vim), na ajuda (`F12`) e nas tabelas do `README.md` e do `docs/README.pt-BR.md` **na mesma task**. Os testes `readme_shortcuts*` conferem isso.
- **Testes de app:** `tests/common/app.rs` (`TestApp`), driver falso (`db::testing`), clipboard `osc52`.
- **Integração** (`tests/net_*.rs`, `tests/sqlite_driver.rs`): os de rede rodam com `DBTUI_IT=1`. Nesta sessão:
  - se `docker info` falhar, `nohup dockerd > /tmp/claude-0/dockerd.log 2>&1 &`;
  - se o Docker Hub der 429, `/etc/docker/daemon.json` com `{"registry-mirrors": ["https://mirror.gcr.io"]}` e reiniciar o `dockerd`;
  - rodar `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` (a imagem `sshd` não constrói aqui; `tests/net_ssh.rs` roda só na CI).
- Ao fim de **cada** task, limpos:
  - `cargo test`;
  - `cargo clippy --all-targets -- -D warnings`;
  - `cargo fmt --check`;
  - `cargo +1.94 check --all-targets --locked`;
  - `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` (se mexer em `src/db/`).
- Antes do PR (Task 15): `rustup toolchain install stable --profile minimal -c clippy` e `cargo +stable clippy --all-targets -- -D warnings` (a CI usa o estável mais novo).
- **Commit e push a cada task** (`git push -u origin claude/keen-ramanujan-fum34h`).
- **Modelo por task** (pedido do usuário): cada task diz `Modelo: forte` (conversores de plano, formatador, lexer e cache, desfazer do ANALYZE, concorrência do worker, vim) ou `Modelo: intermediário` (mecânica, UI, configuração, documentação). Revisões de diffs pequenos e re-revisões de correções usam o intermediário.

## Decisões deste plano (complementam o design)

1. **Tipos do plano** (`src/plan/mod.rs`):
   - `RawPlan { format: PlanFormat, text: String, analyzed: bool, notes: Vec<PlanNote> }`;
   - `PlanFormat { PostgresJson, MysqlTree, MysqlJson, MariadbJson, SqliteRows }`;
   - `PlanNote { NoAnalyze, NoTree, Unreadable }`. São enums, não texto: o `plan` não conhece i18n, e a UI traduz.
2. **`plan::parse(raw: RawPlan) -> Plan`** nunca falha. Um formato ilegível dá `roots` vazio com `PlanNote::Unreadable`; `MysqlJson` é sempre só texto (`NoTree`).
3. **Métricas** em `PlanNode`/`Plan`, calculadas sob demanda (os planos são pequenos):
   - `PlanNode::self_ms()` e `PlanNode::self_cost()`;
   - `PlanNode::misestimated()`;
   - `Plan::hottest() -> Option<Vec<usize>>`: o caminho de índices desde `roots`;
   - `Plan::share(&PlanNode) -> Option<f64>`.
4. **Worker:** `SessionCommand::Explain { run_id, statements, analyze }` e `SessionEvent::Plan { run_id, index, plan: Box<Plan> }`. Internamente, `Execute` e `Explain` viram um só pedido de execução com `pub enum RunKind { Query, Explain { analyze: bool } }`, que `Abort::Supersede` carrega. Um EXPLAIN termina com `Done { summary: ExecSummary { kind: StatementKind::Explain, rows_affected: None, extra_results: 0 }, rows_fetched: 0, … }`.
5. **`StatementKind::Explain`** (novo): só o worker o produz, nunca `classify`. O histórico o grava como `"explain"`, e um binário antigo lê como `other`. O Output mostra `plano` no resultado.
6. **Posição de erro:** o driver subtrai o tamanho do prefixo que acrescentou (`EXPLAIN (FORMAT JSON) `…) da posição informada pelo servidor. Uma posição dentro do prefixo vira `None`.
7. **Aba Plan:** `ResultTab` ganha `pub plan: Option<Box<PlanTab>>` (em `src/result.rs`). `PlanTab { plan: Plan, cursor: usize, collapsed: HashSet<Vec<usize>>, raw: bool, scroll: usize, raw_scroll: usize }`. Na Task 7 só `plan` e os padrões; a navegação vem na Task 8. Com `plan` presente, o painel desenha o plano no lugar da grade.
8. **Teclas da aba Plan:** escopo novo `PanelScope::Plan`, ativo quando a aba de resultado mostrada tem plano, com precedência sobre `PanelScope::Result`. O texto bruto alterna **dentro da aba** (`r`), rolável com as teclas de navegação, **sem** `/`. É a emenda ao design §6.5, e quem quer buscar copia com `y`.
9. **Lexer retomável:** `pub enum LexState` (`Clone`, `Eq`, `Debug`, `Default` = `Normal`) e `pub fn tokenize_from(src: &str, dialect: Dialect, state: LexState) -> (Vec<Token>, LexState)` em `sql::lexer`; `tokenize(src, d)` = `tokenize_from(src, d, LexState::Normal).0`.
10. **Mudanças do buffer:** `Buffer::changed_since(&self, version: u64) -> Changed`, com `pub enum Changed { Nothing, FromLine(usize), Everything }`. O buffer guarda a menor linha tocada pelas últimas 64 versões num anel. Fora do anel, a resposta é `Everything`.
11. **Cache:** `editor::tokens::TokenCache` vive em `EditorTab` (`pub tokens: TokenCache`), não em `EditorViewState`. O app sincroniza antes de desenhar e antes de usar (`EditorTab::sync_tokens(&mut self, dialect: Dialect)`). A `EditorView` recebe `&TokenCache` e para de tokenizar.
12. **Formatador:**
    - `format::format(src: &str, dialect: Dialect, opts: &FormatOptions) -> FormatOutcome`, com `FormatOptions { indent: Indent, max_line_length: Option<usize>, keyword_case: KeywordCase, lines_between_statements: usize, base_indent: String }`, `Indent { tabs: bool, size: usize, tab_width: usize }` e `FormatOutcome { text: String, formatted: usize, skipped: usize }`;
    - `format::map_offset(src: &str, out: &str, dialect: Dialect, offset: usize) -> usize` leva o cursor;
    - `KeywordCase` reaproveita `sql::complete::KeywordCase`, e `Preserve` significa "não mexer".
13. **Vim:**
    - `Operator::Format` (tecla `=`);
    - `VimOutcome::Format { lines: Option<std::ops::Range<usize>> }`, em que `None` é o arquivo inteiro;
    - `VimOutcome::Explain { analyze: bool }`.

    O app aplica a formatação. O vim grava `=…` como uma mudança, para o `.` repetir.
14. **Textos novos (pt-BR):**
    - paleta: `Explain`, `Explain analyze`, `Formatar SQL`;
    - aba e cabeçalho: `Plan`, `estimado`, `ANALYZE desfeito`, `plan {ms} ms`, `exec {ms} ms`;
    - colunas: `Operação`, `Objeto`, `Custo`, `Linhas`, `Loops`, `Tempo`, `%`;
    - rodapé da aba: `[r] texto  [v] detalhes  [y] copiar`;
    - notas: `o banco não mede o plano (sem ANALYZE)`, `versão sem FORMAT=TREE: só o texto`, `não consegui ler este plano`;
    - avisos: `o statement já é um EXPLAIN; rode com F5`;
    - confirmação: título `EXPLAIN ANALYZE`, texto `Estes statements vão rodar de verdade e ser desfeitos no fim:` e, no MySQL/MariaDB, `Tabelas não transacionais (MyISAM, MEMORY) não são desfeitas.`;
    - Output: `plano`;
    - formatar: `formatado`, `formatado; {n} statements não suportados ficaram como estavam`, `já está formatado`, `nada a formatar: statements não suportados`.

## Review Focus

1. **ANALYZE de escrita que falha ou é cancelado numa transação manual aberta.** Esperado: o dado escrito antes pelo usuário continua na transação, o do EXPLAIN some, e o `TX` não muda. Testes: `net_pg::analyze_write_inside_open_tx_keeps_user_write`, `net_pg::analyze_cancelled_is_undone`, `net_mysql::analyze_write_inside_open_tx_keeps_user_write` e `net_mysql::analyze_error_is_undone` (Task 5).
2. **SQL que o formatador pode quebrar:** `a - -1`, `x-->0` no MySQL, `$$` e `$tag$` com `;` dentro, `#` no MySQL e no PostgreSQL (operador), `E'\''`, comentário de linha no meio de uma lista, `/* */` aninhado, identificador entre aspas com espaço, caractere CJK. Esperado: saída aprovada pela verificação, ou o statement intacto. Testes: `format::tricky_inputs_pass_guard_or_stay` e `format::corpus_property` (Task 11/12).
3. **Arquivo grande e edições que viram o lexer de estado:** abrir uma string ou um `/*` no topo de um arquivo de 10 mil linhas, desfazer e refazer. Esperado: destaque certo em todo lugar e tecla rápida. Testes: `tokens::random_edits_match_full_tokenize` e `editor_bench::…` (Task 10).
4. **Plano de versão ou forma inesperada** (MySQL 9, coluna nova no JSON, operador TREE desconhecido). Esperado: a árvore com o que deu para ler, ou o texto bruto com a nota, nunca erro. Testes: `plan::mysql::unknown_operation_is_a_node`, `plan::postgres::extra_keys_go_to_props` e `plan::unreadable_falls_back_to_raw` (Tasks 2–4).
5. **Atalhos em conflito:** `Ctrl+E` com a lista do autocomplete aberta no insert do vim fecha a lista; com ela fechada, faz o EXPLAIN. `=` em visual block formata as linhas do bloco. `u` depois de formatar volta tudo. Testes: `completion_flow::ctrl_e_closes_list_else_explains` (Task 7), `vim_flow::format_operator_variants` (Task 14) e `app_flow::format_is_one_undo_step` (Task 13).

---

## File Structure

```
scripts/capture-plans.sh          # captura as fixtures de EXPLAIN — novo
tests/fixtures/plan/              # saídas reais por banco/versão/query — novo
src/plan/mod.rs                   # Plan, PlanNode, RawPlan, métricas, parse — novo
src/plan/postgres.rs, mysql.rs, mariadb.rs, sqlite.rs  # conversores — novo
src/db/mod.rs                     # Session::explain
src/db/postgres.rs, mysql.rs, sqlite.rs, net.rs  # EXPLAIN por banco, desfazer
src/db/types.rs                   # StatementKind::Explain
src/db/worker.rs                  # Explain, RunKind, SessionEvent::Plan
src/db/testing.rs                 # fake: planos
src/output.rs                     # "explain"
src/result.rs                     # ResultTab.plan, PlanTab
src/sql/statement.rs              # is_explain
src/app/plan.rs                   # Ctrl+E/Alt+E, confirmação, eventos — novo
src/app/exec.rs, keys.rs, mod.rs  # ligações
src/ui/plan_view.rs               # widget da aba Plan — novo
src/ui/result_panel.rs, modal.rs, output_panel.rs
src/sql/lexer.rs                  # LexState, tokenize_from
src/editor/buffer.rs              # changed_since
src/editor/tokens.rs              # TokenCache — novo
src/editor/view.rs                # usa o cache
src/app/tabs.rs, completion/keys.rs, draw.rs  # consumidores do cache
src/format/mod.rs, structure.rs, layout.rs, guard.rs  # formatador — novo
src/editor/editorconfig.rs        # max_line_length
src/config/settings.rs            # [format]
src/app/format.rs                 # formatar no app — novo
src/editor/vim/mod.rs, ops.rs     # =, <leader>f/e/E
README.md, docs/README.pt-BR.md, docs/ARCHITECTURE.md, CHANGELOG.md
tests/plan_flow.rs, format_flow.rs, editor_bench.rs, format_bench.rs  # novos
tests/net_pg.rs, net_mysql.rs, sqlite_driver.rs, worker.rs, app_flow.rs, vim_flow.rs, completion_flow.rs
```

---

### Task 1: Fixtures reais de EXPLAIN

**Modelo:** intermediário.

**Files:**
- Create: `scripts/capture-plans.sh`, `tests/fixtures/plan/{pg13,pg18,mysql80,mysql84,mariadb106,mariadb114,sqlite}/{query}.{estimate,analyze}.{json,txt}`, `tests/fixtures/plan/schema.sql`, `tests/fixtures/plan/README.md`

**Interfaces:**
- Produces: arquivos de fixture lidos pelas Tasks 2–4 com `include_str!`. Nomes de query: `join`, `aggregate_sort`, `subquery`, `cte`, `union`, `in_subquery` e `update`. O texto de cada arquivo é **exatamente** o que o driver vai receber: a célula única do PG/MySQL/MariaDB, e as linhas `id|parent|detail` do SQLite.

- [ ] **Step 1: Escrever `tests/fixtures/plan/schema.sql`.** Um schema portável com `customers`, `orders` e `order_items`, com FKs e índices, mais dados suficientes (algumas centenas de linhas por `INSERT … SELECT` ou CTE recursiva no dialeto de cada banco) para os planos terem joins de verdade. Ao lado, as 7 queries, uma por dialeto onde a sintaxe diferir.
- [ ] **Step 2: Escrever `scripts/capture-plans.sh`.** Sobe os serviços com o `compose.yaml` existente (os mesmos nomes do `it.sh`), carrega o schema e grava as saídas com o cliente do próprio container (`psql -At`, `mysql -N -r`, `mariadb -N -r`), de modo que o arquivo seja o texto bruto, sem escape. Para o SQLite, o script chama `cargo test --test sqlite_driver capture_sqlite_plans -- --ignored`: um teste `#[ignore]` novo em `tests/sqlite_driver.rs` que roda o schema e as queries com `sqlx` direto num arquivo temporário e grava as linhas `id|parent|detail`. Os ANALYZE de `update` rodam dentro de `BEGIN … ROLLBACK`.

  Comandos: PG `EXPLAIN (FORMAT JSON)` e `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)`; MySQL `EXPLAIN FORMAT=TREE` e `EXPLAIN ANALYZE`; MariaDB `EXPLAIN FORMAT=JSON` e `ANALYZE FORMAT=JSON`; SQLite `EXPLAIN QUERY PLAN`.
- [ ] **Step 3: Rodar** `scripts/capture-plans.sh` e conferir que existe um arquivo não vazio para cada combinação (o MySQL `update` ANALYZE pode ser um erro do servidor; nesse caso grava o erro em `.error.txt` e o README das fixtures diz isso).
- [ ] **Step 4: `tests/fixtures/plan/README.md`**: como recapturar e de que versão exata veio cada pasta (`SELECT version()`).
- [ ] **Step 5: Commit e push** `test(plan): capture real EXPLAIN outputs from the server matrix`.

---

### Task 2: `plan`: tipos, métricas e PostgreSQL

**Modelo:** forte.

**Files:**
- Create: `src/plan/mod.rs`, `src/plan/postgres.rs`
- Modify: `src/lib.rs`
- Test: `src/plan/mod.rs`, `src/plan/postgres.rs`

**Interfaces:**
- Produces (decisões 1–3 e design §6.2):

```rust
pub struct Plan { pub roots: Vec<PlanNode>, pub analyzed: bool, pub planning_ms: Option<f64>,
                  pub execution_ms: Option<f64>, pub raw: RawPlan, pub notes: Vec<PlanNote> }
pub struct PlanNode { pub operation: String, pub object: Option<String>, pub cost: Option<Cost>,
                      pub est_rows: Option<f64>, pub actual: Option<Actual>,
                      pub props: Vec<(String, String)>, pub children: Vec<PlanNode> }
pub struct Cost { pub startup: Option<f64>, pub total: f64 }
pub struct Actual { pub rows: f64, pub loops: u64, pub total_ms: Option<f64> }
pub fn parse(raw: RawPlan) -> Plan;
impl PlanNode { pub fn self_ms(&self) -> Option<f64>; pub fn self_cost(&self) -> Option<f64>;
                pub fn misestimated(&self) -> bool; }
impl Plan { pub fn hottest(&self) -> Option<Vec<usize>>; pub fn share(&self, node: &PlanNode) -> Option<f64>;
            pub fn node(&self, path: &[usize]) -> Option<&PlanNode>; }
```

  Todos derivam `Debug`, `Clone` e `PartialEq`. `parse` despacha por `raw.format`; nesta task só `PostgresJson` está implementado, e os outros devolvem `Unreadable` até as Tasks 3–4.

- [ ] **Step 1: Escrever os testes**
  - `plan::self_metrics`: uma árvore montada à mão (pai 10 ms com filhos 3 ms e 4 ms) dá `self_ms` 3. Um filho maior que o pai (arredondamento) dá piso 0. Com custo, idem.
  - `plan::hottest_prefers_time_then_cost`: com `actual`, o maior `self_ms` vence; sem `actual`, o maior `self_cost`; num empate fica o primeiro na ordem da árvore.
  - `plan::misestimated_at_tenfold`: est 10 e real 100 → `true`; est 10 e real 99 → `false`; est 0 e real 10 → `true` (o piso é 1); sem `actual` → `false`.
  - `plan::share_sums_to_one`: a soma de `share` de todos os nós ≈ 1.
  - `plan::unreadable_falls_back_to_raw`: `PostgresJson` com texto `"oops"` → `roots` vazio, `notes == [Unreadable]` e `raw.text` intacto.
  - `plan::postgres::parses_matrix_fixtures`: para cada fixture `pg13`/`pg18`, estimada e ANALYZE: há raiz, `analyzed` bate com o arquivo, a operação da raiz é a esperada, por exemplo `"Hash Join (Inner)"` em `join` (conferir no arquivo), e `Actual.total_ms == Actual Total Time × Actual Loops`.
  - `plan::postgres::object_and_props`: um nó `Index Scan` dá o objeto `"idx_name on orders o"`; `Index Cond` e `Filter` aparecem em `props`; `Plans` não aparece em `props`.
  - `plan::postgres::extra_keys_go_to_props`: uma chave desconhecida vai para `props`, com o valor JSON em texto.
  - `plan::postgres::subplans_and_initplans`: `Parent Relationship` `SubPlan`/`InitPlan` aparece na operação (`"Seq Scan [SubPlan]"`).
- [ ] **Step 2: Rodar** `cargo test plan::` → FAIL.
- [ ] **Step 3: Implementar.** Operação = `Node Type` mais `(Join Type)` em joins, `(Strategy)` em agregações e `[Parent Relationship]` quando for `SubPlan`/`InitPlan`. Objeto = `Index Name on Relation Name Alias`, sem as partes ausentes. O alias só aparece quando difere da relação. `Planning Time`/`Execution Time` vão para o `Plan`.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(plan): neutral plan tree, derived metrics and the PostgreSQL converter`.

---

### Task 3: Conversor do MySQL `FORMAT=TREE`

**Modelo:** forte.

**Files:**
- Create: `src/plan/mysql.rs`
- Modify: `src/plan/mod.rs`
- Test: `src/plan/mysql.rs`

**Interfaces:**
- Consumes: os tipos da Task 2.
- Produces: `parse` trata `MysqlTree` (árvore) e `MysqlJson` (sempre `roots` vazio + `NoTree`).

- [ ] **Step 1: Escrever os testes**
  - `plan::mysql::parses_matrix_fixtures`: `mysql80`/`mysql84`, estimada e ANALYZE. A profundidade sai da indentação (4 espaços por nível depois de `-> `). `cost`/`rows` saem de `(cost=… rows=…)`. `actual` sai de `(actual time=a..b rows=r loops=l)`, com `total_ms = b × l`.
  - `plan::mysql::objects`: `Table scan on o` → operação `Table scan`, objeto `o`. `Index lookup on c using PRIMARY (id=o.customer_id)` → objeto `c (PRIMARY)` e a condição em `props` (`"condition"`). `Filter: (o.total > 100)` → operação `Filter`, condição em `props`. `Nested loop inner join` → sem objeto.
  - `plan::mysql::continuation_lines`: uma operação que se estende por mais de uma linha (sem `-> `) é juntada ao nó anterior.
  - `plan::mysql::unknown_operation_is_a_node`: `-> Frobnicate widgets  (cost=1 rows=2)` → um nó com essa operação, sem objeto.
  - `plan::mysql::never_executed`: `(never executed)` → `actual` com `rows 0`, `loops 0` e sem tempo.
  - `plan::mysql::json_is_text_only`: `MysqlJson` → `roots` vazio e `notes` com `NoTree`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** Um parser de linhas com uma pilha por profundidade. As formas reconhecidas para o objeto ficam numa tabela (`Table scan on`, `Index scan on`, `Index lookup on`, `Index range scan on`, `Single-row index lookup on`, `Covering index … on`, `Full-text index search on`), e o que não casa vai inteiro para a operação.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(plan): MySQL FORMAT=TREE converter`.

---

### Task 4: Conversores do MariaDB JSON e do SQLite

**Modelo:** forte.

**Files:**
- Create: `src/plan/mariadb.rs`, `src/plan/sqlite.rs`
- Modify: `src/plan/mod.rs`
- Test: os dois arquivos

**Interfaces:**
- Consumes: os tipos da Task 2.
- Produces: `parse` trata `MariadbJson` e `SqliteRows`. Mais `pub fn sqlite_tree_text(raw: &str) -> String`: a árvore no estilo do `sqlite3` (`QUERY PLAN`, `|--`, `` `-- ``) para o texto bruto.

- [ ] **Step 1: Escrever os testes**
  - `plan::mariadb::parses_matrix_fixtures`: `mariadb106`/`mariadb114`, estimada e ANALYZE. `query_block` é a raiz. Um `nested_loop` com N tabelas vira o nó `"Nested loop"` com N filhos, na ordem. `filesort`/`temporary_table`/`read_sorted_file` são nós que envolvem o que contêm. `subqueries` e `union_result` são filhos.
  - `plan::mariadb::table_node`: `table` → operação = `access_type`, objeto = `table_name (key)`, `est_rows = rows`, `actual = r_rows/r_loops/r_total_time_ms`. `attached_condition`, `filtered`, `r_filtered` e `used_key_parts` vão para `props`.
  - `plan::mariadb::execution_time`: com ANALYZE, `execution_ms = query_block.r_total_time_ms`.
  - `plan::sqlite::tree_by_parent`: as linhas `2|0|SCAN o`, `5|0|SEARCH c USING INTEGER PRIMARY KEY (rowid=?)` e `9|0|USE TEMP B-TREE FOR ORDER BY` dão 3 raízes. Uma linha com `parent` de outra vira filha dela. `SCAN o` → objeto `o`.
  - `plan::sqlite::tree_text_like_cli`: `sqlite_tree_text` da fixture bate com a saída esperada, escrita no teste.
  - `plan::sqlite::no_analyze_note`: com `raw.analyzed == false` e a nota `NoAnalyze` presente no `RawPlan`, a nota passa para o `Plan`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(plan): MariaDB JSON and SQLite query plan converters`.

---

### Task 5: `Session::explain` nos drivers, com o ANALYZE desfeito

**Modelo:** forte.

**Files:**
- Modify: `src/db/mod.rs`, `src/db/types.rs`, `src/db/postgres.rs`, `src/db/mysql.rs`, `src/db/sqlite.rs`, `src/db/net.rs`, `src/db/testing.rs` (só para compilar: `explain` devolve um plano falso fixo), `src/output.rs`
- Test: `tests/net_pg.rs`, `tests/net_mysql.rs`, `tests/sqlite_driver.rs`, `src/output.rs`

**Interfaces:**
- Consumes: `RawPlan`, `PlanFormat` e `PlanNote` (Task 2).
- Produces:
  - `async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError>` no trait `Session`, com o contrato do design §6.3;
  - `StatementKind::Explain`, gravado no histórico como `"explain"` e lido de volta;
  - as arms novas nos `match` exaustivos dos drivers (`Explain` não devolve linhas).

- [ ] **Step 1: Escrever os testes**
  - `net_pg::explain_estimate_and_analyze`: as duas formas dão `PostgresJson`, com `analyzed` certo, e `plan::parse` dá raiz.
  - `net_pg::analyze_write_is_undone`: `explain("update t set v = 'x'", true)` em autocommit → os dados não mudaram e `tx_state()` é `Idle`.
  - `net_pg::analyze_write_inside_open_tx_keeps_user_write`: modo manual, `insert` do usuário, depois o ANALYZE de um `delete` → o `insert` continua visível na transação, o `delete` não aconteceu e `tx_state()` é `Open`. Depois de `rollback()` o `insert` some.
  - `net_pg::analyze_error_is_undone`: o ANALYZE de `update t set v = 1/0` → `Err`, e o estado da transação é o de antes (autocommit: `Idle`; tx aberta: `Open`, ainda utilizável). Só se o servidor marcar a transação como abortada, pela semântica do PG, o estado é `Failed`, e o teste afirma o que o servidor informa.
  - `net_pg::analyze_cancelled_is_undone`: o ANALYZE de `update t set v = v where pg_sleep(5) is not null` cancelado pelo `cancel_handle()` 200 ms depois → `Err(Cancelled)` e dados intactos.
  - `net_pg::explain_error_position_is_relative_to_sql`: `explain("select nope from t", false)` → a posição do erro aponta para `nope` dentro do `sql` original.
  - `net_mysql::…` os mesmos cinco, com `START TRANSACTION`/`SAVEPOINT`, mais `net_mysql::format_by_version`: MySQL 8.0/8.4 → `MysqlTree`; MariaDB → `MariadbJson`. A regra de versão (design §6.3) é testada à parte por uma função pura `mysql::explain_form(version: &ServerVersion, analyze: bool) -> (String, PlanFormat, Vec<PlanNote>)` (prefixo do statement), com 8.0.15, 8.0.16, 8.0.17, 8.0.18 e MariaDB 10.6.
  - `sqlite_driver::explain_query_plan`: `SqliteRows` com uma linha por nó e `analyze = true` → `analyzed == false` e nota `NoAnalyze`, sem executar nada (um `delete` analisado não apaga).
  - `output::explain_kind_round_trips`: `"explain"` ↔ `StatementKind::Explain`.
- [ ] **Step 2: Rodar** `cargo test` e `scripts/it.sh …` → FAIL.
- [ ] **Step 3: Implementar.**
  - **Envolver** (PG): se `tx_state()` estiver aberto, `SAVEPOINT dbtui_explain`, o EXPLAIN, `ROLLBACK TO SAVEPOINT dbtui_explain` e `RELEASE SAVEPOINT dbtui_explain`; senão, `BEGIN`, o EXPLAIN e `ROLLBACK`.
  - **Envolver** (MySQL/MariaDB): `START TRANSACTION … ROLLBACK` **só** com autocommit ligado e sem transação aberta. Em qualquer outro caso, `SAVEPOINT`. Um `START TRANSACTION` com transação aberta confirmaria a transação.
  - **Desfazer** numa função (`net.rs`) chamada em toda saída. O resultado do EXPLAIN só é devolvido depois dela. Se o desfazer falhar, o erro do desfazer é o que volta. Os statements internos não passam pelo rastreador de transação (`db::tx`); o estado rastreado é restaurado ao de antes.
  - **Cancelamento** usa o `cancel_handle()` da sessão como em `execute`.
  - **SQLite** lê as linhas do `EXPLAIN QUERY PLAN` (`id|parent|detail`).
- [ ] **Step 4: Rodar** a lista do Global Constraints com o `it.sh` → limpo.
- [ ] **Step 5: Commit e push** `feat(db): Session::explain with ANALYZE always rolled back`.

---

### Task 6: `Explain` no worker

**Modelo:** forte.

**Files:**
- Modify: `src/db/worker.rs`, `src/db/testing.rs`
- Test: `tests/worker.rs`, `tests/common/fake_session.rs`

**Interfaces:**
- Consumes: `Session::explain` (Task 5) e `plan::parse` (Task 2).
- Produces: a decisão 4 (`SessionCommand::Explain`, `SessionEvent::Plan` e `pub enum RunKind`), mais o fake de `db::testing` com `plan` configurável e um `explain` que pode esperar e ser cancelado, como o `execute` falso.

- [ ] **Step 1: Escrever os testes**
  - `worker::explain_emits_started_plan_done`: 2 statements → `Started`, `Plan`, `Done` (`kind Explain`), duas vezes, na ordem.
  - `worker::explain_failure_skips_rest`: o primeiro falha → `Failed`, e o segundo não começa.
  - `worker::explain_cancel`: um `Cancel` durante um `explain` lento → `Failed { Cancelled }`, depois do retorno do driver (o fake confirma que `explain` terminou antes do evento).
  - `worker::execute_supersedes_explain` e `worker::explain_supersedes_pending_page`: as duas direções da substituição. Uma página pendente de SELECT é descartada sem relatório, como hoje.
  - `worker::explain_queues_metadata_and_tx`: `LoadMetadata`/`Commit` recebidos durante o EXPLAIN são servidos depois.
  - `worker::close_during_explain_waits_for_driver`: `Close` durante o EXPLAIN → o worker cancela e espera o driver voltar antes de soltar a sessão.
  - O módulo de doc do `worker.rs` descreve o protocolo do `Explain`.
- [ ] **Step 2: Rodar** `cargo test --test worker` → FAIL.
- [ ] **Step 3: Implementar.** O `serve` passa a guardar `(run_id, statements, RunKind)`. Para `RunKind::Explain`, cada statement corre `session.explain(sql, analyze)` num `select!` contra os comandos, com a mesma `Cancels`: `Cancel` → `cancels.send()` e segue esperando; `Execute`/`Explain` → idem, lembrando o novo run; `Close` → idem e termina; `FetchMore`/`ConfirmAbortTx` → ignorados; o resto vai para a fila. Depois do driver: `plan::parse`, `Plan`, `Done` ou `Failed`, `cancels.settle()` e `after_statement` (que reporta `TxState`/`DatabaseChanged`, como numa query).
- [ ] **Step 4: Rodar** a lista do Global Constraints com o `it.sh` → limpo.
- [ ] **Step 5: Commit e push** `feat(worker): Explain runs with plans parsed off the UI thread`.

---

### Task 7: EXPLAIN no app

**Modelo:** forte (mexe no fluxo de execução, `app/exec.rs`).

**Files:**
- Create: `src/app/plan.rs`
- Modify: `src/app/exec.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/result.rs`, `src/sql/statement.rs`, `src/ui/modal.rs`, `src/ui/output_panel.rs`, `src/ui/result_panel.rs` (só o título `Plan`), `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `tests/plan_flow.rs` (novo), `tests/completion_flow.rs`, `src/sql/statement.rs`

**Interfaces:**
- Consumes: as Tasks 5–6.
- Produces:
  - `Action::Explain` (`Ctrl+E`) e `Action::ExplainAnalyze` (`Alt+E`), no mesmo escopo de `Action::Run`, com as entradas na paleta;
  - `App::explain(&mut self, analyze: bool)`;
  - `App::run_active(&mut self, consent: RunConsent, kind: RunKind)` (`execute` passa `RunKind::Query`);
  - `RunConsent.analyze: Option<Vec<String>>` e `Modal::ConfirmAnalyze { tab: u64, items: Vec<String>, production: bool, mysql: bool }` com `ModalAction::RunAnalyze`;
  - `PendingRun.kind: RunKind`;
  - `sql::statement::is_explain(sql: &str, dialect: Dialect) -> bool`: primeira palavra `EXPLAIN`, `DESCRIBE` ou `DESC`, ou `ANALYZE` no MySQL;
  - `ResultTab.plan` e `PlanTab` (decisão 7).

- [ ] **Step 1: Escrever os testes**
  - `statement::is_explain_cases`: `explain select 1`, `DESCRIBE t` e `analyze select 1` (MySQL) → `true`; `analyze t` (PG, comando de estatística) → `false`; `select 1` → `false`.
  - `plan_flow::ctrl_e_shows_plan_tab`: com o fake, `Ctrl+E` em `select 1` → a aba de resultado com `plan`, o título `Plan`, o histórico com `kind Explain` e o Output com `plano`.
  - `plan_flow::analyze_write_asks_then_runs`: `Alt+E` em `delete from t` → `Modal::ConfirmAnalyze` com o item. `Enter` confirma e o fake recebe `explain(…, true)`. Com `Esc`, nada é enviado.
  - `plan_flow::analyze_select_does_not_ask` e `plan_flow::plain_explain_never_asks`, este numa conexão `production` com `delete` sem `WHERE`.
  - `plan_flow::already_explain_is_refused`: `Ctrl+E` em `explain select 1` → aviso na barra e nenhum comando enviado.
  - `plan_flow::no_connection_opens_picker` e `plan_flow::f9_cancels_explain`.
  - `plan_flow::error_goes_to_position`: o fake falha com posição 7 em `select nope` → `Enter` no Output leva o cursor para `nope`.
  - `completion_flow::ctrl_e_closes_list_else_explains`: no insert do vim com a lista aberta, `Ctrl+E` fecha a lista e não envia nada; com a lista fechada, envia `Explain`.
  - `readme_shortcuts*` passam com as linhas novas.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - `run_active` envia `Execute` ou `Explain` pelo `kind`.
  - A confirmação do ANALYZE substitui a de produção nesse caminho. Itens = statements cujo `classify` não é `Select`.
  - `statement_event` trata `SessionEvent::Plan`: cria ou preenche a aba com `PlanTab` e põe o título.
  - O Output mostra `plano` para `StatementKind::Explain`.
  - O título da aba de resultado com plano é `Plan`, e o corpo só é desenhado de verdade na Task 8.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(app): Ctrl+E explains and Alt+E analyzes the statement under the cursor`.

---

### Task 8: A aba Plan

**Modelo:** intermediário.

**Files:**
- Create: `src/ui/plan_view.rs`
- Modify: `src/result.rs` (navegação do `PlanTab`), `src/ui/result_panel.rs`, `src/ui/modal.rs` (detalhes), `src/app/keys.rs` (`PanelScope::Plan` e ações), `src/app/results.rs` ou `src/app/plan.rs`, `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/result.rs`, `src/ui/plan_view.rs` (snapshots), `tests/plan_flow.rs`

**Interfaces:**
- Consumes: `Plan` e as métricas (Task 2) e `ResultTab.plan` (Task 7).
- Produces:
  - `PlanTab::rows(&self) -> Vec<PlanRow>` (nós visíveis com caminho e profundidade);
  - `PlanTab::move_by(&mut self, d: isize)`, `collapse(&mut self)` (ou vai ao pai), `expand(&mut self)`, `toggle(&mut self)`, `toggle_raw(&mut self)`, `home`/`end`/`page`;
  - `PlanTab::raw_text(&self) -> String`: JSON indentado com `serde_json::to_string_pretty` para os formatos JSON, o texto TREE como está e `plan::sqlite_tree_text` para o SQLite;
  - `PlanView` (`StatefulWidget` sobre `PlanTab`);
  - as ações `PlanToggle` (`Enter`), `PlanCollapse` (`←`/`h`), `PlanExpand` (`→`/`l`), `PlanDetails` (`v`), `PlanRaw` (`r`) e `PlanCopyRaw` (`y`) no escopo `PanelScope::Plan`. A navegação (`↑↓ jk PgUp PgDn Home End gg G`) reaproveita as ações da grade.

- [ ] **Step 1: Escrever os testes**
  - `result::plan_tab_navigation`: colapsar esconde os filhos; `←` num nó já recolhido vai ao pai; `→` expande; o cursor nunca sai da lista; `toggle_raw` mantém o cursor.
  - `result::raw_text_per_format`: PG → JSON indentado; MySQL → o texto TREE; SQLite → a árvore do CLI.
  - Snapshots `plan_view::{estimated_80, analyzed_80, analyzed_120, unreadable_raw, details_modal}`. O nó mais caro tem o estilo de destaque do tema em toda a linha, e a célula mal estimada tem a cor de aviso. Em 80 colunas somem loops, objeto e custo, nessa ordem (design §6.5). O cabeçalho do título mostra o modo e os totais. Um plano ilegível abre no texto bruto com a nota.
  - `plan_flow::plan_keys`: `v` abre o modal com as `props`; `y` copia o texto bruto (clipboard `osc52` de teste); `r` alterna; `[`/`]` trocam de aba; `e` e `/` da grade não fazem nada numa aba Plan.
  - `readme_shortcuts*` passam.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** As cores vêm do tema existente (destaque = a cor de seleção ou de aviso que o tema já tem). Os números são formatados com no máximo 2 casas e com milhar em `k`/`M` acima de 10 mil.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(ui): Plan tab with collapsible tree, hottest node and raw text`.

---

### Task 9: Lexer retomável

**Modelo:** forte.

**Files:**
- Modify: `src/sql/lexer.rs`, `src/sql/mod.rs`
- Test: `src/sql/lexer.rs`

**Interfaces:**
- Produces: a decisão 9. As variantes do `LexState` cobrem: comentário de bloco (com profundidade, porque o PostgreSQL aninha), string/identificador entre aspas (o byte da aspa e se `\` escapa) e `$tag$` (a tag). O que mais o lexer precisar para continuar no meio de um token também entra.

- [ ] **Step 1: Escrever os testes**
  - `lexer::resume_equals_whole`: para cada texto de um corpus (os testes atuais do lexer, as fixtures do M6, strings e comentários de várias linhas, `$a$…$a$` com `$b$` dentro, `E'\'…'`, `/* /* */ */`, `#` e `--x` no MySQL) e para **todo** ponto de corte em fronteira de char, `tokenize_from(a, d, Normal)` seguido de `tokenize_from(b, d, state)`, com os offsets de `b` deslocados e os tokens vizinhos do mesmo tipo juntados quando atravessam o corte, é igual a `tokenize(a + b, d)`. Vale para os 4 dialetos.
  - `lexer::state_after_line`: o estado no fim de `"select 'abc"` é o de string com `'`; o de `"/* x"` é comentário com profundidade 1; o de `"$fn$ body"` é dollar com tag `fn`.
  - Os testes atuais do lexer continuam iguais.
- [ ] **Step 2: Rodar** `cargo test lexer::` → FAIL.
- [ ] **Step 3: Implementar.** Toda decisão que olha para fora do token atual (design §6.8: `E''`, `$1` contra `$tag$`, `--` do MySQL, `::`) tem de caber na linha ou estar no estado. Em especial, a regra do `--` do MySQL olha o byte seguinte, que está na mesma linha ou é o `\n`. Conferir isso no código e comentar no `LexState`.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `refactor(sql): resumable lexer state`.

---

### Task 10: Cache de tokens e consumidores

**Modelo:** forte.

**Files:**
- Create: `src/editor/tokens.rs`, `tests/editor_bench.rs`
- Modify: `src/editor/buffer.rs`, `src/editor/view.rs`, `src/editor/mod.rs`, `src/app/tabs.rs`, `src/app/draw.rs`, `src/app/exec.rs` (`statements_to_run`, `failure_status`), `src/app/completion/keys.rs` (`analyze_at`, `statement_range`)
- Test: `src/editor/tokens.rs`, `src/editor/buffer.rs`, `src/editor/view.rs`

**Interfaces:**
- Consumes: `tokenize_from`/`LexState` (Task 9).
- Produces:
  - `Buffer::changed_since` e `Changed` (decisão 10);
  - `TokenCache::new()`;
  - `TokenCache::sync(&mut self, buf: &Buffer, dialect: Dialect)`;
  - `TokenCache::tokens_in_lines(&self, buf: &Buffer, lines: Range<usize>) -> Vec<Token>`: offsets absolutos em bytes, tokens que atravessam linhas juntados, exatamente como `tokenize` do texto inteiro restrito às linhas;
  - `TokenCache::statement_at(&self, buf: &Buffer, offset: usize) -> Option<Range<usize>>`, igual a `sql::statement_at(&buf.text(), offset, d)`;
  - `EditorTab.tokens` e `EditorTab::sync_tokens` (decisão 11);
  - `EditorView` recebe `tokens: &TokenCache`, e `EditorViewState` perde `tokens`, `tokens_version` e `tokens_dialect`.

- [ ] **Step 1: Escrever os testes**
  - `buffer::changed_since_reports_lowest_line`: duas edições nas linhas 5 e 2 desde a versão `v` → `FromLine(2)`. Mais de 64 versões depois → `Everything`. Sem edição → `Nothing`. Desfazer e refazer também contam.
  - `tokens::random_edits_match_full_tokenize`: com semente fixa, 2 mil edições aleatórias (inserir e apagar texto com `'`, `"`, `` ` ``, `/*`, `*/`, `$a$`, `--`, `\n`, `;` e linhas em branco; desfazer; refazer), em cada dialeto. Depois de cada `sync`, `tokens_in_lines(0..n)` == `tokenize(&buf.text(), d)` e, num offset aleatório, `statement_at` == o `sql::statement_at` antigo.
  - `tokens::dialect_change_rebuilds`.
  - `view::uses_cache_tokens`: o destaque de um buffer com tab, caractere largo e rolagem horizontal juntos é o mesmo de antes (snapshot; pendência do M2).
  - Os testes atuais de `completion_flow` e de execução (`statements_to_run`, `failure_status_has_line_and_column`) continuam passando.
  - `editor_bench::keystroke_in_ten_thousand_lines_under_budget` (`#[ignore]`): arquivo de 10 mil linhas (~1 MB, SQL variado). Para 1000 teclas em pontos aleatórios, `sync` + `statement_at` têm mediana ≤ 1 ms e p99 ≤ 5 ms (release).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** A sincronização vai até o estado no início de uma linha posterior à edição coincidir com o guardado; daí em diante, só desloca. O `analyze_at` do autocomplete copia só o texto do statement (não o buffer), remove a seleção dentro dele e calcula os mesmos intervalos de antes. `statement_range`/`continues` usam o cache. Nada no caminho de uma tecla chama `Buffer::text()`.
- [ ] **Step 4: Rodar** a lista do Global Constraints e o bench em release (`cargo test --release --test editor_bench -- --ignored --nocapture`) → limpo e dentro do orçamento.
- [ ] **Step 5: Commit e push** `perf(editor): incremental per-line token cache for highlighting, runs and completion`.

---

### Task 11: Formatador: API, verificação, espaços, caixa e statements

**Modelo:** forte.

**Files:**
- Create: `src/format/mod.rs`, `src/format/structure.rs`, `src/format/guard.rs`
- Modify: `src/lib.rs`
- Test: `src/format/*.rs`

**Interfaces:**
- Consumes: `tokenize`, `split_statements` e `KeywordCase`.
- Produces: a decisão 12. Nesta task, o layout é **plano**: cada cláusula de topo (design §6.6.1) numa linha, sem quebra por largura (a Task 12 traz o motor). Também a função de cada token dentro da estrutura (`structure.rs`), que a Task 12 consome: statements, cláusulas, listas por vírgula, grupos de parênteses (subquery, chamada de função, lista), condições `AND`/`OR`, `CASE` e átomos.

- [ ] **Step 1: Escrever os testes**
  - `guard::rejects_token_changes`: trocar, juntar ou remover um token, mudar a caixa de um identificador ou criar `--` de `- -` → recusado. Mudar só o espaço em branco ou a caixa de uma palavra-chave → aceito. Mudar o número de statements → recusado.
  - `format::spacing`: `select a,b from t where x=1and(y>2)` → `SELECT a, b\nFROM t\nWHERE x = 1 AND (y > 2)`. `f ( a )` → `f(a)`. `a . b`/`a::int` → `a.b`/`a::int`. `- 1` unário → `-1`. Um operador binário tem um espaço de cada lado.
  - `format::keyword_case_name_positions`: com `Upper`, `select t.select, left(x, 1), count(*) as "from" from user u join view v on true` → só as palavras-chave em posição de palavra-chave sobem. `left(`, os nomes depois de `.`, de `AS` e de `FROM`/`JOIN` mantêm a caixa (um teste por posição do design §6.6.3). Com `Preserve`, nada muda; com `Lower`, desce.
  - `format::statements_and_separators`: `select 1;select 2` com `lines_between_statements = 1` → `SELECT 1;\n\nSELECT 2`. Com 0 → `SELECT 1;\nSELECT 2`. Dois statements **sem** `;` separados por linha em branco continuam separados por pelo menos uma linha em branco, mesmo com 0.
  - `format::unsupported_statements_untouched`: `alter table t add column x int` e `create function f() … $$ … $$` ficam byte a byte, inclusive a caixa, e `skipped` conta cada um.
  - `format::comments_kept`: `--` no fim de uma linha, `/* */` no meio, comentário sozinho numa linha antes de `FROM` e `#` no MySQL: todos preservados, na mesma ordem, e o `--` sempre termina a linha.
  - `format::final_newline_as_original`.
  - `format::map_offset_follows_tokens`: um cursor no meio de `custom|er_id` continua no mesmo ponto do token depois de formatar; um cursor entre tokens fica entre os mesmos tokens.
  - `format::tricky_inputs_pass_guard_or_stay` (Review Focus 2): cada entrada dá uma saída que passa no guard, ou a entrada inalterada.
  - `format::base_indent`: `base_indent = "    "` prefixa toda linha **criada** pelo formatador e nunca o interior de strings ou comentários de várias linhas.
- [ ] **Step 2: Rodar** `cargo test format::` → FAIL.
- [ ] **Step 3: Implementar.** A verificação roda por statement no fim de `format`. Um statement recusado volta ao texto original.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(format): SQL formatter core with token guard, spacing and keyword case`.

---

### Task 12: Formatador: layout compacto por largura

**Modelo:** forte.

**Files:**
- Create: `src/format/layout.rs`, `tests/format_bench.rs`
- Modify: `src/format/mod.rs`, `src/format/structure.rs`
- Test: `src/format/layout.rs`, `src/format/mod.rs`

**Interfaces:**
- Consumes: a estrutura da Task 11.
- Produces: `format` com o motor "cabe ou quebra" (design §6.6.1–§6.6.2), usando `max_line_length` (`None` = listas nunca quebram) e `indent`.

- [ ] **Step 1: Escrever os testes** (tabela entrada → saída esperada, com espaços e com tab):
  - `layout::compact_fits`: a query do design §6.6.1 cabe em 120 e sai exatamente como no exemplo.
  - `layout::select_list_breaks_one_per_line`: em 40 colunas, a lista do `SELECT` vira um item por linha, indentado um nível, com a vírgula no fim.
  - `layout::conditions_break_before_and_or`: um `WHERE` longo quebra antes de cada `AND`/`OR` de topo, um nível adentro. Um `AND` dentro de parênteses não quebra se o grupo couber.
  - `layout::join_on_moves_down`: `JOIN … ON …` maior que a largura → `ON` na linha seguinte, um nível adentro.
  - `layout::subquery_block`: uma subquery que não cabe abre um bloco indentado com as próprias cláusulas, e o `)` volta ao nível de quem abriu. Uma que cabe fica inline.
  - `layout::function_and_in_lists`, `layout::case_breaks`, `layout::values_tuples`, `layout::create_table_columns`, `layout::insert_select_update_delete`, `layout::cte_and_union`.
  - `layout::width_counts_tabs_and_cjk`: com `indent_style = tab` e `tab_width = 8`, a largura conta 8 por tab; `名前` conta 4.
  - `layout::line_comment_forces_break`: um grupo com `--` dentro sempre quebra.
  - `layout::no_limit`: com `max_line_length = None` as listas não quebram, mas as cláusulas continuam em linhas próprias.
  - `format::idempotent`: para todo o corpus de testes, `format(format(x)) == format(x)`.
  - `format::corpus_property` (Review Focus 2): para o corpus (fixtures do M6, testes do lexer, as queries das fixtures de plano, mais 30 statements reais por dialeto escritos no teste), a saída passa no guard e o número de statements não muda.
  - `format_bench::ten_thousand_lines_under_budget` (`#[ignore]`): < 100 ms em release.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** O motor é o de Wadler/Oppen: grupos com forma plana e forma quebrada, e a decisão de cada grupo pela largura restante da linha. A largura usa `unicode-width` e o `tab_width`.
- [ ] **Step 4: Rodar** a lista do Global Constraints e o bench → limpo.
- [ ] **Step 5: Commit e push** `feat(format): compact layout that breaks only what does not fit`.

---

### Task 13: Formatar no app, `[format]` e `max_line_length`

**Modelo:** intermediário.

**Files:**
- Create: `src/app/format.rs`, `tests/format_flow.rs`
- Modify: `src/editor/editorconfig.rs`, `src/config/settings.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/app/files.rs` (resolver no "Salvar como", se ainda não fizer), `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/editor/editorconfig.rs`, `src/config/settings.rs`, `tests/format_flow.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `format::format` e `format::map_offset` (Tasks 11–12).
- Produces:
  - `EditorSettings.max_line_length: Option<usize>`;
  - `pub struct FormatSettings { keyword_case: KeywordCase, lines_between_statements: usize, max_line_length: usize }` em `Settings.format`, com os padrões e intervalos das Global Constraints;
  - `Action::Format` com `Ctrl+Alt+L` e `Alt+Shift+F`, no escopo do editor, mais a entrada na paleta;
  - `App::format_active(&mut self, lines: Option<Range<usize>>)` (usado também pelo vim na Task 14).

- [ ] **Step 1: Escrever os testes**
  - `editorconfig::max_line_length`: `max_line_length = 80` → `Some(80)`; `off` → `None`; sem a propriedade → o `[format]` do `config.toml` (o app decide; o `resolve` devolve `None` e um flag ou `Option<Option<usize>>`, à escolha do implementador, documentado).
  - `settings::format_table`: os padrões; um valor fora do intervalo → aviso e padrão, como nas outras seções.
  - `format_flow::whole_file_without_selection`, `format_flow::selection_extends_to_lines`, `format_flow::base_indent_of_first_line`.
  - `app_flow::format_is_one_undo_step` (Review Focus 5): formatar e depois `Ctrl+Z` → o texto de antes, com o cursor no mesmo lugar.
  - `format_flow::cursor_stays_on_token`.
  - `format_flow::messages`: `formatado`, a contagem de não suportados, `já está formatado`, `nada a formatar…`.
  - `format_flow::console_uses_config_defaults` e `app_flow::save_as_resolves_editorconfig_again` (pendências do M2).
  - `readme_shortcuts*` passam.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** O texto é trocado só no trecho entre a primeira e a última diferença (`Buffer::replace_chars`), dentro de `begin_group`/`end_group`. Uma aba sem conexão formata com `Dialect::Generic`.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(app): format SQL with Ctrl+Alt+L or Alt+Shift+F, honoring .editorconfig`.

---

### Task 14: Vim: `=`, `<leader>f`, `<leader>e`, `<leader>E`

**Modelo:** forte.

**Files:**
- Modify: `src/editor/vim/mod.rs`, `src/editor/vim/ops.rs`, `src/editor/vim/visual.rs`, `src/editor/vim/block.rs`, `src/app/vim.rs`, `src/app/keys.rs` (ajuda do vim), `README.md`, `docs/README.pt-BR.md`
- Test: `src/editor/vim/tests.rs`, `tests/vim_flow.rs`

**Interfaces:**
- Consumes: `App::format_active` (Task 13) e `App::explain` (Task 7).
- Produces: a decisão 13.

- [ ] **Step 1: Escrever os testes**
  - `vim::tests::format_operator_ranges`: na tabela "estado + teclas → `VimOutcome`": `==` → `Format { lines: Some(l..l+1) }`; `3==` → 3 linhas; `=ip` → as linhas do parágrafo; `=G`/`=gg`; `V` + `j` + `=` → as linhas da seleção; visual block + `=` → as linhas do bloco; `<Space>f` sem seleção → `Format { lines: None }`; `<Space>e` → `Explain { analyze: false }`; `<Space>E` → `Explain { analyze: true }`; `<Space>r` continua `Run`.
  - `vim_flow::format_operator_variants` (Review Focus 5): no app, `=ip` formata o statement; `.` repete em outro parágrafo; `u` desfaz cada uma de uma vez.
  - `vim_flow::leader_explain`: `<Space>e` envia `Explain` no fake.
  - `readme_shortcuts*` passam (o README lista as teclas do vim).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(vim): = operator, <leader>f to format and <leader>e/E to explain`.

---

### Task 15: Verificação manual, documentação e pendências

**Modelo:** intermediário.

**Files:**
- Modify: `README.md`, `docs/README.pt-BR.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md`, `docs/superpowers/specs/2026-12-03-m7-explain-formatacao-design.md` (status e seção 10, "Emendas da implementação"), `docs/superpowers/plans/2026-11-28-roadmap.md` (M7 ✔), os arquivos de follow-ups do M1, M2, M4 e M6 (itens resolvidos riscados com **Resolved in M7**), `docs/superpowers/plans/2026-12-03-m7-followups.md` (novo, com o que as revisões deixarem)

- [ ] **Step 1: Verificação manual** contra os containers (`pg13`, `pg18`, `mysql80`, `mysql84`, `mariadb106`, `mariadb114`) e um arquivo SQLite, dirigindo o app num pseudo-terminal (como no M6):
  - `Ctrl+E`, `Alt+E` (com e sem transação manual aberta), `F9` durante um ANALYZE lento, aba Plan em 80 e 120 colunas, `v`, `r` e `y`;
  - formatar arquivo, seleção e `=ip` no vim;
  - rodar os dois benches em release.

  Anotar o que mudou em relação ao design.
- [ ] **Step 2: Documentação.**
  - README e README.pt-BR: seções "EXPLAIN" e "Formatar SQL" (design §6.12), com `[format]`, o `.editorconfig`, o ANALYZE desfeito e a exceção do MyISAM, e o `Ctrl+Alt+L` com o bloqueio de tela. As limitações novas vão para "Known limitations".
  - `docs/ARCHITECTURE.md`: `plan`, `format`, `TokenCache` e o `Explain` do worker.
  - `CHANGELOG.md`.
- [ ] **Step 3: Pendências.** Riscar nos arquivos de follow-ups o que o M7 fechou (design §7). Criar `2026-12-03-m7-followups.md` com o que as revisões deixaram. Escrever a seção 10 do design com as emendas (inclusive a decisão 8 deste plano) e marcar o status como implementado.
- [ ] **Step 4: Rodar** a lista do Global Constraints, mais `cargo +stable clippy --all-targets -- -D warnings` com o estável mais novo instalado → limpo.
- [ ] **Step 5: Commit e push** `docs: M7 EXPLAIN and formatting usage, architecture and follow-ups`.
