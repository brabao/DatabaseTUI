# Redesenho com ícones — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Os botões viram só ícone, com tooltip no hover, e sobem para a borda de cima
dos painéis. Os títulos perdem contagem e tempos, que vão para a barra de status. A
aba mostra só o arquivo, e uma chave `icons = "emoji" | "nerd" | "none"` escolhe os
glifos.

**Architecture:**

- **Glifos:** um módulo puro `ui::icons` guarda todos eles (`Icon` × `IconSet`).
- **Botões:** `Button` passa a carregar `Icon`, `description: Msg` e `group: u8`. O
  `ButtonBar` desenha só ícones, agrupados, e registra no `HitMap` um alvo de clique
  (habilitados) e uma `Tip` (todos).
- **Hover:**
  - O laço principal entrega movimentos ao `App::pointer_moved`, que só pede redesenho
    quando o botão sob o mouse muda.
  - Um timer de 300 ms (via `next_wakeup`) mostra o widget `Tooltip`, desenhado por
    último.
  - O modo 1003 só vem com `buttons_on()`.
- **Barra de status:** o lado esquerdo vira uma `Line` montada pelo `App` (vim, a
  mensagem / atividade / resumo / dica, e a transação do agente). O resumo sai de
  funções que hoje montam os títulos do Result e do Plan.

**Tech Stack:** o atual (Rust, ratatui 0.30, crossterm, insta). Nenhuma dependência nova.

**Spec:** `docs/superpowers/specs/2026-12-07-redesenho-icones-design.md` (seções citadas
como §N).

## Global Constraints

- MSRV **1.94**; edition 2021; nenhuma dependência nova.
- Código, identificadores, comentários, rustdoc e commits em **inglês**.
  - Conventional Commits.
  - Todo item `pub` com doc comment.
  - Nada de `unwrap()`/`expect()` fora de testes.
- Todo texto de interface via `i18n::Msg`, com `en` e `pt-BR`.
- **Botões:** todo botão dispara uma `Action` existente por `App::dispatch`, exceto
  `ShowPanel`, `CloseTabAt` e `Find(FindButton)`. Nenhuma ação nova.
- **Tecla mostrada** no tooltip e na dica = `Bindings::key_of(action)` (tecla efetiva).
  `None` → sem tecla.
- **Glifos:** os glifos de §7 e §9 vêm **só** de `ui::icons::glyph`. Nenhum literal de
  ícone fora de `src/ui/icons.rs`, exceto `●` (produção/não salvo) e os marcadores
  `▸ ▾` da árvore.
  - Um glifo Nerd é sempre seguido de um espaço.
  - Um emoji ocupa 2 colunas.
- **Estados dos botões:**
  - Desabilitado: `theme.dim`, sem alvo de clique, **com** `Tip`.
  - Ativo: glifo "cheio" quando a tabela de §7 dá um; senão negrito.
  - Perigoso: `theme.error`.
  - Sob o mouse: fundo `theme.accent`, texto `theme.on_accent`.
- **Grupos:** 1 espaço entre ícones do mesmo grupo e 2 entre grupos (§6.1).
- **1003:** só com `buttons_on()`. O `DisableMouse` sempre desliga 1003 também.
- **Verificação de cada tarefa:** `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- **Snapshots:** o que muda de propósito se atualiza com `INSTA_UPDATE=always cargo
  test`. Cada `.snap` alterado é lido e conferido contra §7 a §10 antes do commit.

## Review Focus

1. **Desalinhamento por largura de emoji.**
   - O 🛢️ é `U+1F6E2 U+FE0F`. Se o `unicode-width` e o ratatui medirem diferente,
     a árvore desalinha.
   - Teste `icons::glyph_widths_are_known` (Task 1) e um snapshot da árvore em `emoji`
     (Task 7).
2. **Tooltip por cima de um diálogo, ou de botão coberto por diálogo.**
   - Com um modal aberto, nada de hover nos botões de baixo, e o tooltip some ao
     abrir.
   - Teste `tooltip_hidden_under_modal` (Task 4).
3. **Bordas da tela e resize.**
   - O tooltip do `?` (canto inferior direito, 80x24) e do primeiro botão do editor
     ficam dentro da tela.
   - Um resize esconde o tooltip.
   - Testes `tooltip_area_slides_inside_screen` e `resize_hides_tooltip` (Task 4).
4. **`buttons = false`.**
   - Sem 1003, sem tooltips, sem ícones de botão.
   - O cabeçalho da IA mantém o modo, e a dica mantém `F12 Help`.
   - O dock estreito ainda mostra o nome da aba.
   - Teste `buttons_off_keeps_mode_help_and_dock_name` (Task 6).
5. **Remapeamento e ação sem tecla.**
   - O tooltip e a dica mostram a tecla remapeada. Uma ação sem tecla não mostra "None"
     nem um espaço sobrando.
   - Teste `tooltip_shows_remapped_key_and_none` (Task 4).

---

### Task 1: Chave `icons` e módulo `ui::icons`

**Files:**
- Create: `src/ui/icons.rs` (registrar em `src/ui/mod.rs`).
- Modify:
  - `src/config/settings.rs` (campo `icons`);
  - `src/app/mod.rs` (guardar `IconSet` no `App`, `App::icons()`).
- Modify (docs): `docs/en/reference/config.md`, `docs/pt-BR/reference/config.md`
  (o teste `tests/docs_config.rs` exige a chave).
- Test: `src/ui/icons.rs` (unit), `src/config/settings.rs` (unit).

**Interfaces:**
- Produces:
  - `pub enum IconSet { Emoji, Nerd, None }`, com `Default` = `Emoji` e
    `Deserialize` em minúsculas;
  - `pub enum Icon { … }`, um membro por linha das tabelas de §7.1–§7.8 e §9:
    - **Editor:** `Run`, `Stop`, `Explain`, `ExplainAnalyze`, `Format`, `Commit`,
      `Rollback`, `Find`.
    - **Abas:** `Close`, `NewTab`, `File`, `FolderClosed`, `FolderOpen`.
    - **Arquivos:** `NewFile`, `NewFolder`, `Rename`, `Delete`, `Filter`.
    - **Bancos:** `NewConnection`, `EditConnection`, `DeleteConnection`, `Reload`,
      `Database`.
    - **Result:** `Copy`, `CopyAs`, `Search`, `PrevMatch`, `NextMatch`, `ViewValue`,
      `SelectAll`, `Export`, `PrevResult`, `NextResult`.
    - **Plan:** `PlanRaw`, `Details`, `Expand`.
    - **Output:** `OutputFilter`, `OutputFilterOn`, `GoToError`, `OpenInConsole`.
    - **IA:** `Send`, `NewConversation`, `ModeReadOnly`, `ModeFree`, `ApiKey`.
    - **Barra de status:** `PanelFiles`, `PanelDatabases`, `PanelResult`,
      `PanelOutput`, `PanelAi`, `Fullscreen`, `Palette`, `Help`.
    - **Barra de busca:** `Case`, `Word`, `Regex`.
    - **Motores:** `Engine(DriverKind)`.
  - `pub fn glyph(set: IconSet, icon: Icon) -> Option<&'static str>`.
  - `pub fn engine_color(kind: DriverKind) -> Option<Color>`: a cor Nerd de §9.1.
  - `Settings::icons: IconSet`.
  - `App::icons(&self) -> IconSet`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn every_button_icon_has_a_glyph_in_every_set() {
    for set in [IconSet::Emoji, IconSet::Nerd, IconSet::None] {
        for icon in Icon::BUTTONS { assert!(glyph(set, *icon).is_some(), "{set:?} {icon:?}"); }
    }
}
#[test]
fn none_has_no_tree_or_tab_icons() {
    for icon in [Icon::File, Icon::FolderClosed, Icon::FolderOpen, Icon::Database,
                 Icon::Engine(DriverKind::Postgres)] {
        assert_eq!(glyph(IconSet::None, icon), None);
    }
}
#[test]
fn emoji_and_none_share_the_unicode_buttons() {
    for icon in Icon::BUTTONS { assert_eq!(glyph(IconSet::Emoji, *icon), glyph(IconSet::None, *icon)); }
    assert_eq!(glyph(IconSet::Emoji, Icon::Copy), Some("⧉"));
    assert_eq!(glyph(IconSet::Nerd, Icon::Copy), Some("\u{f018f}"));
    assert_eq!(glyph(IconSet::Emoji, Icon::Engine(DriverKind::Postgres)), Some("🐘"));
    assert_eq!(glyph(IconSet::Emoji, Icon::Database), Some("🛢\u{fe0f}"));
}
#[test]
fn glyph_widths_are_known() {
    // Unicode and Nerd glyphs take 1 column ("+/" takes 2); emoji take 2.
    for icon in Icon::BUTTONS {
        let w = glyph(IconSet::Emoji, *icon).unwrap().width();
        assert!(w == 1 || (*icon == Icon::NewFolder && w == 2), "{icon:?}");
        assert_eq!(glyph(IconSet::Nerd, *icon).unwrap().width(), 1, "{icon:?}");
    }
    for icon in [Icon::File, Icon::FolderClosed, Icon::FolderOpen, Icon::Database,
                 Icon::Engine(DriverKind::Sqlite)] {
        assert_eq!(glyph(IconSet::Emoji, icon).unwrap().width(), 2, "{icon:?}");
    }
}
// settings.rs
#[test]
fn icons_reads_three_values_and_warns_on_unknown() {
    // "emoji" | "nerd" | "none" parse; "fancy" keeps the default (Emoji) and
    // leaves one warning, like the other lenient keys.
}
```

`Icon::BUTTONS: &'static [Icon]` lista os ícones de botão (todos, menos `File`,
`Folder*`, `Database` e `Engine`).

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib icons`
Expected: FAIL (o módulo não existe).

- [ ] **Step 3: Implement `src/ui/icons.rs`, the `icons` setting and `App::icons()`**

- Os glifos vêm verbatim das tabelas de §7 e §9. Os códigos Nerd vão como `\u{…}`.
- O emoji de banco é `"🛢\u{fe0f}"`.
- `icons` desconhecido segue o padrão leniente do arquivo: avisa e usa `Emoji`.
- Docs de config: a chave, os três valores, e a nota "nerd needs a Nerd Font in the
  terminal; none for terminals that draw emoji at the wrong width".

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --lib icons && cargo test --test docs_config`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ui/icons.rs src/ui/mod.rs src/config/settings.rs src/app/mod.rs docs/en/reference/config.md docs/pt-BR/reference/config.md
git commit -m "feat: icons setting and the icon table"
```

---

### Task 2: `Button` com ícone, descrição e grupo; `ButtonBar` só ícones

**Files:**
- Modify: `src/ui/button_bar.rs`, `src/ui/hit.rs`, `src/i18n.rs`.
- Test: `src/ui/button_bar.rs` (unit).

**Interfaces:**
- Consumes: `Icon`, `IconSet`, `glyph` (Task 1).
- Produces:
  - `Button`, com os campos:
    - `id: ButtonId`
    - `icon: Icon`
    - `label: String` (nome, usado no tooltip)
    - `key: Option<String>`
    - `description: Msg`
    - `group: u8`
    - `enabled: bool`
    - `active: bool`
    - `tone: Tone`
    - `priority: u8`

    Sai o `icon: Option<&str>` e saem os níveis `Level::Full`/`NoKey`.
  - `ButtonBar { buttons, theme, panel, set: IconSet, hovered: Option<ButtonId> }`.
    - `draw(buf, x, y, width, hits) -> u16` devolve as colunas usadas.
  - `pub struct Tip { pub icon: String, pub name: String, pub key: Option<String>, pub description: String, pub enabled: bool }`
    em `src/ui/hit.rs`.
  - `HitMap::push_tip(rect, Tip)` e `HitMap::tip_at(x, y) -> Option<(Rect, &Tip)>`.
  - `Msg::Tip*`, uma frase curta por botão (en e pt-BR, no tom das mensagens atuais),
    com os nomes:
    - **Editor:** `TipRun`, `TipStop`, `TipExplain`, `TipExplainAnalyze`, `TipFormat`,
      `TipCommit`, `TipRollback`, `TipFind`.
    - **Cabeçalho e abas:** `TipConnection` (`{conn}`, `{db}`, `{engine}`),
      `TipTxMode`, `TipSave`, `TipCloseTab`, `TipNewTab`.
    - **Arquivos e Bancos:** `TipNewFile`, `TipNewFolder`, `TipRename`, `TipDelete`,
      `TipFilterTree`, `TipNewConnection`, `TipEditConnection`,
      `TipDeleteConnection`, `TipReload`.
    - **Result:** `TipCopy`, `TipCopyAs`, `TipSearchResult`, `TipPrevMatch`,
      `TipNextMatch`, `TipViewValue`, `TipSelectAll`, `TipExport`, `TipPrevResult`,
      `TipNextResult`.
    - **Plan:** `TipPlanRaw`, `TipPlanDetails`, `TipPlanExpand`, `TipCopyPlan`.
    - **Output:** `TipOutputFilter` (`{filter}`), `TipOutputSearch`, `TipGoToError`,
      `TipOpenInConsole`, `TipViewSql`, `TipCopySql`.
    - **IA:** `TipAiSend`, `TipAiStop`, `TipNewConversation`, `TipModeReadOnly`,
      `TipModeFree`, `TipApiKey`, `TipExpandCall`.
    - **Barra de status:** `TipShowFiles`, `TipShowDatabases`, `TipShowResult`,
      `TipShowOutput`, `TipShowAi`, `TipFullscreen`, `TipPalette`, `TipHelp`.
    - **Barra de busca:** `TipCase`, `TipWord`, `TipRegex`, `TipFindPrev`,
      `TipFindNext`, `TipFindClose`, `TipReplace`, `TipReplaceAll`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn draws_icons_only_one_space_in_group_two_between() {
    // Copy(g1) CopyAs(g1) Search(g2) Export(g4), emoji set, width 40
    assert_eq!(row(&buf), "⧉ ⎘  ⌕  ⤓");
}
#[test]
fn disabled_is_dim_without_target_but_with_tip() {
    // a disabled Copy: fg == theme.dim; hits.at(x,y) is not a Button; hits.tip_at(x,y) is Some with enabled == false
}
#[test]
fn hovered_is_inverted() {
    // hovered: Some(id) → bg == theme.accent, fg == theme.on_accent on that cell
}
#[test]
fn active_filter_uses_the_full_glyph() {
    // OutputFilter with active = true draws "▼" (Icon::OutputFilterOn), not "▽"
}
#[test]
fn narrow_bar_drops_highest_priority_number_first() {
    // the same rule as today's `fit`, now at icon level only; whole groups never leave a double gap at the end
}
#[test]
fn nerd_glyph_is_followed_by_a_space() {
    // set = Nerd: the cell after every glyph is ' '
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib button_bar`
Expected: FAIL (compilation: the new fields do not exist).

- [ ] **Step 3: Implement**

- Mudar `Button`, `ButtonBar` e o `HitMap` conforme as Interfaces.
- Adicionar as `Msg::Tip*` em `src/i18n.rs`.
- Os chamadores em `src/app/buttons.rs`, `src/app/draw.rs` e `src/ui/statusbar.rs`
  passam a compilar com valores provisórios (`Icon` da tabela, `description` da
  `Msg::Tip*`, `group` 1). A Task 3 coloca os definitivos.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --lib button_bar`
Expected: PASS. (Os snapshots de `tests/buttons_flow.rs` ficam vermelhos até a Task 3.)

- [ ] **Step 5: Commit**

```bash
git add src/ui/button_bar.rs src/ui/hit.rs src/i18n.rs src/app/buttons.rs src/app/draw.rs src/ui/statusbar.rs
git commit -m "feat: icon-only button bar with groups and tips"
```

---

### Task 3: Listas de botões de §7 e bordas de cima

**Files:**
- Modify: `src/app/buttons.rs`, `src/app/draw.rs` (`draw_bar`, `draw_bottom_titles`).
- Modify: `src/ui/result_panel.rs`, `src/ui/output_panel.rs`, `src/ui/ai_panel.rs`,
  `src/ui/plan_view.rs`. Os blocos não desenham título à esquerda.
- Test: `tests/buttons_flow.rs` (snapshots e fluxos), `tests/icons_flow.rs` (novo).

**Interfaces:**
- Consumes: Task 2.
- Produces:
  - `fn draw_bar(&self, f, rect, buttons, panel, hits, at: BarAt)`, com
    `enum BarAt { AfterTitle(u16), Start }`. A barra fica na **linha de cima**
    (`rect.y`).
  - Arquivos e Bancos: `AfterTitle`, depois do título com 1 `─` antes.
  - Dock: `Start`, logo depois do `╭ `.
  - Editor: a Task 5 coloca a barra depois do cabeçalho.

- [ ] **Step 1: Write the failing tests** (em `tests/icons_flow.rs`, `TestApp::with_buttons()`, 120x40)

```rust
#[test] fn files_and_databases_buttons_on_top_border() {
    // line of "╭ Files" contains "+ +/ ✎ ✗ ⌕"; its "╰" line has only "─"
}
#[test] fn result_border_starts_with_grouped_icons_and_no_title() {
    // after running a SELECT: dock top line starts "╭ ⧉ ⎘  ⌕  ⊡ ⬚  ⤓ ─" and has no "Result —"
}
#[test] fn result_search_adds_arrows_next_to_find() { /* "⌕ ↑ ↓" while searching */ }
#[test] fn plan_border_icons() { /* "¶  ⊡ ⇕  ⧉" for a plan tab */ }
#[test] fn output_border_icons_and_active_filter() { /* "▽ ⌕  ↯  ↗ ⊡ ⧉"; after filter → "▼" */ }
#[test] fn ai_border_icons_with_and_without_tx() {
    // "➤ ■  ✚ ◐  ⚿"-shaped without calls/tx; with the agent's tx open "✓ ↺" appear as group 3
}
#[test] fn narrow_dock_shows_active_tab_name_clickable() {
    // 80x24 with side panels: dock top ends with " Result ╮"; a click on it shows Output
}
#[test] fn bottom_borders_are_clean() { /* every "╰" line of the screen is "╰─…─╯" */ }
#[test] fn clicking_an_icon_dispatches_its_action() { /* click "⤓" opens Export */ }
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --test icons_flow`
Expected: FAIL.

- [ ] **Step 3: Implement**

- As listas seguem §7.3 a §7.6: ação, `Icon`, grupo, a `Msg::Tip*` e a mesma
  `priority` de hoje.
- `draw_bar` usa `BarAt`.
- **`draw_bottom_titles`:** abaixo de `BOTTOM_TITLES_MIN`, desenha só o nome da aba
  ativa, alinhado à direita. O alvo é `Target::BottomTab(next)`, com a ordem Result →
  Output → AI → Result. Isso vale com e sem botões.
- Os blocos do Result, Output, IA e Plan perdem o `.title(...)` da esquerda.
- O resumo vai para a barra de status na Task 6. Até lá ele simplesmente não aparece.

- [ ] **Step 4: Run tests**

Run: `INSTA_UPDATE=always cargo test`. Ler cada `.snap` alterado contra §7, e depois
rodar `cargo test`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests
git commit -m "feat: icon bars on the top borders, clean bottoms, narrow dock name"
```

---

### Task 4: Hover, modo 1003 e `Tooltip`

**Files:**
- Create: `src/ui/tooltip.rs`.
- Modify:
  - `src/main.rs` (modos e laço);
  - `src/app/mouse.rs` (`pointer_moved`);
  - `src/app/mod.rs` (estado de hover, `next_wakeup`, `poll_timers`);
  - `src/app/draw.rs` (desenhar por último);
  - `src/ui/theme.rs` (`tooltip_bg`, configurável em `[theme]`).
- Test: `src/ui/tooltip.rs` (unit), `src/main.rs` (unit), `tests/icons_flow.rs`.

**Interfaces:**
- Consumes: `Tip`, `HitMap::tip_at` (Task 2).
- Produces:
  - `Tooltip { tip: &Tip, anchor: Rect, below: bool, theme: &Theme }`;
  - `Tooltip::area(&self, screen: Rect) -> Rect`, que é pura;
  - `impl Widget`.
  - `App::pointer_moved(&mut self, x: u16, y: u16) -> bool` (true = redesenhar);
  - `App::wants_pointer_motion(&self) -> bool` (= `buttons_on()`);
  - `EnableMouse { motion: bool }`.
  - `const TOOLTIP_DELAY: Duration = 300 ms`.

- [ ] **Step 1: Write the failing tests**

```rust
// tooltip.rs
#[test] fn area_below_starts_two_columns_before_the_icon() {}
#[test] fn area_above_for_the_status_bar() {}
#[test] fn tooltip_area_slides_inside_screen() { /* anchor at x = width-1, y = height-1 → area inside screen, not covering anchor */ }
#[test] fn description_wraps_at_40_columns_max_3_lines() {}
#[test] fn key_right_aligned_and_absent_key_leaves_no_gap() {}
// main.rs (replaces mouse_commands_write_modes_1000_1002_1006_and_never_1003)
#[test] fn mouse_commands_write_1003_only_with_motion() {
    // EnableMouse{motion:false} has no "1003"; {motion:true} has "\x1b[?1003h"; DisableMouse has "\x1b[?1003l"
}
// icons_flow.rs
#[test] fn moving_within_a_button_needs_no_redraw() { /* second pointer_moved on same icon → false */ }
#[test] fn entering_and_leaving_buttons_redraws_once_each() {}
#[test] fn tooltip_appears_after_delay_and_hides_on_key_click_scroll() {
    // uses set_mouse_clock / mouse_wait: before 300 ms no box; after it box with "Export" and "e"
}
#[test] fn tooltip_hidden_under_modal() {}
#[test] fn resize_hides_tooltip() {}
#[test] fn tooltip_shows_remapped_key_and_none() {}
#[test] fn disabled_button_shows_dim_tooltip() {}
#[test] fn toggle_buttons_flips_pointer_motion() { /* wants_pointer_motion follows ToggleButtons */ }
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib tooltip && cargo test --bin databasetui && cargo test --test icons_flow`
Expected: FAIL.

- [ ] **Step 3: Implement**

- **`main.rs`:**
  - Com `Moved`, chama `redraw |= app.pointer_moved(x, y)` e `continue`. Não chama
    `handle`.
  - Depois de cada lote, compara `app.wants_pointer_motion()` com o último valor
    escrito e escreve `?1003h` ou `?1003l` quando ele mudar.
- **`App`:**
  - Guarda `hover: Option<Hover { rect: Rect, since: Instant, shown: bool }>`.
  - `pointer_moved` usa `self.hits.tip_at`.
  - Com um modal aberto, nenhum hover vale.
  - `next_wakeup` inclui `since + TOOLTIP_DELAY` enquanto `!shown`.
  - Tecla, clique, rolagem, resize e abrir modal limpam o hover.
- **`draw`:** termina com o `Tooltip`, quando `shown`. Botão numa borda de cima → abaixo;
  linha de status → acima.

- [ ] **Step 4: Run tests**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests
git commit -m "feat: hover tooltips with pointer motion only when buttons are on"
```

---

### Task 5: Cabeçalho do editor e barra de abas

**Files:**
- Modify:
  - `src/app/draw.rs` (`editor_header_parts`, `editor_header_hits`);
  - `src/app/buttons.rs` (`editor_buttons`);
  - `src/ui/tabs_bar.rs` (`TabLabel`, desenho, alvos);
  - `src/app/tabs.rs` ou onde os `TabLabel` são montados.
- Test: `src/ui/tabs_bar.rs` (unit), `tests/icons_flow.rs`.

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces:
  - `TabLabel` perde `conn_label` e `database` e ganha `icon: Option<&'static str>`.
    Mantém `production`, `dirty`, `running`, `tx` e `tx_mode`.
  - O `●` de não salvo da **aba ativa** registra
    `Target::Button { id: ButtonId::Action(Action::Save), panel: Some(Focus::Editor) }`
    com `Tip` `TipSave`.
  - Numa aba de fundo, o clique continua só ativando a aba (Ruling: salvar uma aba que
    não está à vista surpreende).
  - `pub const SPINNER: [&str; 4]` (`⠋ ⠙ ⠹ ⠸`) em `src/ui/tabs_bar.rs`, com o quadro
    escolhido por `App` a cada 250 ms enquanto algo executa.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn tab_shows_only_icon_title_dirty_and_tx() { /* "📄 revenue.sql● TX", no "[" */ }
#[test] fn production_tab_has_red_marker_and_name() {}
#[test] fn running_tab_shows_spinner_not_play() { /* "⠋" and no "▶ " */ }
#[test] fn none_set_tab_has_no_icon() {}
#[test] fn editor_header_engine_name_tx_then_buttons() {
    // "╭ 🐘 shop/dbtui TX ─ ▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕ ─" (Postgres fixture or FakeSession with that kind)
}
#[test] fn editor_header_without_connection_is_dim_choose_connection() {}
#[test] fn clicking_connection_name_opens_chooser_with_tooltip_text() {}
#[test] fn clicking_dirty_dot_saves_active_tab() {}
#[test] fn editor_bottom_border_is_clean() {}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib tabs_bar && cargo test --test icons_flow editor_header`
Expected: FAIL.

- [ ] **Step 3: Implement**

- **Cabeçalho:** ícone do motor (`Icon::Engine(kind)`, com `engine_color` em `nerd`),
  `●` de produção antes dele, `conn/db` em negrito (produção: cor e negrito), e o `TX`
  clicável de hoje. Depois `─`, e então a barra do editor (§7.1, com `◆` e `⌕`; sem
  Save e Replace).
- **Spinner:**
  - `App` expõe o quadro do spinner.
  - `next_wakeup` acorda a cada 250 ms enquanto há execução (`tab.is_busy()` em
    alguma aba).
  - A barra de status usa o mesmo spinner na Task 6.

- [ ] **Step 4: Run tests**

Run: `INSTA_UPDATE=always cargo test`. Conferir os `.snap` alterados contra §7.1, §7.2 e
§10, e depois rodar `cargo test`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests
git commit -m "feat: editor header with engine and buttons, tabs show only the file"
```

---

### Task 6: Barra de status, resumo do resultado e cabeçalho da IA

**Files:**
- Modify:
  - `src/ui/statusbar.rs`;
  - `src/app/draw.rs` (o que é passado ao `StatusBar`);
  - `src/app/buttons.rs` (`status_buttons`, §7.8);
  - `src/app/keys.rs` (`status_hint`);
  - `src/ui/result_panel.rs` (`title` → `summary`);
  - `src/ui/plan_view.rs` (`title`, reaproveitado no resumo);
  - `src/ui/ai_panel.rs` (`header`).
- Test: os units desses arquivos e `tests/icons_flow.rs`.

**Interfaces:**
- Consumes: Tasks 2–5.
- Produces:
  - `pub fn summary(tab: &ResultTab) -> Option<(String, SummaryTone)>` em
    `result_panel.rs`, com `enum SummaryTone { Ok, Stopped, Error, Plan }`. Os textos
    da tabela §8.1 usam as `Msg` de hoje, sem o "Result —".
  - `StatusBar { left: Line<'a>, theme, buttons: Option<&[Button]>, set, hovered, hits }`.
    O `message` e o `hint` separados saem: o `App` monta a `Line`.
  - `App::status_left(&self) -> Line<'static>`: os segmentos de §8, separados por 3
    espaços.
  - `Bindings::status_hint(&self, with_help: bool) -> String`.
  - `AiPanel::header` mostra `Anthropic · modelo` com os botões ligados, e acrescenta
    `mode: ● Free` com `buttons_on() == false`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn summary_texts() {
    // complete 7 rows 14 ms → "✓ 7 rows · 14 ms"; incomplete → "✓ 500+ rows · …"; affected; done; stopped "■ … stopped"; error "✗ Error · 1 ms"; plan → plan_view::title text
}
#[test] fn status_left_priority() {
    // message > running ("⠋ Running… 3 s") > connecting > summary > hint; vim badge first; agent tx segment last
}
#[test] fn summary_survives_a_key_message_does_not() {}
#[test] fn switching_tabs_switches_summary() {}
#[test] fn left_side_truncates_with_ellipsis_at_80_columns() {}
#[test] fn hint_drops_help_and_quit_with_buttons_on() {}
#[test] fn buttons_off_keeps_mode_help_and_dock_name() {
    // buttons=false: hint has "F12 Help"; AI header has "mode: ● Free"; narrow dock still shows " Result ╮"; no "▤" on the status line
}
#[test] fn status_right_icons_lit_for_shown_panels() { /* "▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ?" with Result lit */ }
#[test] fn agent_tx_segment_shows_count_and_keys() { /* "● … (1 …)   F7 Commit   F8 Rollback" in warning color */ }
#[test] fn ai_header_shows_only_provider_and_model() {}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib statusbar result_panel ai_panel && cargo test --test icons_flow status`
Expected: FAIL.

- [ ] **Step 3: Implement**

- **Lado esquerdo da barra:** sai do `App` (`status_left`), na ordem de §8. O widget só
  corta com `…` e desenha os ícones à direita.
- **Contagem de transação do agente:** é a mesma que o `AiPanel` recebe hoje
  (`self.tx`).
- **`status_hint(with_help)`:**
  - Com `with_help = true`, é a lista de hoje.
  - Com `false`, sai Help e Quit.
  - O `App` passa `!buttons_on()`.

- [ ] **Step 4: Run tests**

Run: `INSTA_UPDATE=always cargo test`. Conferir os `.snap` contra §8 e §10, e depois
rodar `cargo test`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests
git commit -m "feat: status bar shows the result summary, agent tx and icon toggles"
```

---

### Task 7: Ícones da árvore e dos arquivos

**Files:**
- Modify: `src/ui/db_tree.rs` (as linhas), `src/ui/files_panel.rs` (as linhas).
- Test: os units desses arquivos e `tests/icons_flow.rs` (snapshots nos três conjuntos).

**Interfaces:**
- Consumes: `glyph`, `engine_color`, `App::icons()` (passado aos widgets como
  `set: IconSet`).

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn tree_icons_per_kind() {
    // conn row: engine icon (production: "● " then icon); database: 🛢️; schema closed 📁 / open 📂; table: no icon
}
#[test] fn files_icons() { /* file 📄; folder 📁/📂 */ }
#[test] fn none_set_draws_no_emoji_anywhere() {
    // full screen, IconSet::None: no char with width 2 in the buffer
}
#[test] fn tree_snapshot_emoji_nerd_none() { /* insta, 120x40, three snaps */ }
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib db_tree files_panel && cargo test --test icons_flow tree`
Expected: FAIL.

- [ ] **Step 3: Implement**

- O ícone entra entre o marcador `▸`/`▾` e o nome, seguido de um espaço.
- O `●` de produção (`r.icon`) fica antes do ícone do motor.
- Os alvos (`TreeRow`, `TreeMarker`) não mudam de coluna.

- [ ] **Step 4: Run tests**

Run: `INSTA_UPDATE=always cargo test`. Conferir e depois rodar `cargo test`.
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests
git commit -m "feat: engine, database, schema and file icons in the trees"
```

---

### Task 8: Barra de busca, documentação e regravação

**Files:**
- Modify: `src/ui/find_bar.rs` (os segmentos sem colchetes, mais `Tip`).
- Modify (docs):
  - `docs/{en,pt-BR}/guides/mouse.md` (tooltip, a posição dos botões, a barra de
    status, e o tmux sem 1003);
  - `docs/{en,pt-BR}/faq.md` (ícones desalinhados ou quadrados → `icons`);
  - `docs/{en,pt-BR}/guides/production-safety.md` (o aviso na aba e no cabeçalho).
- Regravar: `scripts/demos.sh` (local, se o `vhs` estiver disponível; senão o workflow
  `.github/workflows/demos.yml`). Commitar a mídia regravada.
- Test: `src/ui/find_bar.rs` (unit), `tests/docs_links.rs` e `tests/docs_shortcuts*.rs`
  (já existem).

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn find_bar_without_brackets() { /* "Aa W .*  ↑ ↓  ×"; replace row "Replace  Replace all" */ }
#[test] fn find_bar_buttons_have_tips() { /* hits.tip_at on "Aa" → name/key/TipCase */ }
```

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib find_bar`
Expected: FAIL.

- [ ] **Step 3: Implement**

- Implementar a barra de busca (§7.7).
- Escrever os docs.
- Regravar a mídia e conferir 3 quadros (editor, Output, IA) contra os mockups de §7.

- [ ] **Step 4: Run the full suite**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -A src tests docs site scripts
git commit -m "feat: find bar icons; docs and media for the icon redesign"
```
