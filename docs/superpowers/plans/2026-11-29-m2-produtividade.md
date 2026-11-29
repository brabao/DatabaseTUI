# M2 — Produtividade de editor e resultado — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Tornar o `dbtui` confortável no dia a dia: copiar e exportar resultados em 8 formatos, buscar/substituir no editor, paleta de comandos sobre um enum `Action` único, modal de valor da célula, várias abas de resultado, sessão restaurada, rascunhos contra crash, `.editorconfig` no editor, arquivo que lembra a conexão e um Output filtrável por aba e pesquisável.

**Architecture:** Continua uma crate única (`lib` + `bin`) com a UI síncrona e a E/S em tasks tokio. Entram módulos novos e focados: `export` (serializadores puros + jobs de exportação), `clipboard` (OSC 52 + thread do `arboard`), `fuzzy` (pontuação da paleta, reusada no M6), `session` (formato do estado salvo), `editor::search`/`editor::find` (motor e estado da busca), `editor::editorconfig` e `config::{settings, file_connections}`. Todo atalho passa a ser uma `Action` resolvida por uma única tabela (`app::keys::BINDINGS`), que também gera a ajuda, a barra de status e a paleta. Escritas periódicas (sessão, rascunhos) vão para uma task de persistência, como o histórico.

**Tech Stack:** o do M1 (Rust 1.97 / MSRV 1.94, ratatui 0.30, crossterm 0.29, tokio 1, sqlx 0.9, ropey, serde + toml, jiff, …) mais: `arboard 3.7` (`default-features = false`, feature `wayland-data-control`), `base64 0.22` (a mesma versão que o sqlx já traz), `serde_json 1`, `regex 1`, `ec4rs 1.2`.

**Spec:** `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` · Pendências: `docs/superpowers/plans/2026-11-28-m1-followups.md` (a seção "Before / during M2" e o item "Actions" do M8 fazem parte deste plano).

## Global Constraints

- Nome do binário: `dbtui`. Nome do pacote: `databasetui`.
- Terminal mínimo 80×24; abaixo disso, renderizar só o aviso `Msg::TerminalTooSmall`.
- A thread de UI nunca faz E/S de banco nem de rede (§7.3). Toda chamada a `Session` acontece dentro de uma task tokio. Escritas periódicas (sessão, rascunhos) e exportações também ficam fora da thread de UI; gravações pontuais e pequenas disparadas pelo usuário (`connections.toml`, `file-connections.toml`, salvar arquivo) podem continuar síncronas, como no M1.
- Página de resultado: **500** linhas (`PAGE_SIZE`), com "fetch more" ao rolar até o fim (§7.10).
- Histórico do Output: `<data_dir>/history.sqlite`, permissão **0600**, limite **5.000** entradas (§7.13).
- Diretórios: config `~/.config/databasetui/`, dados `~/.local/share/databasetui/`, workspace `<data_dir>/workspace/` (§7.6). `DATABASETUI_HOME=<dir>` sobrepõe tudo para `<dir>/config` e `<dir>/data` (usada nos testes).
- Conexões em `<config_dir>/connections.toml`, nunca com senha (§7.6). Arquivos de estado novos deste marco: `<data_dir>/session.toml`, `<data_dir>/file-connections.toml` e `<data_dir>/drafts/` (arquivos 0600, diretório 0700).
- Bordas `BorderType::Rounded`; painel em foco com borda na cor de destaque; paleta de 256 cores (`Color::Indexed`) — truecolor fica para o M8.
- **Projeto open source profissional** (pedido do usuário):
  - **Idioma:** código, identificadores, comentários, rustdoc, mensagens de commit, `README.md`, `CONTRIBUTING.md` e `docs/ARCHITECTURE.md` em **inglês**.
  - **Licença:** dupla `MIT OR Apache-2.0`.
  - **Commits:** [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `test:`, `chore:`, `refactor:`, `ci:`).
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]` em `lib.rs`).
  - **Robustez:** nada de `unwrap()`/`expect()` fora de testes, exceto em invariantes comentadas.
  - **Dependências:** só as listadas no Tech Stack; licenças aceitas pelo `deny.toml` existente.
- **Textos de interface via i18n**, nunca literais espalhados:
  - todo texto visível passa por `crate::i18n`, com locales `en` (padrão) e `pt-BR`;
  - **os textos citados neste plano são os valores `pt-BR`**: o implementador escreve também a tradução `en`;
  - rótulos de teclas (`Ctrl+P`, `F5`) e nomes de formato (`CSV`, `JSON Lines`) são literais, não traduzidos;
  - **testes não dependem do idioma**: nunca comparam com texto traduzido literal; usam `tr(Msg::…)`/`trf(…)`. Os testes continuam chamando `i18n::init(Locale::PtBr)` antes de verificar textos.
- Cada aba tem sua própria conexão física (§7.3). Exportar "tudo" abre uma conexão física extra, só para a exportação.
- Ao fim de **cada** task: `cargo test`, `cargo clippy --all-targets -- -D warnings` e `cargo fmt --check` limpos; se o toolchain 1.94 estiver instalado (`rustup toolchain install 1.94 --profile minimal`), também `cargo +1.94 check --all-targets --locked`; se a task mexer em dependências e o `cargo-deny` estiver disponível, `cargo deny check`.
- **Commit e push a cada task** (`git push -u origin ccr-af0ede14-kdprh3`), para retomar se a sessão cair.

## Decisões deste plano (não estão no spec)

- **Atalhos novos:** `Ctrl+P` paleta · `Ctrl+F` buscar · `Ctrl+H` substituir. No painel Result: `Enter` valor da célula · `y`/`Ctrl+C` copiar seleção · `Y` copiar como… · `e` exportar · `[`/`]` aba de resultado anterior/seguinte · `Shift`+movimento estende a seleção · `Ctrl+A` seleciona tudo o que foi carregado. No Output: `Enter` reabrir · `f` filtro · `/` pesquisar · `v` ver o SQL completo · `y` copiar o SQL.
- **`Ctrl+H` chega como `Char('h')` + `CONTROL`** no crossterm (byte `0x08`). Muitos terminais mandam esse mesmo byte para `Ctrl+Backspace`, que então abre o substituir; fica documentado como limitação conhecida.
- **Tabela de atalhos:** ações globais e as ações dos painéis Result e Output vivem em `BINDINGS`. Os painéis Files e Databases mantêm seus atalhos de navegação no widget, com rótulos em `PANEL_KEYS` (só para a ajuda); migrá-los fica para o M3, junto com a navegação vim.
- **Regra de casamento de atalho:** o código da tecla precisa bater (letras sem diferenciar maiúsculas) e os bits `CONTROL` e `ALT` precisam ser iguais aos do atalho; `SHIFT` é ignorado (o `?` chega com `SHIFT`, e `Shift+Tab` é `BackTab`).
- **Clipboard:** copiar sempre grava no clipboard interno e enfileira uma sequência OSC 52 (modos `auto` e `osc52`). No modo `auto`, também grava no clipboard do sistema via `arboard` quando há um sistema de clipboard local (macOS fora de SSH; Linux com `DISPLAY` ou `WAYLAND_DISPLAY` e fora de SSH). `system` usa só o `arboard`. O `arboard` roda numa thread própria, que mantém o `arboard::Clipboard` vivo (no X11 o conteúdo some quando ele é destruído). OSC 52 é limitado a **1.000.000 bytes** de payload base64; acima disso não é enviado e aparece um aviso. No tmux é preciso `set -g set-clipboard on` (documentar).
- **Colar (`Ctrl+V`)** pede o texto ao `arboard` de forma assíncrona quando o clipboard do sistema está disponível; sem ele (ou se a leitura falhar), cola o clipboard interno. Colar pelo terminal (bracketed paste) continua funcionando como no M1.
- **Copiar da grade:** uma célula só copia o valor completo (`NULL` vira o texto `NULL`); um intervalo copia no "formato de cópia" atual (padrão **TSV com cabeçalho**), que `Y` permite trocar (formato e cabeçalho), e a escolha vale para as próximas cópias da sessão.
- **Valores nos formatos:** em CSV/TSV, `NULL` vira campo vazio; em JSON/JSON Lines vira `null`; em SQL vira `NULL`; em Markdown, HTML e texto alinhado vira o texto `NULL`, como na grade. Bytes saem completos em hex (`0x…`), nunca truncados como na grade.
- **Exportar:** o caminho padrão é `~/{nome da aba sem extensão}.{extensão}`; trocar o formato troca a extensão enquanto o usuário não editar o caminho. Arquivo existente pede confirmação. A gravação usa um temporário `.{nome}.part` na mesma pasta e renomeia no fim; falha ou cancelamento apagam o temporário. "Exportar tudo" só aparece quando o resultado da aba não está completo, re-executa o SQL daquela aba de resultado numa conexão nova e grava em streaming. `F9` cancela a execução da aba; sem execução, cancela a exportação em andamento da aba.
- **Abas de resultado:** cada statement que devolve linhas ganha uma aba; um statement que falha também (com o erro); um statement sem linhas só mantém sua aba (o resumo) se for o último e nenhuma outra aba sobrar. Uma execução nova substitui todas as abas de resultado da aba de editor. Abas de resultado não são persistidas.
- **Histórico (R13):** uma consulta paginada é registrada ao mostrar a primeira página e **atualizada** quando termina (contagem final, erro, ou parada pelo usuário, que continua `ok` com `+`). A duração de uma entrada registrada na primeira página é o tempo até a primeira página e não muda na atualização (não inclui o tempo esperando `FetchMore`).
- **Filtro do Output:** alterna entre `todas` → `aba atual` → `conexão da aba` → `todas`. A aba é identificada por uma **chave estável** (`EditorTab.key`), gravada no histórico e na sessão; por isso o filtro por aba encontra também as execuções de sessões anteriores daquela aba restaurada.
- **Pesquisa `/` no Output:** filtra as entradas carregadas cujo SQL, conexão ou erro contém o texto, sem diferenciar maiúsculas nem acentos (`fuzzy::fold`).
- **Sessão:** salva em `<data_dir>/session.toml` a cada 5 s quando mudou e ao sair. Guarda abas (arquivo relativo ao workspace ou console com seu texto), conexão de cada aba, cursor, aba ativa e painéis visíveis. Consoles são persistidos pela sessão e por isso **não entram mais na confirmação de saída** (só abas de arquivo sujas); se a persistência falhou nesta execução, os consoles voltam a entrar na confirmação. Arquivo de sessão corrompido é renomeado para `session.toml.bak` e o app abre com um console vazio e um aviso.
- **Rascunhos:** a cada 5 s, cada aba suja cujo texto mudou desde o último rascunho grava `<data_dir>/drafts/<chave da aba>.sql`. Salvar ou fechar a aba apaga o rascunho; sair normalmente apaga todos. Ao abrir, um rascunho cuja chave casa com uma aba restaurada substitui o texto dela (um passo de undo, aba suja); um rascunho órfão abre como console. Os dois casos aparecem numa mensagem de status.
- **`.editorconfig`:** só os arquivos `.editorconfig` dentro do workspace valem (os de pastas acima da raiz do workspace são ignorados). Propriedades usadas: `indent_style`, `indent_size`, `tab_width`, `insert_final_newline`, `trim_trailing_whitespace`. Consoles usam `[editor]` do `config.toml`. Ao salvar, os ajustes viram um único passo de undo no buffer.
- **`config.toml`** passa a ser lido por `config::settings` (`language`, `clipboard`, `[editor]`). Arquivo inválido: valores padrão e aviso na barra de status.
- **Arquivo lembra a conexão:** `<data_dir>/file-connections.toml`, chaveado pelo caminho relativo ao workspace (separador `/`), com `connection` e `database` (sempre ausente até o M4). Renomear e apagar no Files atualizam o índice.
- **Busca no editor:** sempre via `regex` (o padrão literal é escapado), com opções maiúsculas (`Alt+C`), palavra inteira (`Alt+W`) e regex (`Alt+R`). Destaque limitado a **10.000** ocorrências. "Substituir tudo" é um único passo de undo.

## Review Focus

1. **Resultados grandes em copiar/exportar** (100 mil linhas carregadas, células de vários KB, texto alinhado que precisa de todas as linhas): nada trava a UI nem estoura o OSC 52; acima do limite aparece um aviso em vez de uma cópia truncada. → testes nas Tasks 7, 8 e 9.
2. **Arquivos que mudam fora do app entre sessões** (arquivo da sessão apagado ou renomeado, rascunho de um arquivo que mudou no disco): a aba some com aviso, ou o rascunho vence e a aba fica suja; nada é descartado em silêncio. → testes nas Tasks 15 e 16.
3. **Entrada estranha na busca** (regex inválida, padrão vazio, casamento de tamanho zero como `^` ou `a*`, maiúsculas com acentos): mensagem de erro no lugar da contagem, nenhum laço infinito, nenhum pânico. → testes na Task 12.
4. **Arquivos de estado corrompidos ou sem permissão** (`session.toml`, `file-connections.toml` ou `config.toml` inválidos; pasta de dados somente leitura): o app abre, avisa e nunca sobrescreve o arquivo corrompido sem guardar uma cópia. → testes nas Tasks 13, 14 e 15.
5. **Destino de exportação problemático** (arquivo existente, pasta inexistente, sem permissão, cancelamento no meio): confirmação para sobrescrever, erro claro, e nenhum arquivo parcial deixado para trás. → testes na Task 9.

---

## File Structure

```
src/lib.rs                     # + pub mod clipboard, export, fuzzy, session
src/fuzzy.rs                   # fold(), score(), rank()  (paleta; M6 reusa)
src/clipboard.rs               # ClipboardMode, osc52_sequence, Clipboard (+ thread do arboard)
src/session.rs                 # SessionState/TabState/PanelState (TOML)
src/export/mod.rs              # Format, ExportOptions, Exporter, to_string, guess_table
src/export/job.rs              # exportação para arquivo: linhas carregadas e re-execução em streaming
src/config/settings.rs         # Settings (config.toml)
src/config/file_connections.rs # FileConnections (file-connections.toml)
src/editor/search.rs           # SearchQuery, find_all, replace_all
src/editor/find.rs             # FindState (barra de busca/substituição)
src/editor/editorconfig.rs     # EditorSettings, resolve(), apply_on_save()
src/app/keys.rs                # Action, Chord, Binding, BINDINGS, action_for (reescrito)
src/app/persist.rs             # task de persistência: sessão e rascunhos
src/app/results.rs             # handlers de cópia/exportação/célula (App)
src/ui/result_panel.rs         # + faixa de abas de resultado, seleção em intervalo
src/ui/modal.rs                # + Palette, CopyAs, Export, TextView
src/ui/find_bar.rs             # widget da barra de busca
src/result.rs                  # ResultSet encapsulado, ResultTabs, CellRange
```

---

### Task 1: Pendências pequenas do M1

**Files:**
- Modify: `.github/workflows/ci.yml`, `src/workspace.rs`, `src/ui/modal.rs` (picker), `src/app/dbpanel.rs`, `src/app/mod.rs`, `src/app/tabs.rs`
- Test: `src/ui/modal.rs`, `src/app/tabs.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces: `Tabs::detach_path(&mut self, path: &Path)` agora retitula a aba para o próximo `console-N`; `ModalOutcome::SaveConnection` com loja somente leitura reabre o formulário com os valores digitados.

- [ ] **Step 1: Escrever os testes**
  - `tabs::detach_and_rename_paths` (alterar): depois de `detach_path`, o título da primeira aba começa com `console-` e é diferente de `a.sql`.
  - `modal::picker_scrolls_to_selection`: 30 conexões (`conn-00`…`conn-29`), `Modal::ConnectionPicker { selected: 25 }`, render 80×24 → a tela contém `conn-25`.
  - `app_flow::connection_form_keeps_values_when_store_is_read_only`: gravar um `connections.toml` malformado antes do `App::new` (helper novo `TestApp::with_connections_toml(&str)`), focar Databases (`F2`), `a`, digitar o nome `x1` e `Tab`,`Tab`, o caminho `/tmp/x.db`, `Enter` → `app.modal()` ainda é `ConnectionForm` com `name == "x1"`, e a barra mostra `tr(Msg::ConnectionsReadOnly)`.
- [ ] **Step 2: Rodar** `cargo test detach picker connection_form_keeps` → FAIL.
- [ ] **Step 3: Implementar.**
  - CI: `cancel-in-progress: ${{ github.event_name == 'pull_request' }}`.
  - `Workspace::write`: depois do `rename`, abrir a pasta pai e chamar `sync_all()` (melhor esforço: o erro é ignorado com um comentário, porque o arquivo já foi gravado e renomeado).
  - Picker: a janela de linhas visíveis acompanha `selected` (mesma ideia do help com `scroll`).
  - `save_connection` com `store_readonly`: o `App` reabre `Modal::ConnectionForm` com o estado que foi submetido (o `ModalOutcome::SaveConnection` passa a carregar também o `ConnectionFormState`, ou o App guarda uma cópia antes de fechar; o implementador escolhe).
- [ ] **Step 4: Rodar** `cargo test` → PASS; clippy e fmt limpos.
- [ ] **Step 5: Commit e push** `git commit -am "fix: small M1 follow-ups (picker scroll, read-only form, detached title, CI, fsync)" && git push -u origin ccr-af0ede14-kdprh3`

---

### Task 2: Enum `Action` e tabela única de atalhos

**Files:**
- Modify: `src/app/keys.rs` (reescrito), `src/app/mod.rs` (`global_key` → `dispatch`), `src/ui/modal.rs` (help), `src/ui/output_panel.rs` (`f` e `Enter` saem do widget), `src/app/exec.rs`
- Test: `src/app/keys.rs`, `src/ui/modal.rs`, `tests/app_flow.rs` (os testes do M1 continuam passando sem mudança)

**Interfaces:**
- Produces (em `app::keys`):
  - `enum Action { Run, Cancel, ChooseConnection, NewConsole, CloseTab, NextTab, PrevTab, Save, Quit, Help, ToggleFiles, ToggleDatabases, ToggleResult, ToggleOutput, Fullscreen, FocusNext, FocusPrev, FocusLeft, FocusRight, FocusUp, FocusDown, BackToEditor, OutputFilter, OutputReopen }` (`Copy`, `Eq`, `Hash`, `Debug`). As tasks seguintes acrescentam variantes.
  - `impl Action { pub const ALL: &'static [Action]; pub fn title(self) -> Msg }` — `title` reusa os `Msg::Key*` existentes (ex.: `Run` → `Msg::KeyRun`). Um teste garante que `ALL` contém toda variante (um `match` exaustivo num helper de teste).
  - `struct Chord { pub code: KeyCode, pub mods: KeyModifiers }` com `const fn new(code, mods) -> Chord`, `fn matches(&self, k: &KeyEvent) -> bool` (regra de casamento das Decisões) e `fn label(&self) -> String` (`"Ctrl+Enter"`, `"F5"`, `"Alt+1"`, `"Ctrl+PgDn"`, `"Shift+Tab"`, `"Alt+←"`, `"Esc"`, `"Enter"`, `"?"`, `"f"`).
  - `enum PanelScope { Result, Output }`, `enum Scope { Global, OutsideEditor, Panel(PanelScope) }`
  - `struct Binding { pub action: Action, pub chords: &'static [Chord], pub scope: Scope }` e `pub const BINDINGS: &[Binding]` com exatamente os atalhos do M1 (mesmas teclas de `GLOBAL_KEYS` e de `App::global_key`), mais `OutputFilter` (`f`) e `OutputReopen` (`Enter`) em `Panel(Output)`.
  - `struct KeyContext { pub focus: Focus, pub bottom: Option<BottomTab> }` e `fn action_for(k: &KeyEvent, cx: KeyContext) -> Option<Action>`: `Global` vale sempre; `OutsideEditor` quando `focus != Editor`; `Panel(Result|Output)` quando `focus == Bottom` e `bottom` é a aba correspondente.
  - `fn keys_label(a: Action) -> Option<String>`: os rótulos dos chords unidos por `" / "` (`keys_label(Run) == Some("F5 / Ctrl+Enter")`).
  - `fn status_hint() -> String`, agora a partir de `const HINT_ACTIONS: &[Action] = &[Help, Quit, Run, ChooseConnection, NewConsole]`.
  - `PANEL_KEYS` passa a ter só as seções Files e Databases.
- Produces (em `App`): `fn dispatch(&mut self, a: Action) -> Control` (privado ao módulo `app`; as Tasks 3+ chamam). `on_key` faz: modal → `action_for` → `dispatch`; senão, o handler do painel em foco.
- A ajuda (`Modal::Help`) lista: seção global (ações `Global`/`OutsideEditor`), seção Output (ações `Panel(Output)` + `↑/↓`), e as seções de `PANEL_KEYS`.

- [ ] **Step 1: Escrever os testes** em `app::keys`:
  - `every_action_is_listed_titled_and_bound_once`: `ALL` sem repetição; `tr(a.title())` não vazio; nenhum par de bindings com escopos que se sobrepõem tem um chord igual.
  - `action_for_m1_keys`: tabela de casos — `F5` → `Run`; `Ctrl+Enter` → `Run`; `Ctrl+T` e `Ctrl+Shift+T` → `NewConsole`; `?` (com `SHIFT`) com foco em Files → `Help`, com foco no Editor → `None`; `Tab` no Editor → `None`, em Files → `FocusNext`; `BackTab` em Files → `FocusPrev`; `Alt+1` → `ToggleFiles`; `f` com foco em Bottom/Output → `OutputFilter`, com foco em Files → `None`; `Enter` em Bottom/Result → `None`.
  - `labels`: `keys_label(Action::Run) == Some("F5 / Ctrl+Enter".into())`; `keys_label(Action::FocusLeft) == Some("Alt+←".into())`.
  - Manter `hint_contains_run_and_quit` e `hint_starts_with_help_and_quit_within_80_columns` (adaptados a `HINT_ACTIONS`).
  - `modal::help_lists_every_key…` (adaptar): a ajuda contém `keys_label(a)` e `tr(a.title())` de toda ação com binding.
- [ ] **Step 2: Rodar** `cargo test app::keys modal::` → FAIL.
- [ ] **Step 3: Implementar** a tabela, `action_for`, `dispatch` (o corpo do antigo `global_key`) e remover `GLOBAL_KEYS`. `OutputPanelState::handle_key` fica só com `↑/↓`; `OutputFilter`/`OutputReopen` viram ramos de `dispatch` (a lógica de `output_key` em `exec.rs` vai para eles).
- [ ] **Step 4: Rodar** `cargo test` → PASS (inclusive todo `tests/app_flow.rs`, sem alterar os testes).
- [ ] **Step 5: Commit e push** `git commit -am "refactor(app): single Action enum and key binding table"` + push.

---

### Task 3: Paleta de comandos

**Files:**
- Create: `src/fuzzy.rs`
- Modify: `src/lib.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/ui/modal.rs`, `src/i18n.rs`
- Test: `src/fuzzy.rs`, `src/ui/modal.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `Action`, `Action::ALL`, `Action::title`, `keys_label` (Task 2).
- Produces (em `crate::fuzzy`):
  - `fn fold(s: &str) -> String`: minúsculas e sem diacríticos latinos comuns (`á à â ã ä é ê è í ó ô õ ö ú ü ç ñ` e maiúsculas → base ASCII); demais caracteres intactos.
  - `fn score(query: &str, candidate: &str) -> Option<u32>`: `query` dobrada é subsequência de `candidate` dobrado → `Some`; consulta vazia → `Some(0)`. Bônus por casar no início do candidato, no início de palavra e por caracteres consecutivos, de modo que início de palavra vença o meio de palavra.
  - `fn rank<'a>(query: &str, items: impl IntoIterator<Item = &'a str>) -> Vec<usize>`: índices dos itens que casam, por pontuação decrescente e, no empate, pela ordem original.
- Produces (paleta):
  - `Action::CommandPalette`, binding `Ctrl+P` (`Global`), `Msg::KeyCommandPalette` (pt-BR `Paleta de comandos`).
  - `struct PaletteState { pub query: String, pub selected: usize, pub matches: Vec<Action> }` com `PaletteState::new()` e `fn refresh(&mut self)` (recalcula `matches` com `rank` sobre `tr(a.title())` de `Action::ALL` sem `CommandPalette`; zera `selected`).
  - `Modal::Palette(PaletteState)`; teclas: caracteres e `Backspace` editam e chamam `refresh`; `↑/↓` movem dentro de `matches`; `Enter` → `ModalOutcome::RunAction(Action)` (sem casamento → `Stay`); `Esc` fecha.
  - Render: caixa centralizada de largura `min(70, área-4)`, linha `> {query}` com cursor, até 12 itens `título ……… teclas` (teclas de `keys_label`, alinhadas à direita), item selecionado em `selection_bg`; sem casamento → `tr(Msg::PaletteNoMatch)` (pt-BR `Nenhum comando encontrado`).
  - `App`: `ModalOutcome::RunAction(a)` fecha a paleta e chama `dispatch(a)`.

- [ ] **Step 1: Escrever os testes**:
  - `fuzzy::fold_strips_accents`: `fold("Conexão AÇÃO") == "conexao acao"`.
  - `fuzzy::subsequence_and_misses`: `score("rs", "Run statement").is_some()`; `score("xyz", "Run").is_none()`; `score("", "x") == Some(0)`; `score("conexao", "Escolher conexão").is_some()`.
  - `fuzzy::word_start_beats_middle`: `score("con", "Choose connection") > score("con", "Second option")`.
  - `fuzzy::rank_orders_and_filters`: `rank("new", ["Cancel run", "New console", "Next tab"]) == vec![1]`; `rank("", ["a", "b"]) == vec![0, 1]`.
  - `modal::palette_filters_and_runs`: `PaletteState::new()`, digitar `tr(Msg::KeySave)` inteiro → `matches[0] == Action::Save`; `Enter` → `RunAction(Action::Save)`; `↓` além do fim fica no último; consulta `"zzzz"` → `matches` vazio e `Enter` → `Stay`.
  - `app_flow::palette_runs_new_console`: `Ctrl+P`, digitar `tr(Msg::KeyNewConsole)`, `Enter` → `app.tabs().len() == 2` e `app.modal().is_none()`.
- [ ] **Step 2: Rodar** `cargo test fuzzy palette` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(app): command palette with fuzzy matching"` + push.

---

### Task 4: Precisão do histórico e chave estável de aba

**Files:**
- Modify: `src/output.rs`, `src/app/history.rs`, `src/app/event.rs`, `src/app/tabs.rs`, `src/app/exec.rs`, `src/app/mod.rs`
- Test: `src/output.rs`, `src/app/history.rs`, `src/app/tabs.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `EditorTab.key: String`, gerada por `pub fn new_tab_key() -> String` em `app::tabs` (mesmo esquema de `new_connection_id`: carimbo de tempo + contador; prefixo `t`). `PendingRun` ganha `tab_key: String` (novo parâmetro de `PendingRun::new`, logo depois de `run_id`).
  - `NewEntry.tab_key: Option<String>` e `HistoryEntry.tab_key: Option<String>`. Coluna `tab_key TEXT` em `history`; `HistoryStore::open` acrescenta a coluna quando ela não existe (`pragma_table_info`), mantendo as linhas antigas com `NULL`.
  - `struct EntryUpdate { pub status: RunStatus, pub rows: Option<u64>, pub partial: bool, pub error: Option<String> }` e `HistoryStore::update(&mut self, id: i64, u: &EntryUpdate) -> Result<HistoryEntry>` (não muda `duration_ms`).
  - Canal do writer: `enum HistoryCommand { Append { key: Option<u64>, entry: NewEntry }, Update { key: u64, update: EntryUpdate } }` (substitui `UnboundedSender<NewEntry>`). O writer guarda `key → HistoryEntry` (no máximo 256, descartando a mais antiga); `Update` aplica no banco quando o id é positivo, ou só na cópia quando a entrada não foi gravada (id negativo), remove a chave e emite `AppEvent::HistoryUpdated(HistoryEntry)`.
  - `OutputPanelState::replace(&mut self, e: HistoryEntry)`: troca a entrada com o mesmo `id`, sem mexer na posição nem na seleção.
  - `PendingStatement.entry_key: Option<u64>`; o `App` numera as chaves (`next_entry_key`).
  - `EditorTab::supersede(&mut self) -> Vec<NewEntry>` (`#[must_use]`): uma execução expulsa por `MAX_STALE` devolve `interrupted()`, para ser registrada como cancelada.
- Regras (de `statement_event`):
  - Primeira página cheia (`rows_seen >= PAGE_SIZE` e `!complete`) → `Append { key: Some(k) }` com `partial: true`, `rows: rows_seen` e a duração até ali; guarda `entry_key = Some(k)`.
  - `Done` de um statement com `entry_key` → `Update` com `status: Ok`, `rows` final (`Select` → `rows_fetched`; senão `rows_affected`) e `partial` = o resultado continua parcial (`stopped`, ou corte de statement não final).
  - `Failed { Cancelled }` com `entry_key` → `Update` com `status: Ok`, `partial: true`, `rows: rows_seen`. `Failed` com outro erro → `Update` com `status: Error` e a mensagem.
  - Sem `entry_key`, tudo continua como no M1 (`Append { key: None }` no `Done`/`Failed`).

- [ ] **Step 1: Escrever os testes**:
  - `output::migrates_old_schema`: criar `history.sqlite` com o schema do M1 (sem `tab_key`) e uma linha; `open` → `recent` traz a linha com `tab_key == None`; `append` com `tab_key: Some("t1")` → volta com `Some("t1")`.
  - `output::update_changes_outcome_but_not_duration`: `append` (rows 500, partial, 12 ms) → `update(id, Ok, Some(500), false, None)` → `recent(1)[0]` tem `rows == Some(500)`, `!partial`, `duration_ms == 12`.
  - `history::update_after_append_emits_updated_entry`: `Append { key: Some(7) }` e depois `Update { key: 7, .. }` → eventos `History(e)` e `HistoryUpdated(e2)` com `e2.id == e.id` e as linhas novas; com o store impossível de abrir, o mesmo fluxo emite `HistoryUpdated` com o mesmo id negativo.
  - `output::replace_keeps_position`.
  - `tabs::supersede_evicting_records_interrupted`: 9 execuções iniciadas e substituídas → a 9ª chamada a `supersede` devolve 1 entrada `Cancelled` (a expulsa).
  - `tabs::entries_carry_tab_key`: `record` de um `PendingRun` com `tab_key "t9"` → `NewEntry.tab_key == Some("t9")`.
  - `exec::rows_of_superseded_run_still_complete_its_first_page`: execução com 300 linhas recebidas, `supersede`, depois chegam mais 200 linhas daquela execução → sai um `Append` parcial com `rows == Some(500)` e a aba de resultado atual não muda.
  - `app_flow` (a fixture ganha `five(x)` com exatamente 500 linhas):
    - `exactly_500_rows_recorded_without_plus`: `select x from five;` + `F5` → aguardar a entrada do Output com `summary_text == trf(Msg::OutputRows, &[("n", &500)])`.
    - `non_last_returning_write_records_rows_affected`: selecionar e rodar `insert into n select x + 2000 from n returning x;\nselect 1;` → a entrada do `insert` tem `summary_text == trf(Msg::OutputInserted, &[("n", &1200)])`.
    - `error_after_first_page_updates_entry`: `select x, case when x = 900 then abs(-9223372036854775807 - 1) else x end from n;` + `F5`, foco na grade, `Ctrl+End` até o `Failed` → a entrada vira `RunStatus::Error` (mesmo `id` de antes) e o Output continua com uma entrada só para esse SQL.
- [ ] **Step 2: Rodar** `cargo test output history tabs && cargo test --test app_flow` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "fix(output): update paged history entries with their final outcome"` + push.

---

### Task 5: Várias abas de resultado

**Files:**
- Modify: `src/result.rs`, `src/ui/result_panel.rs`, `src/ui/tabs_bar.rs` (expor `visible_range` como `pub(crate)`), `src/app/tabs.rs`, `src/app/exec.rs`, `src/app/draw.rs`, `src/app/keys.rs`, `src/db/worker.rs`, `src/i18n.rs`
- Test: `src/result.rs`, `src/ui/result_panel.rs`, `src/app/tabs.rs`, `tests/worker.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces (em `crate::result`):
  - `ResultSet.columns` e `ResultSet.rows` ficam **privados**; acessores `fn columns(&self) -> &[Column]`, `fn rows(&self) -> &[Vec<Value>]`, `fn row_count(&self) -> usize`. Os outros campos continuam `pub`.
  - `struct ResultTab { pub index: usize /* statement na execução */, pub sql: String, pub rs: ResultSet, pub grid: GridState }`
  - `struct ResultTabs` com `fn clear(&mut self)`, `fn start(&mut self, index: usize, sql: String)` (empilha uma aba provisória vazia e incompleta e a ativa), `fn current_mut(&mut self) -> Option<&mut ResultTab>` (a última), `fn current(&self) -> Option<&ResultTab>`, `fn finish_without_rows(&mut self, index: usize, is_last: bool)` (aplica a regra das Decisões), `fn active(&self) -> Option<&ResultTab>`, `fn active_mut(&mut self) -> Option<&mut ResultTab>`, `fn next(&mut self)`/`fn prev(&mut self)` (circulares), `fn len(&self) -> usize`, `fn is_empty(&self) -> bool`, `fn iter(&self) -> impl Iterator<Item = &ResultTab>`, `fn active_index(&self) -> usize`.
- `EditorTab.result` e `EditorTab.grid` viram `EditorTab.results: ResultTabs`. `page_pending()` olha `results.current()` **e** exige que o statement atual seja o último da execução (R16).
- Worker (R16): em modo de primeira página (statement não final), `FetchMore` é ignorado.
- `Action::PrevResultTab` (`[`) e `Action::NextResultTab` (`]`), escopo `Panel(Result)`; `Msg::KeyPrevResult`/`KeyNextResult` (pt-BR `Resultado anterior`/`Próximo resultado`).
- `ResultPanel { results: &mut ResultTabs, theme, focused }`: com mais de uma aba, a primeira linha interna é uma faixa `#1 select name…  #2 select count…` (rótulo `#{n} ` + SQL de uma linha, truncado em 20 colunas), a ativa destacada e sempre visível (`visible_range`); a grade vem abaixo. O título continua descrevendo a aba ativa.

- [ ] **Step 1: Escrever os testes**:
  - `result::tabs_select_then_update_keeps_only_select`: `start(0)`, colunas+linhas, `start(1)`, `finish_without_rows(1, true)` → `len() == 1`, ativa é a do índice 0.
  - `result::tabs_two_selects_last_active`; `result::tabs_only_dml_keeps_last_summary` (`start(0)`, `finish_without_rows(0, false)`, `start(1)`, `finish_without_rows(1, true)` → 1 aba, índice 1); `result::tabs_failure_keeps_error_tab`; `result::tabs_next_prev_wrap`.
  - `tabs::page_pending_false_while_non_last_statement`: execução com 2 statements, o atual é o 0 com 500 linhas carregadas → `!page_pending()` e `is_busy()`.
  - `result_panel::strip_only_with_several_results`: com 1 aba a tela não contém `#1`; com 2 contém `#1` e `#2`.
  - `worker::fetch_more_ignored_for_non_last_statement`: `Execute ["SELECT x FROM n ORDER BY x", "SELECT 1"]`, `FetchMore` logo após as 500 primeiras linhas → `Done { index: 0, rows_fetched: 500 }` e depois `Done { index: 1 }`.
  - `app_flow::multi_statement_selection_opens_result_tabs`: digitar `select name from customers;\nselect count(*) from n;`, `Ctrl+A`, `F5` → aguardar o fim → `results.len() == 2`, a tela contém `1200`; foco na grade (`Alt+↓`), `[` → a tela contém `Ana`.
  - Ajustar os testes existentes que liam `tab.result`/`rs.rows` para os acessores novos.
- [ ] **Step 2: Rodar** `cargo test result tabs worker && cargo test --test app_flow` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS (worker 5 vezes seguidas: `for i in 1 2 3 4 5; do cargo test --test worker -q || break; done`).
- [ ] **Step 5: Commit e push** `git commit -am "feat(result): one result tab per statement"` + push.

---

### Task 6: Serializadores de exportação

**Files:**
- Create: `src/export/mod.rs`
- Modify: `src/lib.rs`, `src/db/types.rs`, `src/sql/lexer.rs` (expor `pub(crate) fn is_keyword`), `src/i18n.rs`, `Cargo.toml` (`serde_json = "1"`)
- Test: `src/export/mod.rs`, `src/db/types.rs`

**Interfaces:**
- Consumes: `Column`, `Value`, `Dialect`, `cell_text`, `text_width`.
- Produces:
  - `Value::full_text(&self) -> Cow<'_, str>`: como `display`, mas `Bytes` sai inteiro (`0x` + hex de todos os bytes).
  - `enum Format { Csv, Tsv, Json, JsonLines, Markdown, SqlInsert, Html, Text }` com `const ALL: [Format; 8]`, `fn extension(self) -> &'static str` (`csv tsv json jsonl md sql html txt`) e `fn label(self) -> &'static str` (`CSV`, `TSV`, `JSON`, `JSON Lines`, `Markdown`, `SQL INSERT`, `HTML`, e para `Text` o texto traduzido `tr(Msg::FormatText)`, pt-BR `Texto alinhado`).
  - `struct ExportOptions { pub headers: bool, pub table: String, pub dialect: Dialect }`
  - `struct Exporter<W: Write>` com `fn new(w: W, format: Format, opts: ExportOptions, columns: &[Column]) -> io::Result<Self>`, `fn write_rows(&mut self, rows: &[Vec<Value>]) -> io::Result<()>`, `fn rows_written(&self) -> u64`, `fn finish(self) -> io::Result<W>`. Todos os formatos escrevem em streaming, exceto `Text`, que guarda as linhas e escreve no `finish` (precisa das larguras).
  - `fn to_string(format: Format, opts: &ExportOptions, columns: &[Column], rows: &[Vec<Value>]) -> String`
  - `fn guess_table(sql: &str, dialect: Dialect) -> Option<String>`: pelos tokens, o identificador (com `schema.` opcional) depois do único `FROM`, quando não há `JOIN` nem vírgula na lista do `FROM`; senão `None`.
- Regras por formato (fixture `F`: colunas `id INTEGER`, `name TEXT`, `note TEXT`; linhas `[Int(1), Text("Ana"), Text("a,b")]` e `[Int(2), Text("Bia \"B\""), Null]`; `\n` como fim de linha em todos):
  - **CSV** (`headers: true`): `id,name,note\n1,Ana,"a,b"\n2,"Bia ""B""",\n`. Aspas quando o campo tem `,`, `"`, `\r`, `\n` ou espaço nas pontas.
  - **TSV**: `id\tname\tnote\n1\tAna\ta,b\n2\tBia "B"\t\n`. Nos valores, `\` → `\\`, tab → `\t`, `\n` → `\n`, `\r` → `\r` (barra invertida literal).
  - **JSON**: `[\n  {"id":1,"name":"Ana","note":"a,b"},\n  {"id":2,"name":"Bia \"B\"","note":null}\n]\n`; vazio → `[]\n`. Objetos compactos com chaves na ordem das colunas; nomes repetidos ganham `_2`, `_3`. `Int` e `Float` finito → número; `Float` não finito → string; `Decimal` → número se for um literal numérico JSON válido, senão string; `Bool` → booleano; `Json` válido → embutido compacto (via `serde_json`), inválido → string; demais → string de `full_text`. `headers` é ignorado.
  - **JSON Lines**: `{"id":1,"name":"Ana","note":"a,b"}\n{"id":2,"name":"Bia \"B\"","note":null}\n`.
  - **Markdown** (sempre com cabeçalho): `| id | name | note |\n| --- | --- | --- |\n| 1 | Ana | a,b |\n| 2 | Bia "B" | NULL |\n`. `|` → `\|`, quebra de linha → `<br>`.
  - **SQL INSERT** (`table: "people"`, `Dialect::Sqlite`): `INSERT INTO people (id, name, note) VALUES (1, 'Ana', 'a,b');\nINSERT INTO people (id, name, note) VALUES (2, 'Bia "B"', NULL);\n`. Identificador (e cada parte de `schema.tabela`) entre aspas a menos que case `^[a-z_][a-z0-9_]*$` e não seja palavra-chave; aspas `"` (Generic, Postgres, Sqlite) ou `` ` `` (Mysql). Strings com `'` dobrado; `Bool` → `TRUE`/`FALSE`; números crus; `Bytes` → `X'hex'` (`'\xhex'` no Postgres).
  - **HTML** (sempre com cabeçalho): `<table>\n  <thead>\n    <tr><th>id</th><th>name</th><th>note</th></tr>\n  </thead>\n  <tbody>\n    <tr><td>1</td><td>Ana</td><td>a,b</td></tr>\n    <tr><td>2</td><td>Bia &quot;B&quot;</td><td>NULL</td></tr>\n  </tbody>\n</table>\n`. Escapa `& < > " '`.
  - **Texto alinhado**: `" id | name    | note\n----+---------+------\n  1 | Ana     | a,b\n  2 | Bia \"B\" | NULL\n"`. Célula achatada por `cell_text`, largura por `text_width`; `Int`/`Float`/`Decimal` à direita, resto à esquerda; separador com `largura + 2` traços unidos por `+`; espaços no fim da linha removidos. `headers: false` omite cabeçalho e separador (o mesmo vale para CSV e TSV).

- [ ] **Step 1: Escrever os testes**: um teste por formato com a fixture `F` e a saída exata acima (`csv_exact`, `tsv_exact`, `json_exact`, `jsonl_exact`, `markdown_exact`, `sql_insert_exact`, `html_exact`, `text_exact`), mais:
  - `csv_and_text_without_headers`; `json_empty_is_empty_array`; `json_duplicate_columns_get_suffix` (`[a, a]` → chaves `a` e `a_2`); `json_embeds_valid_json_and_strings_invalid` (`Json("{\"k\":[1]}")` → `{"k":[1]}`; `Json("{oops")` → `"{oops"`); `json_non_finite_float_is_string`.
  - `sql_insert_quotes_identifiers_per_dialect`: colunas `order`, `Total Value`, `id` → Sqlite `"order", "Total Value", id`; Mysql `` `order`, `Total Value`, id ``; tabela `public.Orders` → `public."Orders"`; `Bytes([0xde,0xad])` → `X'dead'` (Sqlite) e `'\xdead'` (Postgres).
  - `bytes_exported_in_full`: 40 bytes → o CSV contém os 80 dígitos hex, sem `…`.
  - `text_aligns_wide_chars`: `name = "東京"` → a coluna ocupa 4 de largura e as linhas ficam alinhadas.
  - `exporter_streams_in_batches`: `write_rows` em dois lotes == `to_string` com tudo junto, para todos os formatos.
  - `guess_table_cases`: `"select * from orders o where x = 1"` → `orders`; `"SELECT a FROM public.orders"` → `public.orders`; `"select * from a join b on true"` → `None`; `"select * from a, b"` → `None`; `"select 1"` → `None`.
  - `types::full_text_keeps_all_bytes`.
- [ ] **Step 2: Rodar** `cargo test export:: full_text` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(export): serializers for eight result formats"` + push.

---

### Task 7: Clipboard (OSC 52 + arboard)

**Files:**
- Create: `src/clipboard.rs`
- Modify: `Cargo.toml` (`arboard`, `base64 = "0.22"`), `src/lib.rs`, `src/editor/keymap.rs`, `src/app/mod.rs`, `src/app/event.rs`, `src/main.rs`, `src/i18n.rs`
- Test: `src/clipboard.rs`, `src/editor/keymap.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces (em `crate::clipboard`):
  - `enum ClipboardMode { Auto, Osc52, System }` (serde `lowercase`; padrão `Auto`).
  - `const OSC52_MAX: usize = 1_000_000;`
  - `fn osc52_sequence(text: &str) -> Option<String>`: `"\x1b]52;c;" + base64(text) + "\x07"`, ou `None` se o base64 passar de `OSC52_MAX`.
  - `fn system_available(get_env: impl Fn(&str) -> Option<String>) -> bool`: falso se `SSH_CONNECTION` ou `SSH_TTY` não vazios; no macOS, verdadeiro; senão, `DISPLAY` ou `WAYLAND_DISPLAY` não vazios.
  - `enum CopyResult { Copied, TooLargeForTerminal }`
  - `struct Clipboard` com `fn new(mode: ClipboardMode, events: Sender<AppEvent>) -> Clipboard` (usa `system_available(|k| std::env::var(k).ok())`; a thread `clipboard` só é criada no primeiro uso), `fn copy(&mut self, text: String) -> CopyResult`, `fn request_paste(&mut self, tab_id: u64) -> Option<String>` (`Some(interno)` na hora quando não há clipboard do sistema; senão pede à thread e devolve `None`), `fn internal(&self) -> &str`, `fn take_terminal_output(&mut self) -> Vec<String>`.
  - `CopyResult::TooLargeForTerminal` só quando o OSC 52 foi pulado **e** o clipboard do sistema não está em uso.
- Produces (outros):
  - `AppEvent::ClipboardText { tab_id: u64, text: Option<String> }` (resposta da thread; `None` → o App cola o interno).
  - `editor::handle_key(buf: &mut Buffer, key: KeyEvent, page: usize) -> KeyOutcome` (sem o `&mut String`) e `enum KeyOutcome { Handled, NotHandled, Copied(String), PasteRequested }`; `Ctrl+C` → `Copied(seleção)`, `Ctrl+X` → corta e `Copied`, `Ctrl+V` → `PasteRequested`.
  - `App::take_terminal_output(&mut self) -> Vec<String>`; `main.rs` escreve cada string em `stdout` e faz `flush` depois de cada `draw`.
  - `Msg::ClipboardTooLarge` (pt-BR `Grande demais para o clipboard do terminal (OSC 52); use exportar`).

- [ ] **Step 1: Escrever os testes**:
  - `clipboard::osc52_encodes`: `osc52_sequence("hi") == Some("\x1b]52;c;aGk=\x07".into())`; texto de 800.000 bytes → `None`.
  - `clipboard::system_available_cases`: SSH definido → falso; sem SSH, `DISPLAY=":0"` → verdadeiro (só no Linux: `#[cfg(target_os = "linux")]`); sem nada no Linux → falso.
  - `clipboard::osc52_mode_queues_and_pastes_internal`: `ClipboardMode::Osc52`, `copy("x")` → `take_terminal_output()` com 1 sequência, depois vazio; `request_paste(1) == Some("x")`.
  - `clipboard::too_large_without_system_clipboard`: modo `Osc52`, `copy` de 800.000 bytes → `TooLargeForTerminal` e nada enfileirado; `internal()` tem o texto.
  - `keymap::copy_cut_paste_outcomes`: `Ctrl+C` com seleção → `Copied("ab")`; `Ctrl+X` → `Copied` e o texto sai do buffer; `Ctrl+V` → `PasteRequested`.
  - `app_flow::editor_copy_emits_osc52`: digitar `abc`, `Ctrl+A`, `Ctrl+C` → `app.take_terminal_output()` contém `osc52_sequence("abc")`; `Ctrl+V` (com a seleção ainda ativa, substitui) → o buffer continua `abc` (o modo `Auto` sem display cola o interno na hora; com display, aguardar `ClipboardText`).
- [ ] **Step 2: Rodar** `cargo test clipboard keymap editor_copy` → FAIL.
- [ ] **Step 3: Implementar.** A thread recebe `enum ClipRequest { Set(String), Get { tab_id: u64 } }` por `std::sync::mpsc`; cria o `arboard::Clipboard` na primeira mensagem; falha de criação desliga o clipboard do sistema (as cópias seguem só com OSC 52; leituras respondem `None`).
- [ ] **Step 4: Rodar** `cargo test` → PASS; `cargo deny check` se disponível.
- [ ] **Step 5: Commit e push** `git commit -am "feat: system clipboard via OSC 52 with arboard fallback"` + push.

---

### Task 8: Seleção na grade e copiar

**Files:**
- Create: `src/app/results.rs`
- Modify: `src/result.rs`, `src/ui/result_panel.rs`, `src/ui/modal.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/i18n.rs`
- Test: `src/result.rs`, `src/ui/result_panel.rs`, `src/ui/modal.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `ResultTabs` (Task 5), `export::{Format, ExportOptions, to_string, guess_table}` (Task 6), `Clipboard::copy` (Task 7).
- Produces:
  - `GridState.anchor: Option<(usize, usize)>`; `struct CellRange { pub rows: RangeInclusive<usize>, pub cols: RangeInclusive<usize> }`; `GridState::selection(&self) -> CellRange` (a célula atual quando não há âncora). Em `handle_key`: `Shift` + setas/PgUp/PgDn/Home/End estende (cria a âncora se não houver); movimento sem `Shift` limpa a âncora; `Ctrl+A` seleciona todas as linhas carregadas e todas as colunas.
  - `fn selected_data(rs: &ResultSet, r: &CellRange) -> (Vec<Column>, Vec<Vec<Value>>)` (submatriz clonada, limitada ao que existe).
  - Grade: células no intervalo com `selection_bg`; a célula do cursor com `selection_bg` + `Modifier::REVERSED`.
  - `Action::CopySelection` (`y`, `Ctrl+C`) e `Action::CopyAs` (`Y`), escopo `Panel(Result)`; `Msg::KeyCopy` (`Copiar seleção`), `Msg::KeyCopyAs` (`Copiar como…`).
  - `App.copy_format: Format` (padrão `Tsv`) e `App.copy_headers: bool` (padrão `true`).
  - `struct CopyAsState { pub format: Format, pub headers: bool }`, `Modal::CopyAs(CopyAsState)`: `←/→` trocam o formato (circular em `Format::ALL`), `Espaço` alterna cabeçalho, `Enter` → `ModalOutcome::CopyAs(CopyAsState)`.
  - Cópia: 1 célula → `full_text` do valor; intervalo → `to_string(copy_format, ExportOptions { headers: copy_headers, table: guess_table(sql) ou "my_table", dialect }, …)`. Status `trf(Msg::CopiedRows, n, format)` (pt-BR `{n} linhas copiadas ({format})`) ou `tr(Msg::CopiedCell)` (`Valor copiado`); sem resultado → `tr(Msg::NothingToCopy)` (`Nada para copiar`). `TooLargeForTerminal` → aviso `Msg::ClipboardTooLarge`.

- [ ] **Step 1: Escrever os testes**:
  - `result::shift_moves_extend_rectangle`: em 3×3, de (0,0), `Shift+↓`, `Shift+→` → `selection() == CellRange { rows: 0..=1, cols: 0..=1 }`; `↓` sem shift → seleção volta a ser só a célula atual.
  - `result::ctrl_a_selects_all_loaded`; `result::selected_data_submatrix`.
  - `result_panel::range_is_highlighted`: as quatro células do intervalo têm `bg == theme.selection_bg`.
  - `modal::copy_as_cycles_formats_and_headers`.
  - `app_flow::copy_cell_and_range`: rodar `select name from customers order by id;`, foco na grade, `y` → a saída do terminal contém `osc52_sequence("Ana")`; `Shift+↓`, `Y`, `→` até `Format::Csv`, `Espaço` (sem cabeçalho), `Enter` → a saída contém `osc52_sequence("Ana\nBia\n")`; um `y` seguinte reusa CSV sem cabeçalho.
  - `app_flow::copy_huge_range_warns`: `select x, printf('%.2000c', 'x') from n;` (≈2,4 MB), foco na grade, `Ctrl+A`, `y` → a barra mostra `tr(Msg::ClipboardTooLarge)` (o teste só vale sem clipboard de sistema; pular com `if clipboard::system_available(...)`) e nenhuma sequência OSC 52 sai.
- [ ] **Step 2: Rodar** `cargo test result copy_as && cargo test --test app_flow copy_` → FAIL.
- [ ] **Step 3: Implementar** (os handlers do App vão em `app/results.rs`).
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(result): range selection and copy in any format"` + push.

---

### Task 9: Exportar para arquivo

**Files:**
- Create: `src/export/job.rs`
- Modify: `src/export/mod.rs`, `src/ui/modal.rs`, `src/app/results.rs`, `src/app/mod.rs`, `src/app/event.rs`, `src/app/keys.rs`, `src/i18n.rs`
- Test: `src/export/job.rs`, `src/ui/modal.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `Exporter` (Task 6), `driver_for`, `Session::execute`, `Session::cancel_handle`, `ConnectionConfig`, `resolve_user_path`.
- Produces (em `crate::export::job`):
  - `enum ExportScope { Loaded, All }`
  - `struct ExportRequest { pub format: Format, pub scope: ExportScope, pub path: PathBuf, pub options: ExportOptions }` (`Clone`, `PartialEq`, `Debug`)
  - `enum ExportEvent { Progress { id: u64, rows: u64 }, Done { id: u64, rows: u64, path: PathBuf }, Failed { id: u64, message: String }, Cancelled { id: u64 } }` e `AppEvent::Export(ExportEvent)`.
  - `struct ExportHandle { pub id: u64, .. }` com `fn cancel(&self)`.
  - `fn spawn_file_export(rt: &Handle, id: u64, req: ExportRequest, columns: Vec<Column>, rows: Vec<Vec<Value>>, events: Sender<AppEvent>) -> ExportHandle` (escreve num `spawn_blocking`).
  - `fn spawn_query_export(rt: &Handle, id: u64, cfg: ConnectionConfig, sql: String, req: ExportRequest, events: Sender<AppEvent>) -> ExportHandle`: conecta numa sessão nova, roda `execute` com um `RowSink` de capacidade 4 e escreve num `spawn_blocking` que lê com `blocking_recv`; `Progress` a cada 5.000 linhas; o cancelamento chama o `CancelHandle` da sessão (guardado depois de conectar) e marca uma flag que o escritor checa.
  - Ambas gravam em `.{nome}.part` na pasta de destino e renomeiam no fim; erro ou cancelamento apagam o `.part`.
- Produces (modal e App):
  - `Action::ExportResult` (`e`, `Panel(Result)`), `Msg::KeyExport` (`Exportar…`).
  - `struct ExportFormState { pub format: Format, pub scope: ExportScope, pub can_export_all: bool, pub path: String, pub path_edited: bool, pub table: String, pub headers: bool, pub field: ExportField, pub error: Option<Msg> }`, `enum ExportField { Format, Scope, Path, Table, Headers }` (`Scope` só existe quando `can_export_all`; `Table` só para `SqlInsert`); `Modal::Export(ExportFormState)`; `←/→` trocam formato e escopo, `Tab`/`↑/↓` andam entre campos, `Espaço` alterna cabeçalho, `Enter` valida (caminho não vazio) → `ModalOutcome::Export(ExportRequest)`.
  - `ModalAction::Export(ExportRequest)` para a confirmação de sobrescrever (`Msg::OverwriteFile`, pt-BR `Substituir {path}?`).
  - `App.exports: HashMap<u64 /*id*/, (u64 /*tab id*/, ExportHandle)>`. `Progress` → status Info `trf(Msg::Exporting, n)` (`Exportando… {n} linhas`); `Done` → `trf(Msg::Exported, n, path)` (`{n} linhas exportadas para {path}`); `Failed` → Error `trf(Msg::ExportFailed, msg)`; `Cancelled` → Warning `tr(Msg::ExportCancelled)`. `Action::Cancel` sem execução na aba cancela a exportação da aba. `shutdown` cancela todas.

- [ ] **Step 1: Escrever os testes**:
  - `job::file_export_writes_atomically`: Csv da fixture `F` da Task 6 em `tmp/out.csv` → `Done { rows: 2 }`, conteúdo == `to_string(...)`, e nenhum `.out.csv.part` na pasta.
  - `job::missing_directory_fails_cleanly`: destino `tmp/nao/existe/out.csv` → `Failed`.
  - `job::query_export_streams_all_rows`: SQLite com `n(x)` 1..=1200, `select x from n` → `Done { rows: 1200 }` e o arquivo CSV tem 1201 linhas.
  - `job::query_export_cancel_removes_partial`: a CTE recursiva longa do M1, `cancel()` após 200 ms → `Cancelled` em menos de 2 s e nem o destino nem o `.part` existem.
  - `modal::export_format_change_updates_extension_until_edited`: caminho `~/console-1.tsv`, `→` → `~/console-1.json`; digitar no caminho e depois `→` não muda o caminho.
  - `modal::export_scope_only_when_incomplete`: `can_export_all: false` → `Tab` nunca para em `Scope`.
  - `app_flow::export_loaded_rows`: rodar `select name from customers order by id;`, foco na grade, `e`, ir ao campo caminho, apagar com `Backspace` e digitar `{tmp}/c.csv`, escolher `Format::Csv`, `Enter` → aguardar o arquivo com `name\nAna\nBia\n`; repetir → aparece a confirmação de sobrescrever; `Enter` sobrescreve.
  - `app_flow::export_all_reruns_query`: `select x from n;` (500 carregadas), `e`, escopo `All`, caminho `{tmp}/n.csv`, `Enter` → aguardar `Done`; o arquivo tem 1201 linhas.
- [ ] **Step 2: Rodar** `cargo test job:: export_ && cargo test --test app_flow export_` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(export): export results to a file, optionally re-running the query"` + push.

---

### Task 10: Visualizador de texto: valor da célula e SQL do Output

**Files:**
- Modify: `src/ui/modal.rs`, `src/result.rs` (ou `src/export/mod.rs`: `pretty_value`), `src/app/results.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/i18n.rs`
- Test: `src/ui/modal.rs`, `src/result.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `fn pretty_value(v: &Value) -> String` em `crate::result`: `Json`, ou `Text` que começa com `{`/`[` e é JSON válido → `serde_json::to_string_pretty`; `Bytes` → hex completo em linhas de 32 bytes; resto → `full_text`.
  - `struct TextViewState { pub title: String, pub text: String, pub scroll: usize, pub hscroll: usize, pub wrap: bool }`, `Modal::TextView(TextViewState)`; teclas `↑/↓`, `PgUp/PgDn`, `Home/End`, `←/→` (só sem quebra), `w` alterna quebra, `y` → `ModalOutcome::Copy(String)`, `Esc`/`Enter`/`q` fecham. Ocupa até 90% da área; última linha com a dica `tr(Msg::TextViewHint)` (`y copiar · w quebrar linhas · Esc fechar`); tabs viram 4 espaços e outros caracteres de controle viram espaço.
  - `ModalOutcome::Copy(text)` → o App copia (Task 7) e mostra `tr(Msg::CopiedCell)`.
  - `Action::ViewCell` (`Enter`, `Panel(Result)`; título `{coluna} ({tipo})`), `Action::OutputViewSql` (`v`, `Panel(Output)`; título `{conexão} · {hora}`; texto = SQL e, se houver erro, uma linha em branco e a mensagem), `Action::OutputCopySql` (`y`, `Panel(Output)`). `Msg::KeyViewCell` (`Ver valor`), `Msg::KeyViewSql` (`Ver SQL completo`), `Msg::KeyCopySql` (`Copiar SQL`).

- [ ] **Step 1: Escrever os testes**:
  - `result::pretty_value_json_and_bytes`: `Json("{\"a\":[1,2]}")` → contém `"\n  \"a\": [\n"`; `Text("not json")` igual; `Bytes` de 40 bytes → 2 linhas.
  - `modal::text_view_scroll_wrap_copy`: texto de 100 linhas, `End` → `scroll` no fim (limitado à altura), `w` alterna, `y` → `Copy(texto)`.
  - `app_flow::cell_value_modal`: rodar `select '{"a":[1,2]}' as j;`, foco na grade, `Enter` → `app.modal()` é `TextView` com texto contendo `"a": [`; `y` → a saída do terminal contém `osc52_sequence` do texto bonito; `Esc` fecha.
  - `app_flow::output_view_and_copy_sql`: rodar `select 1;`, `F4`, `v` → `TextView` com `text` começando com `select 1`; `Esc`; `y` → a saída contém `osc52_sequence("select 1")`.
- [ ] **Step 2: Rodar** `cargo test pretty_value text_view && cargo test --test app_flow cell_value output_view` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(ui): text viewer for cell values and Output SQL"` + push.

---

### Task 11: Output — filtro por aba e pesquisa `/`

**Files:**
- Modify: `src/output.rs`, `src/ui/output_panel.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/i18n.rs`
- Test: `src/output.rs`, `src/ui/output_panel.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `HistoryEntry.tab_key`, `EditorTab.key` (Task 4), `fuzzy::fold` (Task 3).
- Produces:
  - `enum OutputFilter { All, Tab(String), Connection(String) }`; `OutputPanelState::cycle_filter(&mut self, tab: Option<&str>, conn: Option<&str>)` substitui `toggle_filter`: `All` → `Tab` → `Connection` → `All`, pulando `Connection` quando a aba não tem conexão.
  - `OutputPanelState.search: Option<OutputSearch>`, `struct OutputSearch { pub text: String, pub editing: bool }`; `fn begin_search(&mut self)`, `fn search_key(&mut self, k: KeyEvent) -> bool` (consome caracteres, `Backspace`, `Enter` (para de editar, mantém o filtro), `Esc` (apaga a pesquisa)); `visible()` aplica filtro **e** pesquisa (substring de `fold` no SQL, no nome da conexão ou no erro).
  - Título: sufixos `tr(Msg::OutputFilterTab)` (`aba atual`) / `tr(Msg::OutputFilterConnection)` e ` /{texto}` com a pesquisa; editando, a última linha do painel mostra `/{texto}` com cursor.
  - `Action::OutputSearch` (`/`, `Panel(Output)`), `Msg::KeyOutputSearch` (`Pesquisar no histórico`).
  - Roteamento em `App::on_key`: com foco no Output e `search.editing`, a tecla vai antes para `search_key`; a tabela só vê o que não foi consumido.

- [ ] **Step 1: Escrever os testes**:
  - `output::filter_cycles_tab_connection_all`: entradas de `t1/c1`, `t2/c1`, `t3/c2`; `cycle_filter(Some("t1"), Some("c1"))` → só `t1`; de novo → `t1` e `t2`; de novo → todas; sem conexão: `All` → `Tab` → `All`.
  - `output::search_matches_sql_connection_error_ignoring_accents`: pesquisa `"ACAO"` encontra o SQL `select 'ação'`; pesquisa pelo nome da conexão e por um trecho do erro também encontram.
  - `output_panel::search_keys_capture_input`: `begin_search`, `search_key('f')` consome (não alterna filtro), `Enter` para de editar e mantém `text == "f"`, `Esc` limpa.
  - `app_flow::output_filter_by_tab`: rodar `select 1;` no console-1, `Ctrl+T`, escolher conexão, rodar `select 2;`, `F4`, `f` → `app.output().visible()` só tem `select 2`; `/`, digitar `zzz` → vazio; `Esc` → volta.
- [ ] **Step 2: Rodar** `cargo test output && cargo test --test app_flow output_filter` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(output): filter by tab and search with /"` + push.

---

### Task 12: Buscar e substituir no editor

**Files:**
- Create: `src/editor/search.rs`, `src/editor/find.rs`, `src/ui/find_bar.rs`
- Modify: `Cargo.toml` (`regex = "1"`), `src/editor/mod.rs`, `src/editor/buffer.rs`, `src/editor/view.rs`, `src/ui/theme.rs`, `src/ui/mod.rs`, `src/app/tabs.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/app/draw.rs`, `src/i18n.rs`
- Test: `src/editor/search.rs`, `src/editor/find.rs`, `src/editor/buffer.rs`, `src/editor/view.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces (em `editor::search`):
  - `struct SearchQuery { pub pattern: String, pub case_sensitive: bool, pub whole_word: bool, pub regex: bool }` (`Clone`, `PartialEq`, `Default`)
  - `enum SearchError { InvalidRegex(String) }`
  - `fn find_all(text: &str, q: &SearchQuery) -> Result<Vec<Range<usize>>, SearchError>`: offsets em bytes, sem sobreposição, casamentos de tamanho zero descartados, padrão vazio → vazio. Monta uma `regex::Regex`: padrão escapado quando `!regex`, `(?i)` quando `!case_sensitive`, `\b(?:…)\b` quando `whole_word`.
  - `fn replace_all(text: &str, q: &SearchQuery, replacement: &str) -> Result<(String, usize), SearchError>` e `fn expand_replacement(text: &str, m: Range<usize>, q: &SearchQuery, replacement: &str) -> Result<String, SearchError>` (com `regex`, `$1`/`${nome}` expandem; sem, o texto é literal).
- Produces (em `editor::find`):
  - `enum FindField { Query, Replace }`; `struct FindState { pub query: SearchQuery, pub replace: String, pub replace_mode: bool, pub field: FindField, pub matches: Vec<Range<usize>>, pub current: Option<usize>, pub error: Option<String> }` com `fn new(replace_mode: bool, initial: &str) -> Self` (pré-preenchido com a seleção de uma linha, se houver), `fn refresh(&mut self, buf: &Buffer)` (recalcula quando `buf.version()` ou `query` mudou; guarda até `MAX_MATCHES = 10_000`), `fn next(&mut self, buf: &mut Buffer)` / `fn prev(&mut self, buf: &mut Buffer)` (circulares a partir do cursor; selecionam o casamento no buffer), `fn replace_current(&mut self, buf: &mut Buffer)`, `fn replace_all(&mut self, buf: &mut Buffer) -> usize`, `fn handle_key(&mut self, k: KeyEvent, buf: &mut Buffer) -> FindOutcome`, `enum FindOutcome { Handled, NotHandled, Close, ReplacedAll(usize) }`.
  - Teclas da barra: caracteres e `Backspace` editam o campo; `Tab` troca de campo (modo substituir); `Enter`/`↓` próxima (no campo Replace, `Enter` substitui a atual e vai para a próxima); `↑` anterior; `Alt+A` substituir tudo; `Alt+C`/`Alt+W`/`Alt+R` alternam opções; `Esc` → `Close`. O resto → `NotHandled` (por exemplo `F5` continua executando).
- Produces (outros):
  - `Buffer::replace_all(&mut self, text: &str)`: troca o texto inteiro num único passo de undo, mantendo o cursor (limitado ao texto novo). A Task 13 reusa.
  - `EditorTab.find: Option<FindState>`. `Action::Find` (`Ctrl+F`) e `Action::Replace` (`Ctrl+H`), `Global`: focam o editor e abrem (ou reabrem) a barra; `Msg::KeyFind` (`Buscar`), `Msg::KeyReplace` (`Substituir`).
  - `EditorView` ganha `search: Option<(&[Range<usize>], Option<usize>)>`; `Theme` ganha `search_bg` e `search_current_bg`.
  - `FindBar` (widget): 1 linha (2 no modo substituir) na base da área do editor: `Buscar: {query}  {i}/{n}  [Aa] [W] [.*]` (opções ativas em destaque; com mais de `MAX_MATCHES`, `{n}+`; com erro, `trf(Msg::FindInvalidRegex, msg)` em `theme.error`; sem casamento, `tr(Msg::FindNoMatch)`) e `Substituir: {replace}`. Rótulos `Msg::FindLabel`/`Msg::ReplaceLabel`.
  - Roteamento: modal → barra de busca da aba ativa (se aberta e foco no editor) → tabela → editor.
  - Status depois de substituir tudo: `trf(Msg::ReplacedCount, n)` (`{n} ocorrências substituídas`).

- [ ] **Step 1: Escrever os testes**:
  - `search::plain_case_and_word`: em `"Select sel selection SEL"`, `sel` sem maiúsculas → 4; com maiúsculas → 2 (`sel`, `selection`… conferir offsets); palavra inteira sem maiúsculas → `sel` e `SEL` (2).
  - `search::whole_word_unicode`: em `"ação acaoX ação"`, `ação` palavra inteira → 2 casamentos.
  - `search::regex_captures_and_invalid`: `(\w+)@x` → `$1!` em `"a@x b@x"` → `("a! b!", 2)`; `"("` com `regex: true` → `Err(InvalidRegex(_))`; `"("` sem regex → casa o parêntese literal.
  - `search::zero_length_and_empty`: `^` e `a*` com `regex: true` em `"bbb"` → vazio, sem laço; padrão vazio → vazio.
  - `buffer::replace_all_is_one_undo_step_and_keeps_cursor`.
  - `find::next_wraps_and_selects`: três casamentos, cursor depois do último → `next` seleciona o primeiro; `prev` volta ao último.
  - `find::replace_current_then_all_single_undo`: substituir atual muda 1; `replace_all` muda o resto; um `undo` desfaz o substituir-tudo inteiro.
  - `view::search_highlights`: casamento com `bg == theme.search_bg`; o atual com `theme.search_current_bg`.
  - `app_flow::find_and_replace`: digitar `select a from t; select b from t;`, `Ctrl+F`, digitar `from t`, `Enter` → `selected_text() == Some("from t")`; `Esc`; `Ctrl+H`, `Tab`, digitar `from u`, `Alt+A` → texto `select a from u; select b from u;` e a barra de status mostra `trf(Msg::ReplacedCount, &[("n", &2)])`; `Esc`, `Ctrl+Z` → texto original.
- [ ] **Step 2: Rodar** `cargo test search find buffer view && cargo test --test app_flow find_and_replace` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(editor): find and replace"` + push.

---

### Task 13: `config.toml` e `.editorconfig` no editor

**Files:**
- Create: `src/config/settings.rs`, `src/editor/editorconfig.rs`
- Modify: `Cargo.toml` (`ec4rs = "1.2"`), `src/config/mod.rs`, `src/editor/mod.rs`, `src/editor/buffer.rs`, `src/editor/view.rs`, `src/main.rs`, `src/app/mod.rs` (`App::new` recebe `Settings`), `src/app/tabs.rs`, `src/app/files.rs`, `tests/app_flow.rs` (helper)
- Test: `src/config/settings.rs`, `src/editor/editorconfig.rs`, `src/editor/buffer.rs`, `src/editor/view.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces (em `config::settings`):
  - `enum IndentStyle { Space, Tab }` (serde `lowercase`)
  - `struct EditorDefaults { pub indent_style: IndentStyle /* Space */, pub indent_size: usize /* 4 */, pub tab_width: Option<usize>, pub insert_final_newline: bool /* false */, pub trim_trailing_whitespace: bool /* false */ }`
  - `struct Settings { pub language: Option<String>, pub clipboard: ClipboardMode, pub editor: EditorDefaults }` (`Default`) e `Settings::load(path: &Path) -> (Settings, Option<String>)`: arquivo ausente → padrão sem aviso; inválido → padrão e a mensagem (`trf(Msg::ConfigInvalid, path, msg)`, pt-BR `config.toml inválido ({msg}); usando os padrões`).
  - `App::new(paths: AppPaths, settings: Settings, rt, events)`; `main.rs` carrega `Settings` antes do `i18n::init` e usa `settings.language` (substitui `config_language`). O aviso aparece na barra de status.
- Produces (em `editor::editorconfig`):
  - `struct EditorSettings { pub indent_tabs: bool, pub indent_size: usize, pub tab_width: usize, pub insert_final_newline: bool, pub trim_trailing_whitespace: bool }` com `EditorSettings::from_defaults(&EditorDefaults)`.
  - `fn resolve(file: &Path, workspace_root: &Path, defaults: &EditorDefaults) -> EditorSettings`: `ec4rs::ConfigFiles::open(file, None)`, mantendo só os arquivos cuja pasta está dentro de `workspace_root`, aplicados em ordem a um `ec4rs::Properties`; propriedade ausente ou inválida → padrão; `indent_size = tab` → `tab_width`; erro do ec4rs → padrões.
  - `fn apply_on_save(text: &str, s: &EditorSettings) -> Cow<'_, str>`: remove espaços e tabs no fim de cada linha (se `trim_trailing_whitespace`) e garante um `\n` final em texto não vazio (se `insert_final_newline`).
- Produces (buffer e view):
  - `Buffer::set_indent_tabs(&mut self, on: bool)`: com `on`, `insert_tab` insere `\t`.
  - `EditorView` expande `\t` até o próximo múltiplo de `buf.tab_width()` em desenho, rolagem horizontal e `cursor_screen_pos`.
- App: `EditorTab.settings: EditorSettings`, resolvido ao abrir arquivo e ao salvar como; consoles usam os padrões. `save_active`: `apply_on_save`; se mudou, `buffer.replace_all` antes de gravar.

- [ ] **Step 1: Escrever os testes**:
  - `settings::load_missing_invalid_and_full`: ausente → `Settings::default()` e `None`; `"language = 3"` → padrão e `Some(_)`; o TOML completo do README (abaixo) → valores lidos.
  - `editorconfig::resolves_sql_section_and_nested_override`: workspace com `.editorconfig` `root = true\n[*.sql]\nindent_style = tab\nindent_size = 2\ninsert_final_newline = true\ntrim_trailing_whitespace = true` e `sub/.editorconfig` com `[*.sql]\nindent_style = space` → `a.sql` com tabs e tamanho 2; `sub/b.sql` com espaços.
  - `editorconfig::ignores_files_above_workspace`: `outer/.editorconfig` com `indent_style = tab` e workspace `outer/ws` sem `.editorconfig` → padrões.
  - `editorconfig::apply_on_save_trims_and_adds_newline`: `"a  \nb\t"` → `"a\nb\n"`; com as duas opções desligadas → texto igual (`Cow::Borrowed`).
  - `buffer::indent_tabs_inserts_tab_char`.
  - `view::tab_expands_to_tab_stop`: `"\tx"` com `tab_width 4` → `x` na coluna gutter + 4; `cursor_screen_pos` na coluna 1 → gutter + 4.
  - `app_flow::editorconfig_applies_on_edit_and_save`: workspace com o `.editorconfig` acima; abrir `a.sql` (`select 1;\n`), `Ctrl+End`, digitar `Tab` e `x  ` → a linha nova começa com `\t`; `Ctrl+S` → o arquivo termina em `\tx\n` sem os espaços.
- [ ] **Step 2: Rodar** `cargo test settings editorconfig buffer view && cargo test --test app_flow editorconfig` → FAIL.
- [ ] **Step 3: Implementar.** Exemplo de `config.toml` (vai para o README na Task 17):

```toml
language = "pt-BR"     # or "en"
clipboard = "auto"     # auto | osc52 | system
[editor]
indent_style = "space" # space | tab
indent_size = 4
insert_final_newline = false
trim_trailing_whitespace = false
```

- [ ] **Step 4: Rodar** `cargo test` → PASS; `cargo deny check` se disponível.
- [ ] **Step 5: Commit e push** `git commit -am "feat(editor): settings file and .editorconfig support"` + push.

---

### Task 14: Arquivo lembra a última conexão

**Files:**
- Create: `src/config/file_connections.rs`
- Modify: `src/config/mod.rs`, `src/app/mod.rs`, `src/app/files.rs`, `src/app/dbpanel.rs`, `src/i18n.rs`
- Test: `src/config/file_connections.rs`, `tests/app_flow.rs`

**Interfaces:**
- Produces:
  - `struct FileBinding { pub connection: String, pub database: Option<String> }`
  - `struct FileConnections` com `load(path: impl Into<PathBuf>) -> anyhow::Result<Self>` (ausente → vazio), `empty(path)`, `get(&self, rel: &str) -> Option<&FileBinding>`, `set(&mut self, rel: String, b: FileBinding)`, `remove_prefix(&mut self, rel: &str)` (o arquivo e tudo abaixo de uma pasta), `rename_prefix(&mut self, from: &str, to: &str)`, `save(&self) -> anyhow::Result<()>` (atômico, 0600). TOML: `[files."reports/orders.sql"]\nconnection = "c1"`.
  - `fn workspace_key(root: &Path, path: &Path) -> Option<String>`: caminho relativo com `/`.
  - `App.file_conns: FileConnections` em `<data_dir>/file-connections.toml`; inválido → vazio, somente leitura (nunca sobrescreve) e aviso `trf(Msg::FileConnectionsInvalid, msg)`.
  - Ganchos: escolher conexão numa aba de arquivo grava o vínculo; abrir um arquivo aplica o vínculo quando a conexão existe; salvar como um console com conexão grava o vínculo do arquivo novo; renomear e apagar no Files atualizam o índice. Falha ao gravar → aviso na barra, sem perder o vínculo em memória.

- [ ] **Step 1: Escrever os testes**:
  - `file_connections::roundtrip_rename_remove`: `set("d/a.sql")`, `set("d/b.sql")`, `set("c.sql")`, `save`, `load` → igual; `rename_prefix("d", "e")` → `e/a.sql` e `e/b.sql`; `remove_prefix("e")` → só `c.sql`; modo 0600.
  - `file_connections::invalid_file_is_error_and_untouched`.
  - `app_flow::file_remembers_connection`: abrir `a.sql` pelo Files, `F6`, `Enter` (conexão `c1`), `Ctrl+W`, abrir `a.sql` de novo → `connection_id == Some("c1")`; um `App` novo sobre os mesmos caminhos, abrindo `a.sql` → também `c1`.
- [ ] **Step 2: Rodar** `cargo test file_connections && cargo test --test app_flow file_remembers` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(workspace): remember each file's connection"` + push.

---

### Task 15: Restaurar a sessão

**Files:**
- Create: `src/session.rs`, `src/app/persist.rs`
- Modify: `src/lib.rs`, `src/app/mod.rs`, `src/app/tabs.rs`, `src/app/event.rs`, `src/main.rs`, `src/i18n.rs`
- Test: `src/session.rs`, `src/app/persist.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `EditorTab.key` (Task 4), `Visibility`, `workspace_key` (Task 14).
- Produces (em `crate::session`):
  - `struct TabState { pub key: String, pub file: Option<String> /* relativo ao workspace */, pub title: String, pub connection: Option<String>, pub cursor: (usize, usize), pub text: Option<String> /* só consoles */ }`
  - `struct PanelState { pub files: bool, pub databases: bool, pub bottom: Option<String> /* "result" | "output" */, pub fullscreen: bool }`
  - `struct SessionState { pub version: u32 /* 1 */, pub active: usize, pub tabs: Vec<TabState>, pub panels: PanelState }`
  - `fn load(path: &Path) -> Result<Option<SessionState>, SessionError>` (ausente → `Ok(None)`; inválido ou `version` desconhecida → `Err`) e `fn to_toml(s: &SessionState) -> String`.
- Produces (em `app::persist`):
  - `enum PersistCommand { Session(String), Draft { key: String, text: String }, RemoveDraft(String), ClearDrafts }` (os de rascunho são usados na Task 16).
  - `fn spawn(rt: &Handle, data_dir: PathBuf, events: Sender<AppEvent>) -> (UnboundedSender<PersistCommand>, JoinHandle<()>)`: grava `session.toml` de forma atômica e 0600; erros → `AppEvent::PersistError(String)` (o primeiro de cada tipo).
- Produces (App):
  - `App::session_state(&self) -> SessionState`.
  - Na criação, `App::new` carrega a sessão: arquivo existe → reabre os arquivos (os que sumiram são pulados), recria os consoles com título e texto, aplica conexões conhecidas (desconhecidas → sem conexão), cursor (limitado), aba ativa e painéis; `next_console` = maior `console-N` + 1. Sem abas restauradas → um console vazio, como hoje. Avisos: `trf(Msg::SessionMissingFiles, n)` (`{n} arquivo(s) da última sessão não existem mais`); sessão inválida → renomear para `session.toml.bak` e `trf(Msg::SessionInvalid, msg)`.
  - `AUTOSAVE_EVERY = 5 s`: em `AppEvent::Tick` (e em qualquer evento) depois do prazo, `App::autosave_now(&mut self)` (pública, para testes) serializa a sessão e manda `PersistCommand::Session` se o texto mudou desde o último envio.
  - `App::shutdown(self) -> Vec<JoinHandle<()>>`: envia a sessão final, fecha os canais e devolve as tasks do histórico e da persistência; `main.rs` espera todas com o prazo existente.
  - Confirmação de saída: só abas de arquivo sujas; consoles sujos entram também se houve `PersistError` nesta execução.

- [ ] **Step 1: Escrever os testes**:
  - `session::roundtrip`: um estado com 1 arquivo e 1 console com texto `"select 'ção'\n"` → `to_toml` → gravar → `load` → igual.
  - `session::missing_is_none_invalid_is_err`: ausente → `Ok(None)`; `"version = 9"` → `Err`.
  - `persist::writes_session_atomically_with_0600`.
  - `app_flow::session_restored_on_reopen`: abrir `a.sql`, escolher `c1`; `Ctrl+T`, digitar `select 2`; `F1` (esconde Files); `shutdown` e esperar as tasks; `App` novo sobre os mesmos caminhos → 2 abas (`a.sql` com `c1`, console com `select 2`), console ativo, Files oculto.
  - `app_flow::session_skips_missing_file_and_warns`: depois de salvar a sessão com `a.sql`, apagar o arquivo; `App` novo → só o console e a barra mostra `trf(Msg::SessionMissingFiles, &[("n", &1)])`.
  - `app_flow::invalid_session_is_backed_up`: `session.toml` com lixo → `App` abre com 1 console, existe `session.toml.bak` e há aviso.
  - `app_flow::quit_with_dirty_console_does_not_ask` (novo) e `quit_with_dirty_tab_asks` (alterar para usar uma aba de arquivo suja).
- [ ] **Step 2: Rodar** `cargo test session persist && cargo test --test app_flow session quit_` → FAIL.
- [ ] **Step 3: Implementar.** Ajustar `tests/app_flow.rs::TestApp` para chamar `shutdown` e aguardar as tasks quando o teste precisa reabrir o app.
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(app): restore tabs, connections and panels on restart"` + push.

---

### Task 16: Rascunhos automáticos e recuperação após crash

**Files:**
- Modify: `src/app/persist.rs`, `src/app/mod.rs`, `src/app/tabs.rs`, `src/app/files.rs`, `src/i18n.rs`
- Test: `src/app/persist.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: `PersistCommand` (Task 15), `Buffer::replace_all` (Task 12), `EditorTab.key`.
- Produces:
  - Writer: `Draft` grava `<data_dir>/drafts/<key>.sql` (atômico, 0600; pasta 0700); `RemoveDraft` apaga; `ClearDrafts` apaga todos os `*.sql` da pasta. Uma `key` com caracteres fora de `[A-Za-z0-9_-]` é ignorada (o nome do arquivo nunca sai da pasta).
  - `EditorTab.draft_version: Option<u64>`: versão do buffer do último rascunho enviado.
  - `autosave_now` também: para cada aba suja com `buffer.version() != draft_version` → `Draft`; aba limpa com `draft_version` → `RemoveDraft` e zera.
  - Salvar a aba e fechá-la (descartando) → `RemoveDraft`. `shutdown` → `ClearDrafts` depois da sessão final.
  - Recuperação em `App::new`, depois de restaurar a sessão: cada `drafts/<key>.sql` cuja chave casa com uma aba → `replace_all` (se o texto difere) e a aba fica suja; os outros abrem como console com o texto e o rascunho antigo é removido. Mensagem `trf(Msg::DraftsRecovered, n)` (`Alterações não salvas recuperadas em {n} aba(s)`).

- [ ] **Step 1: Escrever os testes**:
  - `persist::draft_write_remove_clear` (inclui modo 0600 e a chave inválida `../x` ignorada).
  - `app_flow::draft_recovered_after_crash`: abrir `a.sql`, digitar `-- novo`, `autosave_now()`, aguardar o arquivo do rascunho; descartar o `App` **sem** `shutdown` (simula crash) e criar outro sobre os mesmos caminhos → a aba `a.sql` contém `-- novo`, `is_dirty()`, e a barra mostra `trf(Msg::DraftsRecovered, &[("n", &1)])`; `Ctrl+Z` volta ao texto do disco.
  - `app_flow::orphan_draft_opens_as_console`: gravar `drafts/tx.sql` com `select 9` sem sessão → um console com `select 9`.
  - `app_flow::clean_quit_and_save_remove_drafts`: rascunho criado, `Ctrl+S` → o arquivo do rascunho some; outro rascunho e `shutdown` → a pasta `drafts` fica sem `*.sql`.
- [ ] **Step 2: Rodar** `cargo test persist && cargo test --test app_flow draft` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** `cargo test` → PASS.
- [ ] **Step 5: Commit e push** `git commit -am "feat(app): autosave drafts and recover them after a crash"` + push.

---

### Task 17: Verificação manual e documentação

**Files:**
- Modify: `README.md`, `docs/README.pt-BR.md`, `CHANGELOG.md`, `docs/ARCHITECTURE.md`, `CONTRIBUTING.md` (se a seção de atalhos/i18n mudou), `docs/superpowers/plans/2026-11-28-m1-followups.md` (marcar o que o M2 resolveu), `docs/superpowers/plans/2026-11-28-roadmap.md` (M2 concluído)

- [ ] **Step 1: Verificação manual no tmux** (`DATABASETUI_HOME=$(mktemp -d)`, banco do `scripts/demo-db.sh`, `tmux new-session -d -x 120 -y 40 'cargo run --release'`, `tmux capture-pane -p`):
  - paleta (`Ctrl+P`, `exp`) → acha "Exportar…";
  - `select * from orders; select * from customers;` selecionados + `F5` → duas abas de resultado, `[`/`]` alternam;
  - `y`, `Y` (CSV), `e` para `/tmp/o.csv` com "exportar tudo" → arquivo com 1201 linhas;
  - `Enter` numa célula → modal; `Ctrl+F`/`Ctrl+H` → barra; `F4`, `f`, `/`, `v`;
  - sair com `Ctrl+Q` e abrir de novo → abas, conexões e painéis voltam; `kill -9` no processo com uma aba suja e abrir de novo → rascunho recuperado.
  - Conferir a restauração do terminal ao sair.
- [ ] **Step 2: Atualizar a documentação**:
  - README (en e pt-BR): status "milestone M2", lista do que existe, tabela de atalhos igual a `BINDINGS` (gerar a partir de `keys_label`/`title` com um teste auxiliar, se ajudar), atalhos dos painéis Result e Output, copiar/exportar (formatos, OSC 52, `set -g set-clipboard on` no tmux, `clipboard = …`), exemplo de `config.toml`, `.editorconfig`, sessão e rascunhos, tabela "Files and data" com `session.toml`, `file-connections.toml` e `drafts/`, limitações conhecidas (`Ctrl+Backspace` = `Ctrl+H` em muitos terminais; "exportar tudo" usa uma conexão nova).
  - ARCHITECTURE: módulos novos (`export`, `clipboard`, `fuzzy`, `session`, `editor::search`/`find`/`editorconfig`, `config::settings`/`file_connections`, `app::persist`), a tabela de ações e o fluxo de persistência.
  - CHANGELOG `[Unreleased]`: Added/Changed/Fixed do M2.
- [ ] **Step 3: Rodar** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check` → limpo.
- [ ] **Step 4: Commit e push** `git commit -am "docs: M2 usage, shortcuts, configuration and architecture"` + push.
