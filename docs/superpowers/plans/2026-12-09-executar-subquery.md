# Executar parte do statement — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Com o cursor dentro de uma subquery ou de um CTE, o Run (e o Explain) pergunta qual
parte executar, como o DataGrip, e roda o texto escolhido literalmente.

**Architecture:**
- Uma função pura em `src/sql/parts.rs` acha as partes casando parênteses sobre os tokens do
  lexer.
- `statements_to_run` passa a devolver "rodar isto" ou "perguntar". Um modal novo
  (`Modal::RunPart`) mostra as partes, e a escolha volta a `run_active` dentro do
  `RunConsent`.
- A escolha atravessa as confirmações que já existem: parâmetros, produção, ANALYZE e
  transação aberta.
- A configuração fica em `[execution] inside_statement`, lida de forma leniente como o
  `[ai]`.

**Tech Stack:** Rust, ratatui, crossterm, serde/toml, insta.

**Spec:** `docs/superpowers/specs/2026-12-09-executar-subquery-design.md`

## Global Constraints

- O texto escolhido roda literalmente. Nada é reescrito nem completado.
- Valores da configuração: `"ask"` (padrão), `"smallest"`, `"largest"`. Não existe `none`.
- Com seleção, roda a seleção como hoje. Com uma parte só, não há popup.
- Ordem do popup: da parte mais interna para o statement inteiro, com o foco na mais interna.
- Toda mensagem nova existe em pt-BR e en (`src/i18n.rs`).
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` e `cargo test` precisam passar
  ao fim de cada tarefa.

## Review Focus

- **Cursor fora de qualquer subquery:** o Run fica idêntico ao de hoje, sem popup.
  Teste `largest_and_plain_statement_never_ask` (Tarefa 4).
- **Editor alterado entre a escolha e uma confirmação:** a parte não vale mais e o Run
  recomeça. Teste `stale_part_is_ignored` (Tarefa 4).
- **Parâmetros dentro da parte:** o diálogo de parâmetros pede só os da parte e roda só
  ela. Teste `part_with_parameters_asks_only_its_own` (Tarefa 4).
- **Texto desbalanceado enquanto se digita:** a busca de partes não entra em pânico.
  Teste `unbalanced_text` (Tarefa 1).
- **Texto não-ASCII antes da parte:** offsets em bytes e destaque corretos. Teste
  `multibyte_offsets` (Tarefa 1) e o destaque na Tarefa 4.

---

### Task 1: Busca de partes (`src/sql/parts.rs`)

**Files:**
- Create: `src/sql/parts.rs`
- Modify: `src/sql/mod.rs` (`mod parts; pub use parts::{parts_at, Part};`)

**Interfaces:**
- Produces:
  ```rust
  /// A nested piece of a statement that can run alone.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Part {
      /// Byte range in the statement text, without the parentheses and the
      /// whitespace at its ends.
      pub range: Range<usize>,
      /// The CTE's name when the part is a CTE body.
      pub cte: Option<String>,
  }
  /// The parts of `sql` around byte `cursor`, innermost first. The whole
  /// statement is not among them, and neither is a part whose range covers
  /// all of `sql`'s trimmed text.
  pub fn parts_at(sql: &str, cursor: usize, dialect: Dialect) -> Vec<Part>
  ```

Regras (spec §4.1):
- Um grupo `(`…`)` é parte quando o primeiro token significativo depois do `(`
  (ignorando espaços e comentários) é a palavra-chave `SELECT`, `WITH` ou `VALUES`, sem
  diferenciar maiúsculas.
- Um corpo de CTE é parte qualquer que seja o primeiro token. É reconhecido pelo padrão
  `ident [ ( … ) ] AS [ NOT ] [ MATERIALIZED ] (`, dentro de um `WITH` (no nível dele, ou
  depois de `,` desse nível). A região do CTE vai do nome até o `)`, e o `range` é só o
  corpo.
- O cursor conta como dentro do grupo se `open <= cursor <= close_end`, ou seja, de cima
  do `(` até logo depois do `)`. Para um CTE, vale também em cima do nome.
- Um `(` sem fechamento não forma parte.
- Remover duplicatas: um grupo que abre com outro `(` não é parte, e uma parte igual ao
  statement inteiro (já sem espaços nas pontas) também sai.

- [ ] **Step 1: Write the failing tests** (`#[cfg(test)] mod tests` em `parts.rs`).
  Use um helper `texts(sql, at) -> Vec<(Option<&str>, &str)>` (nome do CTE e texto da
  parte), com `at` igual à posição de um marcador `|` que o helper remove do texto.
  - `from_subquery`: `select * from (select |a from t) x` → `[(None, "select a from t")]`.
  - `nested`: `select * from (select * from (select |1) y) x` → as duas partes, a interna
    primeiro.
  - `in_and_exists`: `where id in (select |id from u)` e `where exists (select |1)` → uma
    parte cada.
  - `cte_body_and_name`: `with a as (select 1), b as (select |x from a) select * from b` →
    `[(Some("b"), "select x from a")]`. Com o cursor em `b|` também. Com o cursor no
    `select` final → `[]`.
  - `cte_columns_and_materialized`: `with a(x) as not materialized (select |1) select 1` →
    `[(Some("a"), "select 1")]`.
  - `cte_dml_body`: `with d as (delete from t returning |id) select * from d` →
    `[(Some("d"), "delete from t returning id")]`.
  - `with_inside_subquery`: `select * from (with c as (select |1) select * from c) z` → o
    corpo de `c` primeiro, depois `with c as (select 1) select * from c`.
  - `cursor_on_parens`: o cursor em cima do `(` e logo depois do `)` da subquery → a
    parte aparece.
  - `not_parts`: `select count(|x) from t where id in (1,|2)` → `[]`.
  - `strings_and_comments`: `select '(select |1)' from t` e `-- (select 1)` → `[]`.
  - `double_paren`: `select * from ((select |1) union (select 2)) u` →
    `[(None, "select 1")]`.
  - `whole_statement_is_not_repeated`: `(select |1)` → `[]`.
  - `unbalanced_text`: `select * from (select |1` → `[]`, sem pânico.
  - `multibyte_offsets`: `select 'ação', (select |1)`. O `range` aplicado com
    `&sql[range]` dá `"select 1"`.
- [ ] **Step 2: Run** `cargo test --lib sql::parts` → FAIL (a função não existe).
- [ ] **Step 3: Implement** `parts_at`. Use `tokenize(sql, dialect)` e uma pilha de grupos
  abertos `(open_tok_idx, cte: Option<(name, name_start)>)`. Ao fechar um grupo,
  registrar `(open, close_end, inner_range, kind)`. Depois, filtrar os que contêm o cursor,
  ordenar por tamanho crescente e aplicar as regras acima. Detectar o CTE olhando para
  trás a partir do `(`, pelos tokens significativos (`AS`, `MATERIALIZED`, `NOT`, um
  grupo de colunas já fechado, o identificador) e conferindo que o token antes do nome é
  `WITH`, `RECURSIVE` ou uma `,` no mesmo nível de um `WITH`. Para isso, guardar na pilha
  se o nível atual está numa lista de `WITH`.
- [ ] **Step 4: Run** `cargo test --lib sql::parts` → PASS.
- [ ] **Step 5: Commit** `feat: find the subqueries and CTE bodies around the cursor`.

### Task 2: Configuração `[execution] inside_statement`

**Files:**
- Modify: `src/config/settings.rs`, `src/i18n.rs` (só se faltar mensagem; reusar
  `Msg::AiSettingInvalid`, que já é genérica).

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
  pub enum InsideStatement { #[default] Ask, Smallest, Largest }
  #[derive(Debug, Clone, PartialEq, Eq, Default)]
  pub struct ExecutionSettings { pub inside_statement: InsideStatement }
  impl ExecutionSettings {
      pub fn from_toml(value: Option<&toml::Value>) -> (ExecutionSettings, Vec<String>)
  }
  // Settings ganha: #[serde(skip)] pub execution: ExecutionSettings,
  // depois de `parameters`.
  ```
- `read_with_warnings` chama `ExecutionSettings::from_toml(raw.get("execution"))` e junta os
  avisos aos do `[ai]`. Um valor ruim gera o aviso `ai_invalid("execution.inside_statement",
  value)`, e um `[execution]` que não é tabela gera `ai_invalid("execution", value)`.

- [ ] **Step 1: Write the failing test** `execution_is_lenient` em `settings.rs`:
  - sem `[execution]` → `Ask`, sem aviso;
  - `"smallest"` → `Smallest`;
  - `"largest"` → `Largest`;
  - `"none"` → `Ask` com 1 aviso, e o resto do arquivo (por exemplo `language = "en"`)
    continua lido;
  - `inside_statement = 3` → `Ask` com 1 aviso.
- [ ] **Step 2: Run** `cargo test --lib config::settings` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --lib config::settings` e `cargo test --test docs_config`.
  O `docs_config` vai falhar porque a chave nova não está documentada. Isso é esperado:
  a documentação entra na Tarefa 5. Anote isso no commit.
- [ ] **Step 5: Commit** `feat: [execution] inside_statement setting`.

### Task 3: O popup (`Modal::RunPart`)

**Files:**
- Create: `src/ui/modal/run_part.rs`
- Modify: `src/ui/modal.rs` (variante, teclas, tamanho, itens/mouse, título, dica, botões,
  linhas, rolagem), `src/i18n.rs`

**Interfaces:**
- Produces:
  ```rust
  /// State of [`Modal::RunPart`].
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RunPartState {
      pub tab: u64,
      pub kind: RunKind,
      /// Innermost first; the last is the whole statement.
      pub items: Vec<RunPartItem>,
      pub selected: usize,
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RunPartItem {
      /// The text as shown: `name: ` for a CTE, then the text on one line
      /// (whitespace runs collapsed to one space).
      pub label: String,
      /// The part's text, exactly as in the buffer.
      pub sql: String,
      /// Byte offset of `sql` in the buffer.
      pub offset: usize,
  }
  // Modal::RunPart(RunPartState); ModalOutcome::RunPart (o app tira o estado do modal)
  pub use run_part::{RunPartItem, RunPartState};
  ```
- Teclas: `Up`/`k` sobe e `Down`/`j` desce, saturando nas pontas. `Enter` →
  `ModalOutcome::RunPart`. `Esc` fica com o tratamento comum (`Close`).
- `select_item(i)` vale para `RunPart` (o clique duplo vira `Enter`, como nos pickers), e a
  roda do mouse rola, como no `ConnectionPicker`.
- Tamanho: largura 70, limitada à área. Altura de `items.len()` linhas mais 3. Cada linha
  é cortada com `…` na largura interna (usar o helper `cut` que já existe). A linha
  selecionada usa o mesmo estilo do `ConnectionPicker`: fundo `selection_bg` e negrito.
- Título: `Msg::RunPartTitle` com Query, `Msg::RunPartExplainTitle` com Explain sem
  analyze, `Msg::RunPartAnalyzeTitle` com analyze. Dica: `Msg::RunPartHint`. Botões:
  `B::enter(Msg::BtnRun)` e `cancel()`.
- i18n (texto exato):
  - `RunPartTitle`: en "Run", pt "Executar".
  - `RunPartExplainTitle`: en "Explain", pt "Explain".
  - `RunPartAnalyzeTitle`: en "Explain Analyze", pt "Explain Analyze".
  - `RunPartHint`: en "↑↓ choose the part · Enter runs · Esc cancels", pt "↑↓ escolhe a
    parte · Enter executa · Esc cancela".

- [ ] **Step 1: Write the failing tests** em `modal.rs` tests:
  - `run_part_keys`: com 3 itens, `Down Down Down` → `selected == 2`; `Up` → 1; `k` → 0;
    `Enter` → `ModalOutcome::RunPart`.
  - `run_part_snapshot`: um snapshot insta de 80×12 com os itens
    `["(select max(x) from t)"…]`, um deles um CTE `b: …` longo o bastante para ser
    cortado.
  - `run_part_items_are_rows`: `view.items(area)` devolve uma linha por item.
- [ ] **Step 2: Run** `cargo test --lib ui::modal` → FAIL.
- [ ] **Step 3: Implement**, seguindo o `ConnectionPicker` em cada `match` de `modal.rs`.
- [ ] **Step 4: Run** `cargo test --lib ui::modal` e aceitar o snapshot novo depois de
  conferir que ele mostra título, itens, corte e botões.
- [ ] **Step 5: Commit** `feat: the dialog that chooses which part of a statement runs`.

### Task 4: O fluxo do Run e o destaque no editor

**Files:**
- Modify: `src/app/exec.rs`, `src/app/mod.rs`, `src/ui/modal/params.rs`,
  `src/ui/modal.rs` (`ModalAction::RunAbortingTx` ganha `part`), `src/app/draw.rs`,
  `src/app/mouse.rs` (rolagem do `RunPart`)
- Create: `tests/run_part_flow.rs`

**Interfaces:**
- Consumes: `parts_at`, `Part` (Tarefa 1); `InsideStatement` (Tarefa 2); `RunPartState`,
  `RunPartItem`, `ModalOutcome::RunPart` (Tarefa 3).
- Produces / changes:
  ```rust
  /// A part chosen in the RunPart dialog: its text and byte offset in the buffer.
  pub(super) type ChosenPart = (String, usize);
  enum ToRun { Run(Vec<(String, usize)>), Ask(Vec<RunPartItem>) }
  fn statements_to_run(tab: &mut EditorTab, dialect: Dialect,
                       mode: InsideStatement, part: Option<&ChosenPart>) -> ToRun
  // RunConsent ganha `pub part: Option<ChosenPart>`.
  // RunConsent::accepted(kind, confirmed, aborting_tx, params, part)
  // ParamsState ganha `pub part: Option<(String, usize)>`.
  // ModalAction::RunAbortingTx ganha `part: Option<(String, usize)>`.
  // App ganha `confirming_part: Option<(String, usize)>` (ao lado de `confirming_params`)
  //   e `execution: ExecutionSettings` (vinda de `settings.execution`).
  // App::run_part(&mut self): tira o RunPartState do modal; se a aba ativa ainda
  //   é `st.tab`, chama run_active(RunConsent { part: Some(item), .. }, st.kind).
  ```

Regras de `statements_to_run`:
1. Se `part` existe e `buf.slice_bytes(off..off+len) == sql`, devolve
   `Run(vec![(sql, off)])`.
2. Senão, se há seleção, segue como hoje.
3. Senão, pega o statement sob o cursor como hoje. Com `Largest`, devolve
   `Run(vec![stmt])`.
4. Senão, calcula `parts_at(&stmt, cursor - stmt_off, dialect)`. Sem partes, devolve
   `Run(vec![stmt])`. Com `Smallest`, devolve `Run(vec![a mais interna])`. Com `Ask`,
   devolve `Ask(itens + o statement inteiro por último)`.

Em `run_active`, logo depois de `statements_to_run`:
- `Ask(items)` → `self.modal = Some(Modal::RunPart(RunPartState { tab, kind, items, selected: 0 }))`
  e retorna.
- O `part` do consent vai para `ParamsState.part` quando o diálogo de parâmetros abre,
  para `confirming_part` quando uma confirmação de produção ou de ANALYZE abre, e para
  `RunAbortingTx.part`.
- `run_with_params` e `run_confirmed` devolvem esse `part` ao `RunConsent`.
- `Esc` no `RunPart` fecha e mostra `Msg::RunCancelledByUser` (Warning), como o `Params`.
  O `Close` dos modais de confirmação também limpa `confirming_part`.

Destaque: em `draw.rs`, quando o modal é `RunPart` e `st.tab` é a aba desenhada, o
`visual` passado ao `EditorView` vira
`Some(VisualSpan::Chars { start: pos_at_byte(off), end: pos_at_byte(último char) })`
do item selecionado. O último char é `off + sql.len()` menos o tamanho em bytes do último
char de `sql`.

- [ ] **Step 1: Write the failing tests.**
  - Em `exec.rs`, ajustar `selection_offsets` para a assinatura nova (`ToRun::Run`) e
    adicionar `parts_by_mode`. Usar o texto `select * from (select 1) x` com o cursor no
    `1`:
    - `Ask` → `Ask` com 2 itens, `("select 1", 15)` e o statement inteiro;
    - `Smallest` → `Run([("select 1", 15)])`;
    - `Largest` → `Run([(stmt, 0)])`.
  - `tests/run_part_flow.rs`, na fixture SQLite (`customers`), seguindo
    `tests/params_flow.rs`:
    - `asks_and_runs_the_chosen_part`: colar
      `select count(*) from (select id from customers where id = 1) x`, cursor dentro da
      subquery (`Home`, depois andar até o `id`). `F5` → modal `RunPart` com 2 itens, o
      primeiro `select id from customers where id = 1`. A tela mostra `tr(Msg::RunPartTitle)`.
      `Enter` → uma entrada Ok no Output com exatamente esse SQL, e o texto do editor
      intacto.
    - `down_then_enter_runs_the_whole_statement`: no mesmo texto, `Down`, `Enter` → a
      entrada Ok é o statement inteiro.
    - `esc_runs_nothing`: `Esc` → sem modal, status `RunCancelledByUser`, sem sessão.
    - `largest_and_plain_statement_never_ask`: `with_settings(|s|
      s.execution.inside_statement = Largest)` → `F5` roda o statement inteiro sem modal.
      Com `Ask` e o cursor fora dos parênteses, também sem modal.
    - `smallest_runs_the_innermost`: com `Smallest`, roda a subquery sem modal.
    - `selection_wins`: com uma seleção, nunca abre o modal.
    - `part_with_parameters_asks_only_its_own`:
      `select :outer, (select count(*) from customers where id = :inner)` com o cursor na
      subquery. `F5` e `Enter` → o diálogo de parâmetros tem só `:inner`. Digitar `1` e
      `Enter` → a entrada Ok é `select count(*) from customers where id = 1`, sem o
      popup abrir de novo.
    - `production_confirmation_keeps_the_part`: `with_extra("production = true\ntransactions = \"auto\"\n")`.
      Usar o CTE `with d as (delete from customers) select 1`. O statement inteiro não
      roda no SQLite, mas a parte `delete from customers` roda, e ela pede confirmação. `Enter` no popup, depois `Enter` na
      confirmação → roda `delete from customers`, sem o popup reabrir, e a contagem de
      `customers` fica 0.
    - `stale_part_is_ignored`: abrir o popup, `Esc`, editar o texto e dar `F5` de novo →
      o popup reflete o texto novo. No nível de unidade, em `exec.rs`:
      `statements_to_run` com um `part` cujo texto não bate mais cai no caminho normal.
    - `highlights_the_focused_part`: com o popup aberto, a célula do primeiro char da
      parte usa o fundo de seleção do tema. Usar o helper de tela/estilo que já existe em
      `TestApp`, ou conferir pelo `Buffer` renderizado.
- [ ] **Step 2: Run** `cargo test --test run_part_flow` e `cargo test --lib app::exec`
  → FAIL.
- [ ] **Step 3: Implement** as mudanças acima. Atualizar todos os construtores de
  `ParamsState`, `RunConsent::accepted` e `RunAbortingTx`; o compilador lista onde estão.
- [ ] **Step 4: Run** `cargo test` (a suíte inteira) → PASS, exceto o `docs_config`.
- [ ] **Step 5: Commit** `feat: Run asks which part of a statement to run`.

### Task 5: Documentação e CHANGELOG

**Files:**
- Modify:
  - `docs/pt-BR/guides/editor.md`, `docs/en/guides/editor.md`: seção nova "Executar parte
    do statement" / "Running part of a statement", logo depois de "Parâmetros na query".
    Explicar quando o popup abre, as teclas, o texto literal (um CTE que usa outro falha,
    e você resolve) e a configuração.
  - `docs/pt-BR/reference/config.md`, `docs/en/reference/config.md`: seção
    `[execution]` com tabela (`inside_statement`, string, `"ask"`,
    `"ask"`/`"smallest"`/`"largest"`), dizendo que `largest` desliga o recurso. Acrescentar
    `[execution]` ao exemplo completo.
  - `docs/*/reference/limitations.md`: partes fora de parênteses não são oferecidas, e
    vale a mesma limitação da divisão léxica.
  - `docs/*/overview.md`, `README.md`, `docs/README.pt-BR.md`,
    `site/src/data/features.ts`: uma menção curta, onde os parâmetros foram mencionados
    no commit 93b56e8.
  - `CHANGELOG.md`: uma linha em "Unreleased" (criar a seção se não existir).
- [ ] **Step 1: Run** `cargo test --test docs_config --test docs_links --test docs_shortcuts --test docs_shortcuts_pt`
  → `docs_config` FAIL (chave sem documentação).
- [ ] **Step 2: Write the docs.**
- [ ] **Step 3: Run** as mesmas suítes e depois `cargo test` inteiro → PASS. Rodar também
  `npm run build` em `site/`, se o projeto do site tiver build local e as dependências
  instalarem.
- [ ] **Step 4: Commit** `docs: running part of a statement`.
