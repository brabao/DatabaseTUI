# Botões clicáveis — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Botões clicáveis nas bordas dos painéis, na barra de abas, na barra de status e nos diálogos, ligados por uma única chave `buttons` (padrão `true`), para que quem não conhece os atalhos faça o trabalho do dia a dia só com cliques.

**Architecture:** Um widget puro `ui::button_bar` decide quais botões cabem numa linha (com degradação determinística) e registra cada um no `HitMap` como `Target::Button { id, panel }`. Um módulo novo `app::buttons` monta as listas de botões a partir do estado do `App` e as desenha **depois** de `push_dividers`, para que fiquem na frente das divisórias. O clique (pressionar e soltar no mesmo botão) foca o painel dono e chama `App::dispatch(Action)`, o mesmo caminho da tecla. Botões de diálogo simulam a tecla da dica atual via `route_key`.

**Tech Stack:** o atual (Rust, ratatui, crossterm, insta). Nenhuma dependência nova.

**Spec:** `docs/superpowers/specs/2026-12-07-botoes-clicaveis-design.md` (seções citadas como §N).

## Global Constraints

- MSRV **1.94**; edition 2021; nenhuma dependência nova.
- Código, identificadores, comentários, rustdoc e commits em **inglês**; Conventional Commits; todo item `pub` com doc comment; nada de `unwrap()`/`expect()` fora de testes.
- Todo texto de interface via `i18n::Msg`, com `en` e `pt-BR` (tabela "Textos" abaixo).
- Botões aparecem só quando `App::buttons_on()` = `mouse_enabled && buttons` (§5.1).
- **Anti-regressão (§2):** com os botões desligados, nenhum snapshot existente muda. `TestApp` passa a construir com `buttons = false`; testes novos usam `TestApp::with_buttons()`. Widgets testados direto (`ModalView`, `TabsBar`, `StatusBar`, `FindBar`) ganham o campo `buttons: bool`/`Option<…>` e os testes atuais passam `false`/`None`.
- Todo botão de painel chama `App::dispatch` com uma `Action` existente, exceto `ShowPanel`, `CloseTabAt` e `Find(FindButton)` (§5.3).
- Texto da tecla no rótulo = `Bindings::key_of(action)` (tecla efetiva, remapeamento incluído); `None` → rótulo sem tecla.
- Ícones só de uma ou duas colunas, da lista da tabela "Textos"; nada de emoji (§5.6).
- Botões desativados: `theme.dim`, **não** registrados no `HitMap`.
- Verificação de cada tarefa: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

### Textos (`Msg`, en / pt-BR) e ícones

| Msg | en | pt-BR | Ícone |
|---|---|---|---|
| `KeyToggleButtons` | Show/hide buttons | Mostrar/ocultar botões | |
| `ButtonsOn` / `ButtonsOff` | Buttons: on / Buttons: off | Botões: ligados / Botões: desligados | |
| `BtnMax` | Max | Max | `M` |
| `BtnPalette` | Commands | Comandos | `≡` |
| `BtnHelp` | Help | Ajuda | `?` |
| `BtnConfirm` | Confirm | Confirmar | |
| `BtnCancel` | Cancel | Cancelar | |
| `BtnOk` | OK | OK | |
| `BtnRunAnyway` | Run anyway | Executar mesmo assim | |
| `BtnAllow` / `BtnDeny` | Allow / Deny | Permitir / Negar | |
| `BtnSave` | Save | Salvar | |
| `BtnTestConnection` | Test connection | Testar conexão | |
| `BtnConnect` | Connect | Conectar | |
| `BtnCommit` / `BtnRollback` | Commit / Rollback | Commit / Rollback | |
| `BtnChoose` / `BtnNew` / `BtnBack` | Choose / New / Back | Escolher / Nova / Voltar | |
| `BtnCopy` / `BtnCopyAs` / `BtnExport` | Copy / Copy as / Export | Copiar / Copiar como / Exportar | |
| `BtnDeleteKey` | Delete saved key | Apagar chave salva | |
| `BtnTrust` / `BtnRefuse` | Trust / Refuse | Confiar / Recusar | |
| `BtnSend` | Send | Enviar | |
| `BtnWrap` / `BtnClose` | Wrap lines / Close | Quebrar linhas / Fechar | |
| `BtnRun` / `BtnStop` | Run / Stop | Executar / Parar | `▶` / `■` |
| `BtnExplain` / `BtnExplainAnalyze` | Explain / Explain Analyze | Explain / Explain Analyze | |
| `BtnFormat` | Format | Formatar | |
| `BtnFind` / `BtnReplace` / `BtnReplaceAll` | Find / Replace / Replace all | Buscar / Substituir / Substituir tudo | `⌕` (Find) |
| `BtnChooseConnection` | Choose connection | Escolher conexão | |
| `BtnNewFile` / `BtnNewFolder` | New file / New folder | Novo arquivo / Nova pasta | `+` / `+/` |
| `BtnRename` / `BtnEdit` / `BtnDelete` | Rename / Edit / Delete | Renomear / Editar / Excluir | `✎` / `✎` / `✗` |
| `BtnFilter` / `BtnReload` | Filter / Reload | Filtrar / Recarregar | `⌕` / `↻` |
| `BtnNewConnection` | New connection | Nova conexão | `+` |
| `BtnPrev` / `BtnNext` | Previous / Next | Anterior / Próximo | `◂` / `▸` (resultados), `↑` / `↓` (buscas) |
| `BtnViewValue` / `BtnSelectAll` | View value / Select all | Ver valor / Selecionar tudo | |
| `BtnTreeText` / `BtnDetails` / `BtnExpand` / `BtnCopyPlan` | Tree/Text / Details / Expand / Copy plan | Árvore/Texto / Detalhes / Expandir / Copiar plano | |
| `BtnGoToError` / `BtnOpenInConsole` / `BtnViewSql` / `BtnCopySql` | Go to error / Open in console / View SQL / Copy SQL | Ir ao erro / Abrir em console / Ver SQL / Copiar SQL | |
| `BtnNewConversation` / `BtnApiKey` / `BtnSetKey` | New conversation / API key / Set key | Nova conversa / Chave da API / Definir chave | |

Os botões de painel na barra de status usam os títulos que já existem (`Msg` de Arquivos, Bancos, Result, Output, IA) e, como ícone, a inicial do título traduzido. Os rótulos de modo da IA e de filtro do Output reutilizam os `Msg` que o painel já mostra.

## Review Focus

1. **Terminal estreito e painéis minúsculos** (coluna da esquerda com 16 colunas, painel com 2 linhas, 80x24 com nome de conexão longo no cabeçalho): nada entra em pânico, nenhum botão sobrescreve título, e os botões somem por prioridade. → testes nas Tarefas 2, 5 e 8.
2. **Duplo clique rápido num botão** (duas soltadas em 400 ms): a ação roda uma vez por soltada, nunca duas por uma; `[▶ Executar]` com comando rodando passa pela mesma confirmação que `F5`. → teste na Tarefa 3.
3. **Pressionar num botão e soltar fora** (ou arrastar a partir de um botão sobre uma divisória): nada dispara, e arrastar a partir do `─` da mesma borda continua redimensionando. → testes nas Tarefas 3 e 5.
4. **Ação remapeada ou sem tecla** (`[keys] run = ["F10"]`, ou ação sem atalho): o rótulo mostra `F10`, ou fica sem tecla; o botão funciona igual. → teste na Tarefa 5.
5. **O estado muda entre o pressionar e o soltar** (o resultado termina e a lista de botões se desloca): só dispara se o botão sob o ponteiro na soltada for o mesmo `ButtonId` do pressionar. → teste na Tarefa 3.

---

## Mapa de arquivos

| Arquivo | Responsabilidade |
|---|---|
| `src/config/settings.rs` | campo `buttons: bool` (padrão `true`) |
| `src/ui/button_bar.rs` (novo) | `Button`, `ButtonId`, `FindButton`, `Tone`, `Level`, `fit`, `ButtonBar::draw` |
| `src/ui/hit.rs` | `Target::Button { id, panel }`, `Target::ModalButton(usize)`, `Target::ModalClose`, `Target::ModalField(FieldHit)` |
| `src/app/buttons.rs` (novo) | listas de botões por lugar e `App::draw_buttons`; `App::press_button` |
| `src/app/layout.rs` | `show_panel` (alternar de verdade) |
| `src/app/mouse.rs` | pressionar/soltar em botões, diálogos e campos |
| `src/app/draw.rs` | chama `draw_buttons` depois de `push_dividers`; cabeçalho clicável |
| `src/app/keys.rs` | `Action::ToggleButtons`; `Bindings::key_of` público |
| `src/ui/statusbar.rs`, `src/ui/tabs_bar.rs`, `src/ui/find_bar.rs`, `src/ui/modal.rs` | campo `buttons` e retângulos dos botões |
| `src/editor/find.rs` | `FindState::toggle_option` público |
| `src/editor/vim/mod.rs` | `Vim::clear_pending` `pub(crate)` |
| `tests/common/app.rs` | `buttons = false` por padrão; `TestApp::with_buttons()` |
| `tests/buttons_flow.rs` (novo) | fluxos de clique de ponta a ponta |
| docs | `reference/config.md`, `guides/mouse.md`, `faq.md` (en e pt-BR), `CHANGELOG.md` |

---

### Task 1: Chave `buttons` e `ToggleButtons`

**Files:**
- Modify: `src/config/settings.rs` (struct `Settings` ~l.440, `Default` ~l.479, testes ~l.644)
- Modify: `src/app/mod.rs` (campo `buttons: bool` ao lado de `mouse_enabled`, ~l.297 e ~l.509; `dispatch`)
- Modify: `src/app/keys.rs` (`Action`, `ALL`, `PALETTE_ONLY`, `Msg` e nome de configuração `toggle_buttons`)
- Modify: `src/i18n.rs`
- Modify: `tests/common/app.rs` (`build_full`)
- Modify: `docs/en/reference/config.md`, `docs/pt-BR/reference/config.md`

**Interfaces:**
- Produces: `Settings::buttons: bool`; `App::buttons_on(&self) -> bool`; `Action::ToggleButtons`; `TestApp::with_buttons() -> TestApp`.

- [ ] **Step 1: Testes que falham**

Em `settings.rs`: `buttons_are_on_unless_the_file_says_otherwise` — `Settings::default().buttons == true`; arquivo com `buttons = false` → `false`, sem aviso; `buttons = "x"` → aviso igual ao de `mouse` inválido.
Em `tests/buttons_flow.rs` (novo): `palette_toggles_buttons` — `TestApp::with_buttons()`, `t.app.buttons_on() == true`; disparar `Action::ToggleButtons` pela paleta (`Ctrl+P`, digitar "botões"/"buttons" conforme o locale do teste, `Enter`) → `buttons_on() == false` e status `tr(Msg::ButtonsOff)`; `mouse_off_hides_buttons` — `TestApp::with_settings(|s| { s.buttons = true; s.mouse = false })` → `buttons_on() == false`.

- [ ] **Step 2:** `cargo test buttons` — FAIL (campo e ação inexistentes).

- [ ] **Step 3: Implementar**

`buttons: bool` em `Settings` como `mouse`. `App { buttons: bool }` iniciado de `settings.buttons`; `pub fn buttons_on(&self) -> bool { self.mouse_enabled && self.buttons }`. `Action::ToggleButtons` só na paleta (mesmo tratamento de `ToggleKeymap` em todas as listas de `keys.rs`), nome de configuração `toggle_buttons`, `Msg::KeyToggleButtons`; `dispatch` inverte `self.buttons` e mostra `ButtonsOn`/`ButtonsOff` como `MessageLevel::Info`. Em `build_full`, `settings.buttons = false` **antes** de `tweak`; `with_buttons()` = `with_settings(|s| s.buttons = true)`. Documentar `buttons` em `config.md` (en e pt-BR) — `tests/docs_config.rs` exige.

- [ ] **Step 4:** `cargo test` — PASS (inclui `docs_config`, `docs_shortcuts*` e todos os snapshots sem mudança).

- [ ] **Step 5: Commit** — `feat(app): buttons setting and palette toggle`

---

### Task 2: Widget `ButtonBar`

**Files:**
- Create: `src/ui/button_bar.rs` (+ `pub mod button_bar;` em `src/ui/mod.rs`)
- Modify: `src/ui/hit.rs`

**Interfaces:**
- Consumes: `HitMap::push`, `Theme`, `Focus`, `PanelKey`, `Action`.
- Produces:

```rust
pub enum FindButton { Prev, Next, Case, Word, Regex, Replace, ReplaceAll, Close }
pub enum ButtonId { Action(Action), ShowPanel(PanelKey), CloseTabAt(usize), Find(FindButton) }
pub enum Tone { Normal, Danger }
pub enum Level { Full, NoKey, Icon }
pub struct Button {
    pub id: ButtonId, pub label: String, pub icon: Option<&'static str>,
    pub key: Option<String>, pub enabled: bool, pub active: bool,
    pub tone: Tone, pub priority: u8,
}
pub fn fit(buttons: &[Button], max: u16) -> (Level, Vec<usize>);
pub struct ButtonBar<'a> { pub buttons: &'a [Button], pub theme: &'a Theme, pub panel: Option<Focus> }
impl ButtonBar<'_> {
    /// Draws at (x, y) in at most `max` cells; returns the cells used.
    pub fn draw(&self, buf: &mut Buffer, x: u16, y: u16, max: u16, hits: Option<&mut HitMap>) -> u16;
    /// The rectangles `draw` would give each shown button (index into `buttons`).
    pub fn rects(&self, x: u16, y: u16, max: u16) -> Vec<(usize, Rect)>;
}
```

`Target` ganha `Button { id: ButtonId, panel: Option<Focus> }`, `ModalButton(usize)`, `ModalClose` (todos `Copy + Eq`; `ButtonId`, `FindButton` derivam `Debug, Clone, Copy, PartialEq, Eq`).

- [ ] **Step 1: Testes que falham** (em `button_bar.rs`)

Com três botões `▶ Run F5` (pri 1), `■ Stop F9` (pri 1), `Format` (pri 2, sem ícone, sem tecla):
- `fits_full_when_there_is_room`: `fit(&b, 60) == (Level::Full, vec![0,1,2])`, texto desenhado `"[▶ Run F5][■ Stop F9][Format]"`.
- `drops_the_key_first`: largura exata de `"[▶ Run][■ Stop][Format]"` → `Level::NoKey`.
- `then_icons_only`: largura de `"[▶][■][Format]"` → `Level::Icon` (botão sem ícone mostra o rótulo).
- `then_drops_lowest_priority_last_first`: `max = 6` → `(Level::Icon, vec![0,1])`, texto `"[▶][■]"`.
- `nothing_fits`: `max = 2` → `vec![]`, desenha nada, devolve 0.
- `disabled_is_dim_and_not_registered`: botão `enabled: false` desenhado com `theme.dim`; `HitMap` sem região para ele.
- `active_uses_accent`, `danger_uses_error`.
- `rects_match_draw`: `rects` devolve exatamente as células que `draw` pintou para cada botão.

- [ ] **Step 2:** `cargo test button_bar` — FAIL.

- [ ] **Step 3: Implementar `fit`, `draw`, `rects`**

Algoritmo de `fit` (o resto o construtor decide): partindo de todos os índices, tentar `Full`, `NoKey`, `Icon`; o primeiro nível cuja soma de larguras ≤ `max` vence. Se nenhum couber, retirar o botão de **maior** `priority` (empate: o mais à direita) e recomeçar em `Full`. Largura de um botão = `2 + largura(conteúdo)`; conteúdo `Full` = `[ícone " "] rótulo [" " tecla]`; `NoKey` = sem a tecla; `Icon` = o ícone, ou o rótulo sem ícone. Botões colados (`][`). Cores: normal `theme.text`, `active` `theme.accent` + bold, `Danger` `theme.error`, desativado `theme.dim`. `draw` registra `Target::Button { id, panel: self.panel }` só para habilitados.

- [ ] **Step 4:** `cargo test button_bar` — PASS.

- [ ] **Step 5: Commit** — `feat(ui): button bar widget`

---

### Task 3: Clique em botões e barra de status

**Files:**
- Create: `src/app/buttons.rs` (+ `mod buttons;` em `src/app/mod.rs`)
- Modify: `src/app/layout.rs` (nova `show_panel` ao lado de `panel_key`, ~l.151)
- Modify: `src/app/mouse.rs` (`mouse_down` ~l.123, `mouse_up` ~l.224)
- Modify: `src/app/keys.rs` (`first_key` → `pub fn key_of(&self, a: Action) -> Option<String>`, mantendo `key_hint`)
- Modify: `src/editor/vim/mod.rs` (`clear_pending` → `pub(crate)`)
- Modify: `src/ui/statusbar.rs`, `src/app/draw.rs` (~l.361)
- Test: `src/app/layout.rs`, `tests/buttons_flow.rs`

**Interfaces:**
- Consumes: Task 2 inteira; `App::buttons_on`.
- Produces:
  - `pub fn show_panel(v: &mut Visibility, focus: Focus, panel: PanelKey) -> Focus`
  - `impl App { pub(super) fn press_button(&mut self, id: ButtonId, panel: Option<Focus>) -> Control; pub(super) fn draw_buttons(&mut self, f: &mut Frame, r: &Rects, hits: &mut HitMap); fn status_buttons(&self) -> (Vec<Button>, Vec<Button>) }`
  - `StatusBar { …, buttons: Option<(&'a [Button], &'a [Button])>, hits: Option<&'a mut HitMap> }`

- [ ] **Step 1: Testes que falham**

Em `layout.rs`: `show_panel_hides_a_visible_panel_even_unfocused` (Files visível, foco no editor → escondido, foco continua no editor); `show_panel_shows_and_focuses_a_hidden_one`; `show_panel_switches_the_dock_tab` (dock em Output, `Bottom(Result)` → dock em Result e foco no dock); `show_panel_leaves_fullscreen`.

Em `buttons_flow.rs` (120x40, `with_buttons`), localizando o botão com `find_on_screen`:
- `status_bar_brings_back_a_hidden_panel`: `F1` duas vezes esconde Arquivos; clicar `[Arquivos]` na última linha → Arquivos visível e focado.
- `status_bar_hides_a_visible_panel`: clicar `[Bancos]` com foco no editor → Bancos escondido.
- `palette_and_help_buttons`: `[≡ Comandos]` abre `Modal::Palette`; `[? Ajuda]` abre `Modal::Help`.
- `release_elsewhere_does_nothing`: pressionar em `[Arquivos]`, soltar duas células à direita do botão → nada muda.
- `double_click_runs_once_per_release`: `double_click` em `[Max]` → fullscreen ligado e desligado (duas soltadas), nunca ligado-desligado-ligado.
- `release_needs_the_same_button`: pressionar em `[Arquivos]` e soltar em `[Bancos]` → nenhum dos dois dispara (a regra que também cobre uma lista que se deslocou entre o pressionar e o soltar).
- `buttons_off_status_bar_is_unchanged`: `TestApp::new()` → a última linha é a de hoje (sem `[`).
- `vim_click_clears_a_pending_count`: `TestApp::vim()` com botões, digitar `3`, clicar `[Max]` → `pending_keys()` vazio.

- [ ] **Step 2:** `cargo test --test buttons_flow` e `cargo test show_panel` — FAIL.

- [ ] **Step 3: Implementar**

`mouse_down`: `Target::Button { .. }` guarda `self.mouse.press = Some(Press { target, count })` (como as abas). `mouse_up`: se o alvo sob o ponteiro é **igual** ao `press.target` e é `Target::Button { id, panel }`, chama `press_button(id, panel)` uma vez. `press_button`: com `panel = Some(p)`, foca `p` primeiro; com a aba ativa em vim, `clear_pending()`; então `ButtonId::Action(a)` → `self.dispatch(a)`; `ShowPanel(p)` → `self.focus = show_panel(&mut self.vis, self.focus, p)`; os outros dois ficam para as Tarefas 6 e 7 (por ora `Control::Continue`).

Barra de status (§6.6): grupo esquerdo `[Arquivos][Bancos][Result][Output][IA][Max]` depois do rótulo de modo do vim (`ShowPanel`, `active` = visível; `Max` → `Action::Fullscreen`, `active` = fullscreen); grupo direito `[≡ Comandos][? Ajuda]` (`CommandPalette`, `Help`). Cada grupo é uma `ButtonBar` sem `panel`. Ordem de espaço: o grupo direito primeiro (até metade da linha), depois o esquerdo (o que sobrar menos 20 colunas para a mensagem), e a dica/mensagem no meio com as regras de hoje. `buttons: None` → render idêntico ao atual. `draw.rs` passa `buttons` só se `buttons_on()`. `draw_buttons` é chamada em `draw.rs` logo após `draw_bottom_titles` (e antes da barra de status ser desenhada não importa: o importante é registrar **depois** de `push_dividers`); nesta tarefa ela ainda não desenha nada além do que a barra de status registra.

- [ ] **Step 4:** `cargo test` — PASS; snapshots antigos sem mudança.

- [ ] **Step 5: Commit** — `feat(app): clickable buttons and status bar panel toggles`

---

### Task 4: Botões dos diálogos

**Files:**
- Modify: `src/ui/modal.rs` (`ModalView` ~l.1265, `render` ~l.1597: hoje a dica vai em `title_bottom`)
- Modify: `src/app/mouse.rs` (`mouse_in_modal` ~l.583), `src/app/draw.rs` (~l.370)
- Test: `src/ui/modal.rs` (snapshots novos), `tests/buttons_flow.rs`

**Interfaces:**
- Consumes: Task 2 (`Button`, `fit`, `ButtonBar::rects`), Task 3.
- Produces:

```rust
pub struct DialogButton { pub label: Msg, pub key: KeyEvent, pub key_text: &'static str, pub tone: Tone }
impl ModalView<'_> {
    pub fn buttons(&self) -> Vec<DialogButton>;
    pub fn button_rects(&self, area: Rect) -> Vec<(usize, Rect)>;
    pub fn close_rect(&self, area: Rect) -> Option<Rect>;
}
// ModalView ganha `pub buttons: bool`
```

- [ ] **Step 1: Testes que falham**

Em `modal.rs`: para cada variante de `Modal`, `buttons()` devolve, na ordem, os botões da tabela §6.7, com estas teclas: Confirmar/OK/Salvar/Conectar/Escolher/Copiar/Exportar/Enviar/Permitir/Executar mesmo assim = `Enter`; Cancelar/Fechar/Voltar/Negar = `Esc`; Testar conexão = `Ctrl+T`; Nova = `a`; Commit = `C`; Rollback = `R`; Apagar chave salva = `Ctrl+D`; Confiar = `y`; Recusar = `n`; Copiar (TextView) = `y`; Quebrar linhas = `w`. Paleta: Executar (`Enter`), Fechar. Ajuda: Fechar. Export conectando: só Cancelar. `Tone::Danger` em: Executar mesmo assim, Rollback, e Confirmar quando `on_yes` é `DeleteFile`, `DeleteConnection`, `AbortTx` ou `RunAbortingTx`.
Snapshots 80x24 com `buttons: true` de Confirm (excluir conexão), TxClose, Export e ConnectionForm; e `buttons_false_keeps_the_hint` (o texto da dica continua igual).
Em `buttons_flow.rs`: `dialog_cancel_button_closes` (abrir excluir conexão com `d` em Bancos, clicar `[Cancelar` → `modal` é `None`, conexão continua); `dialog_confirm_button_deletes`; `tx_close_rollback_button` (transação aberta, fechar a aba, clicar `[Rollback` → rollback feito e aba fechada); `close_x_is_esc` (clicar o `×` do canto do diálogo de ajuda → fecha).

- [ ] **Step 2:** `cargo test modal` e `--test buttons_flow` — FAIL.

- [ ] **Step 3: Implementar**

Com `buttons: true`, a borda de baixo do diálogo (onde hoje fica `title_bottom` com a dica) recebe a `ButtonBar` dos `buttons()` (rótulo `tr(label)`, tecla `key_text`), começando na coluna 2 do diálogo; o `×` vai na borda de cima, a duas células do canto direito. Com `false`, nada muda. `draw.rs` registra `Target::ModalButton(i)` para cada `button_rects` e `Target::ModalClose` para `close_rect`, depois de `ModalItem`. Em `mouse_in_modal`, pressionar/soltar no mesmo `ModalButton(i)` → `self.route_key(buttons()[i].key)`; `ModalClose` → `route_key(Esc)`.

- [ ] **Step 4:** `cargo test` — PASS.

- [ ] **Step 5: Commit** — `feat(ui): clickable dialog buttons`

---

### Task 5: Editor — borda de baixo e cabeçalho clicável

**Files:**
- Modify: `src/app/buttons.rs`, `src/app/draw.rs` (`editor_header` ~l.35)
- Test: `tests/buttons_flow.rs`, snapshots em `tests/snapshots/`

**Interfaces:**
- Consumes: Tasks 2–3; `EditorTab::is_busy`, `shown_tx`, `buffer.is_dirty`, `connection_id`.
- Produces: `fn editor_buttons(&self) -> Vec<Button>`; `fn editor_header_hits(&self, editor: Rect) -> Vec<(Rect, ButtonId)>`.

- [ ] **Step 1: Testes que falham** (`buttons_flow.rs`)

- `run_button_runs` (`pick_connection`, `select 1`, clicar `[▶` → um resultado com 1 linha).
- `stop_button_is_dim_until_running`: sem comando rodando, `HitMap` sem `ButtonId::Action(Action::Cancel)`; com comando longo rodando, o clique em `[■` cancela.
- `commit_rollback_only_with_a_transaction` (modo manual, `insert …` → os dois aparecem habilitados; antes, não registrados).
- `remapped_key_shows_on_the_label`: `with_settings` com `s.buttons = true` e `s.keys = KeySettings::from_value(&table["keys"])` para `"[keys]\nrun = \"F10\""` (o mesmo padrão de `tests/app_flow.rs:6503`) → a tela mostra `Executar F10`; e `unbound_action_has_no_key`: `[keys]` com `run = []` → o rótulo é só `▶ Executar`, e o clique executa.
- `drag_from_the_border_dashes_still_resizes`: arrastar a partir de um `─` da borda de baixo do editor (fora dos botões) muda `panel_sizes()` como hoje.
- `header_connection_opens_the_picker`: clicar `[fixture` no cabeçalho → `Modal::ConnectionPicker`.
- `no_connection_shows_choose_connection`: aba sem conexão → `[Escolher conexão]` no cabeçalho; clique abre o seletor.
- `header_tx_indicator_toggles_tx_mode`: clicar `MANUAL` → modo autocommit, como `ToggleTxMode`.
- Snapshots `editor_buttons_80x24` e `editor_buttons_120x40` (en e pt-BR), com nome de conexão de 40 caracteres em 80x24: nada sobreposto ao cabeçalho, botões degradados.

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

Lista da §6.1 com as prioridades e condições de "ativo quando" de lá (`■ Parar` ativo se `tab.is_busy()` ou a IA da aba está respondendo; `Explain*` se há conexão; `Commit`/`Rollback` se `shown_tx()` indica transação aberta; `Salvar` se `is_dirty()`). `draw_buttons` desenha na linha `r.editor.bottom() - 1`, de `r.editor.x + 1`, `max = r.editor.width - 3` (deixa um `─` antes do canto), `panel: Some(Focus::Editor)`. Cabeçalho: `editor_header_hits` calcula, a partir de `r.editor.x + 1` e das larguras dos mesmos spans que `editor_header` monta, o retângulo de `[conn/db]` (`Action::ChooseConnection`) e o do indicador de transação (`Action::ToggleTxMode`); sem conexão e com `buttons_on()`, `editor_header` passa a devolver ` [Escolher conexão] ` e o hit cobre os colchetes. Registrar como `Target::Button { panel: Some(Focus::Editor) }` em `draw_buttons`.

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(app): editor buttons and clickable header`

---

### Task 6: Barra de abas — `×` e `+`

**Files:**
- Modify: `src/ui/tabs_bar.rs` (`TabsBar` ~l.161, `TabsLayout` ~l.202, `plan`)
- Modify: `src/app/draw.rs` (~l.114–145), `src/app/buttons.rs` (`press_button`: `CloseTabAt`)
- Test: `src/ui/tabs_bar.rs`, `tests/buttons_flow.rs`

**Interfaces:**
- Produces: `TabsBar { …, pub buttons: bool }`; `TabsLayout { …, pub close: Vec<(usize, Rect)>, pub new_tab: Option<Rect> }`.

- [ ] **Step 1: Testes que falham**

Em `tabs_bar.rs`: com `buttons: true`, cada aba visível termina em `" ×"` e `close[i]` aponta para a célula do `×`; `new_tab` é a célula de `+` uma célula depois da última aba visível; os testes de transbordo (`‹`/`›`) existentes repetidos com `buttons: true` continuam mostrando a aba ativa inteira; com `buttons: false`, `close` vazio e `new_tab == None`.
Em `buttons_flow.rs`: `plus_opens_a_console` (2 abas depois do clique); `x_closes_an_inactive_tab` (3 abas, clicar `×` da primeira com a terceira ativa → 2 abas, a ativa continua a mesma); `x_on_a_dirty_tab_asks` (`Modal::Confirm`).

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

Largura de cada aba + 2 quando `buttons`; `+` reserva 2 células no fim antes de `visible_range`. `draw.rs` registra `close` como `Target::Button { id: CloseTabAt(i), panel: None }` e `new_tab` como `Action(NewConsole)`, depois de `EditorTab(i)` (na frente). `press_button(CloseTabAt(i))` faz o que `mouse_middle` faz (`after_tx(id, AfterTx::CloseTab)`).

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(ui): close and new tab buttons`

---

### Task 7: Barra de busca

**Files:**
- Modify: `src/ui/find_bar.rs`, `src/editor/find.rs` (novo `pub enum FindOption { Case, Word, Regex }` e `pub fn toggle_option(&mut self, opt: FindOption, buf: &mut Buffer)`, o mesmo que `Alt+C`/`Alt+W`/`Alt+R` fazem em `handle_key` ~l.277)
- Modify: `src/app/draw.rs` (onde `FindBar` é desenhada), `src/app/buttons.rs` (`press_button`: `Find(b)`)
- Test: `src/ui/find_bar.rs`, `tests/buttons_flow.rs`

**Interfaces:**
- Produces: `FindBar { …, pub buttons: bool }`; `FindBar::button_rects(&self, area: Rect) -> Vec<(FindButton, Rect)>`; `App::find_button(&mut self, b: FindButton)`.

- [ ] **Step 1: Testes que falham**

`find_bar.rs`: com `buttons: true`, primeira linha `Find: … i/n [Aa] [W] [.*] [↑][↓][×]` e, em modo substituir, a segunda termina em `[Substituir][Substituir tudo]`; `button_rects` cobre exatamente essas células (os três marcadores de opção também). Com `false`, idêntica à de hoje.
`buttons_flow.rs`: `find_next_button` (texto com 3 ocorrências, `Ctrl+F`, digitar, clicar `[↓]` → contador `2/3`); `find_case_button` (clicar `[Aa]` liga `case_sensitive`); `find_close_button`; `replace_all_button` (3 trocas, como `Alt+A`).

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

`find_button`: `Prev`/`Next` → `FindState::prev`/`next`; `Case`/`Word`/`Regex` → `toggle_option` com a `FindOption` correspondente; `Replace` → `replace_current`; `ReplaceAll` → `replace_all` e a mesma mensagem de status que `Alt+A`; `Close` → o mesmo que `FindOutcome::Close`. Registrar como `Target::Button { id: Find(b), panel: Some(Focus::Editor) }`.

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(editor): find bar buttons`

---

### Task 8: Arquivos e Bancos

**Files:**
- Modify: `src/app/buttons.rs`
- Test: `tests/buttons_flow.rs`, snapshots

**Interfaces:**
- Produces: `fn files_buttons(&self) -> Vec<Button>`, `fn databases_buttons(&self) -> Vec<Button>`.

- [ ] **Step 1: Testes que falham**

- `files_new_file_button` (clicar `[+]` na borda de baixo de Arquivos → `Modal::Prompt` com `PromptAction::NewFile`), `files_delete_disabled_without_selection`.
- `databases_new_connection_button` (→ `Modal::ConnectionForm`), `databases_edit_needs_a_connection` (nó de tabela selecionado → `[✎]` não registrado), `databases_reload_button` (como `R`).
- `button_focuses_its_panel_first`: foco no editor, nó de conexão selecionado em Bancos, clicar `[✎]` → foco em Bancos e formulário de edição daquela conexão.
- `empty_databases_shows_new_connection_label`: sem conexões salvas → a borda mostra `[+ Nova conexão]` (os desativados somem; §6.4 "Bancos vazio").
- `left_column_at_minimum`: coluna esquerda com 16 colunas → só ícones, sem pânico; painel com altura < 3 → nenhum botão.
- Snapshot `left_panels_buttons_80x24`.

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

Listas da §6.3 com as condições de lá (seleção via o estado de `self.files` e `self.tree`). Desenho na borda de baixo de `r.files` / `r.databases` (mesmas regras da Tarefa 5: `x + 1`, `max = width - 3`, nada se `height < 3`), `panel: Some(Focus::Files)` / `Some(Focus::Databases)`. Regra geral de estado vazio, usada aqui e na Tarefa 9: quando **nenhum** item está selecionável, os botões desativados são omitidos da lista.

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(app): files and databases buttons`

---

### Task 9: Dock — Result, plano, Output e IA

**Files:**
- Modify: `src/app/buttons.rs`
- Test: `tests/buttons_flow.rs`, snapshots

**Interfaces:**
- Produces: `fn dock_buttons(&self, which: BottomTab) -> Vec<Button>`.

- [ ] **Step 1: Testes que falham**

- `result_export_button` (resultado com linhas, clicar `[Exportar` → `Modal::Export`), `result_copy_button`, `result_prev_next_only_with_two_results`, `result_search_arrows_only_while_searching`.
- `plan_buttons` (depois de `Ctrl+E`: `[Árvore/Texto` alterna `raw`, `active` no modo texto).
- `empty_result_has_run` (sem resultado → borda com `[▶ Executar` e clique executa).
- `output_filter_button_cycles` (o rótulo mostra o filtro atual; clique avança como `f`), `output_actions_need_a_selection`.
- `ai_send_button` (texto na linha de pergunta + clique → como `Enter`; sem texto → desativado), `ai_mode_button_toggles`, `ai_blocker_buttons` (sem conexão → `[Escolher conexão`; sem chave → `[Definir chave`, que abre `Modal::AiKey`).
- Snapshots `dock_result_80x24`, `dock_plan_80x24`, `dock_ai_80x24` (en e pt-BR).

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

Listas da §6.4. A borda de baixo do dock (linha `r.bottom.bottom() - 1`) recebe os botões da aba visível, `panel: Some(Focus::Bottom)`. Ajustes do plano em relação à §6.4, para manter a regra única da §5.4: o `[Enviar]` da IA fica na borda logo abaixo da linha de pergunta (é a linha de baixo do painel); o `[▶ Executar]` do Result vazio e os botões de bloqueio da IA ficam na borda, não no meio do painel. Rótulos de modo da IA e de filtro do Output reutilizam os `Msg` do painel.

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(app): dock buttons`

---

### Task 10: Campos clicáveis nos formulários

**Files:**
- Modify: `src/ui/modal.rs` (+ `src/ui/modal/connection_form.rs`, `form_ssh.rs` para os retângulos de campo), `src/ui/hit.rs`, `src/app/mouse.rs`, `src/app/draw.rs`
- Test: `src/ui/modal.rs`, `tests/buttons_flow.rs`

**Interfaces:**
- Produces:

```rust
pub enum FieldHit { Form(FormField), Export(ExportField), ExportFormat(Format), ExportScope(ExportScope), ExportHeaders, CopyFormat(Format), CopyHeaders }
impl ModalView<'_> { pub fn field_rects(&self, area: Rect) -> Vec<(FieldHit, Rect)>; }
// Target::ModalField(FieldHit); App::modal_field_click(&mut self, h: FieldHit)
```

- [ ] **Step 1: Testes que falham**

`field_rects` aponta, em 80x24, para a linha de cada campo visível do formulário de conexão (rolagem incluída: só campos na tela) e para cada opção de formato/escopo de Exportar e Copiar como.
`buttons_flow.rs`: `click_focuses_a_form_field` (clicar na linha de Porta → `field == FormField::Port`); `click_picks_an_export_format` (clicar `JSON` → formato JSON e a extensão do caminho muda como com `←→`); `click_toggles_headers`; `click_picks_a_copy_format`.

- [ ] **Step 2:** FAIL.

- [ ] **Step 3: Implementar**

Os campos respondem com o mouse ligado, **mesmo com `buttons = false`** (não desenham nada, como as linhas de lista de hoje). `modal_field_click`: `Form(f)` / `Export(f)` atribuem o campo focado; `ExportFormat(fmt)` e `CopyFormat(fmt)` chamam o mesmo passo de `←→` (`step`) até chegar em `fmt`, para que o caminho acompanhe; `ExportScope` só se `can_export_all`; cabeçalhos alternam como `Espaço`. Com `export.connecting` ativo, nada responde.

- [ ] **Step 4:** PASS.

- [ ] **Step 5: Commit** — `feat(ui): clickable form fields`

---

### Task 11: Tela inteira e documentação

**Files:**
- Test: `tests/buttons_flow.rs` (snapshots de tela inteira)
- Modify: `docs/en/guides/mouse.md`, `docs/pt-BR/guides/mouse.md`, `docs/en/faq.md`, `docs/pt-BR/faq.md`, `CHANGELOG.md`

- [ ] **Step 1: Snapshots de tela inteira**

`full_screen_80x24_en`, `full_screen_80x24_pt`, `full_screen_120x40_en`, `full_screen_120x40_pt`: conexão escolhida, resultado com linhas, Bancos expandido, botões ligados. Conferir à mão que nenhum botão cobre título, cabeçalho ou título do dock.

- [ ] **Step 2: Documentação**

`mouse.md` (en e pt-BR): seção nova "Buttons"/"Botões" logo após "In the panels, tabs and dialogs", com uma tabela por lugar (borda do editor, abas, Arquivos, Bancos, dock, busca, barra de status, diálogos, campos), a chave `buttons`, o item da paleta e a regra de degradação em uma frase. `faq.md` ("keyboard or mouse only"): uma frase sobre os botões. `CHANGELOG.md`: entrada em "Unreleased".

- [ ] **Step 3:** `cargo test` (inclui `docs_links`) — PASS.

- [ ] **Step 4: Commit** — `docs: clickable buttons`
