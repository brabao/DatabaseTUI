# Console da conexão — plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `n` no painel Databases abre um console novo ligado à conexão/banco da linha selecionada.

**Architecture:** Nova ação `Action::DbNewConsole` no escopo `DATABASES`, tratada em
`tree_command` (src/app/dbpanel.rs): resolve conexão e banco da seleção, abre o console
(`tabs.open_console`) e chama `use_connection` na aba nova, que já cuida de sessão,
completion e grupo. Botão no topo do painel e documentação acompanham.

**Tech Stack:** Rust, ratatui, crossterm; testes de fluxo em `tests/app_flow.rs`.

**Spec:** docs/superpowers/specs/2026-12-17-console-da-conexao-design.md

## Global Constraints

- Tecla padrão `n` (sem modificador), escopo `[keys.databases]`, nome de config `new_console`.
- Textos: título `Msg::KeyNewConsoleHere` = "New console on this connection" / "Novo console nesta conexão";
  tooltip `Msg::TipNewConsoleHere` = "Open a console on the selected connection" /
  "Abre um console na conexão selecionada".
- Ícone do botão: `Icon::ConsoleHere` (`❯`), ver ruling no ledger.

## Review Focus

- MySQL/MariaDB não têm nível de banco na árvore: o schema da linha (ou o pai de uma folha) é o banco. Teste no Task 1.
- Linha de grupo: nada acontece, nenhuma aba é criada. Teste no Task 1.
- A aba anterior com transação aberta não é perguntada nem alterada (a ação age na aba nova). Coberto pelo uso de `use_connection` na aba nova, que não tem sessão.
- Pela paleta (foco fora do painel) a ação age na seleção da árvore, como as outras do painel (`tree_command` foca o painel). Sem teste extra.
- Folha (coluna/índice) selecionada: usa banco/schema do nó pai. Teste no Task 1 (via `selected_schema`).

---

### Task 1: Ação `DbNewConsole` e comportamento

**Files:**
- Modify: `src/ui/db_tree.rs` (`NodeKey::schema`, `DbTree::selected_schema`)
- Modify: `src/app/keys.rs` (enum, lista, título, nome `new_console`, bind `n`, listas de escopo)
- Modify: `src/app/mod.rs` (dispatch para `tree_command`)
- Modify: `src/app/dbpanel.rs` (`tree_command` → `open_console_on_selection`)
- Modify: `src/i18n.rs` (`KeyNewConsoleHere`)
- Test: `tests/app_flow.rs`

**Interfaces:**
- Produces: `Action::DbNewConsole`; `DbTree::selected_schema(&self, cache: &MetadataCache) -> Option<String>`;
  `App::open_console_on_selection(&mut self)`.

- [ ] **Step 1: testes de fluxo que falham**
  - `n_on_a_connection_opens_a_console_there`: `TestApp::new()`, `Alt+2`, `n` → 2 abas, ativa `console-2`, `connection_id` = id da conexão de teste, foco `Focus::Editor`; a aba 1 continua sem conexão.
  - `n_on_a_postgres_database_opens_it_there`: `two_databases_expanded`, selecionar a linha `other` (ou o `public` sob ela), `n` → aba nova com `connection_id == "f1"`, `database == "other"`; com a linha da conexão, `database == "app"`.
  - `n_on_a_group_does_nothing`: toml com grupo, `Alt+2`, `n` na linha do grupo → 1 aba.
  - `n_on_a_mysql_schema_uses_it_as_database`: fake MySQL com schemas `shop` e `crm`, expandir conexão, selecionar `crm`, `n` → `database == "crm"`.
- [ ] **Step 2: `cargo test --test app_flow n_on_` falha** (tecla não faz nada).
- [ ] **Step 3: implementar** — banco: MySQL/MariaDB → `selected_schema`; senão `meta.database`; na linha da conexão sem banco: banco configurado, senão `default_database(cfg)`.
- [ ] **Step 4: `cargo test --test app_flow n_on_` e `cargo test --lib keys` passam.**
- [ ] **Step 5: commit.**

### Task 2: Botão, docs e changelog

**Files:**
- Modify: `src/app/buttons.rs` (botão antes de "editar", habilitado com conexão na seleção)
- Modify: `src/i18n.rs` (`TipNewConsoleHere`)
- Modify: `docs/{en,pt-BR}/reference/shortcuts.md`, `docs/{en,pt-BR}/customization/remapping-keys.md`, `docs/{en,pt-BR}/guides/mouse.md`, `CHANGELOG.md` (Unreleased/Added)
- Test: `tests/buttons_flow.rs` (clicar no botão abre o console), testes de docs existentes

- [ ] **Step 1: teste `databases_new_console_button_opens_a_console`** que falha.
- [ ] **Step 2: implementar botão e textos; atualizar docs.**
- [ ] **Step 3: `cargo test` completo, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` passam.**
- [ ] **Step 4: commit.**
