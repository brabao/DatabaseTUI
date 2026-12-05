# M8 — Polimento — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:**
- O binário passa a se chamar `databasetui`, ganha `--version`/`--help` e sai sem o driver falso.
- As cores ficam certas em truecolor e em 256 cores, com temas `dark`/`light` e cores próprias.
- Toda ação da tabela de atalhos se remapeia em `[keys]`, com conflitos avisados.
- Os painéis se redimensionam pelo teclado e pelo mouse.
- O mouse funciona nos painéis e no editor (no vim, como no Neovim).
- O app abre em menos de 200 ms num perfil pesado.
- Um workflow gera binários estáticos para Linux e macOS, instalados com `curl … | sh`.
- Entram as pendências escolhidas (quatro do M7 que o usuário citou).

**Architecture:**
- `app::keys::Bindings` é construída na inicialização a partir de `DEFAULT_BINDINGS` e do `[keys]`, e é a única fonte do despacho e dos rótulos.
- `ui::theme::Theme::resolve` escolhe o tema e o modo de cor.
- `ui::hit::HitMap` é preenchido pelo desenho de cada quadro e consultado pelos eventos de mouse (`app::mouse`).
- `app::layout::PanelSizes` guarda as divisórias, que vão para a sessão.
- `.github/workflows/release.yml` e `install.sh` cuidam do release.

**Tech Stack:** o do M7.
- Dependência nova de runtime: `mimalloc`, só no alvo musl (Task 12).
- Dependências novas de teste: `libc` (já na árvore, para o `openpty` do teste de inicialização, Task 11) e o próprio crate com a feature `testing`.

**Spec:** `docs/superpowers/specs/2026-12-04-m8-polimento-design.md` (manda neste marco) · Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` · Pendências: mapa no design §7.

## Global Constraints

- Nome do binário: **`databasetui`** a partir da Task 1 (antes, `dbtui`). Nome do pacote: `databasetui`. Plataformas: Linux e macOS.
- **Não mudam com o nome novo** (design §6.2):
  - caminhos, `DATABASETUI_HOME`, `KEYRING_SERVICE`;
  - a marca `dbtui-ssh-v1`;
  - os savepoints `dbtui_meta`/`dbtui_explain`;
  - `DBTUI_IT` e os nomes das imagens e usuários de teste;
  - os documentos antigos em `docs/superpowers/`.
- A thread de UI nunca faz E/S de rede nem de banco. **Nada antes do primeiro quadro** faz rede, keyring ou leitura proporcional ao histórico (design §6.7).
- **Desempenho** (build de release, testes `#[ignore]` rodados na verificação manual):
  - inicialização no perfil pesado < **200 ms** de mediana (`startup_bench::first_frame_under_budget`, Task 11);
  - os orçamentos do M7 continuam: `editor_bench` ≤ 1 ms e `format_bench` < 100 ms.
- **Números do design:**
  - duplo/triplo clique em até **400 ms** na mesma célula;
  - a roda move **3** linhas;
  - redimensionar: passo de **2** colunas ou **1** linha;
  - limites dos painéis:
    - coluna esquerda com no mínimo **16** colunas e deixando **40** para o editor;
    - Files e Databases com no mínimo **3** linhas;
    - `MIN_BOTTOM`/`MIN_EDITOR` como hoje;
  - tamanhos padrão **22% / 40% / 40%**.
- **Atalhos do usuário nunca roubam a digitação** (design §6.6.3) e **nunca há conflito silencioso**.
- **O mouse nunca muda texto, nunca roda SQL e nunca fecha sem as confirmações de sempre** (design §4).
- Todos os testes do M1 ao M7 continuam passando, com ajustes mecânicos de API só onde a task diz.
- **Projeto open source profissional** (como no M7):
  - **Idioma:** código, identificadores, comentários, rustdoc, commits, `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `docs/ARCHITECTURE.md` e `docs/RELEASING.md` em **inglês**. `docs/README.pt-BR.md` em português.
  - **Commits:** Conventional Commits.
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]`).
  - **Robustez:** nada de `unwrap()` nem `expect()` fora de testes, exceto em invariantes comentadas; nada de `unsafe` novo, exceto o `openpty`/`fork` do teste de inicialização (Task 11), comentado.
  - **Dependências:** só as do Tech Stack.
- **Textos via i18n** (`crate::i18n`, `en` e `pt-BR`). Os textos citados aqui são os valores `pt-BR`; o implementador escreve também o `en`. Os testes usam `tr(Msg::…)`/`trf(…)`, nunca texto literal traduzido.
- **Atalhos:** toda ação nova entra em `DEFAULT_BINDINGS` (ou em `Action::PALETTE_ONLY`), na ajuda (`F12`), nas tabelas do `README.md` e do `docs/README.pt-BR.md` e na tabela de nomes de ações (a partir da Task 3) **na mesma task**. Os testes `readme_shortcuts*` conferem isso.
- **Configuração:** toda chave nova do `config.toml` entra na seção "Configuration" dos dois READMEs na mesma task; um valor inválido dá aviso e o padrão, como as seções existentes.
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
- Antes do PR (Task 13): `rustup toolchain install stable --profile minimal -c clippy` e `cargo +stable clippy --all-targets -- -D warnings` (a CI usa o estável mais novo).
- **Commit e push a cada task** (`git push -u origin ccr-93242b2f-tn0ko4`). O corpo do commit da task (ou do commit de correção) registra as **rulings** e os **minors adiados** da revisão daquela task, para sobreviverem a um reset do container.
- **Ações externas:** criar tag, release ou publicar em qualquer lugar só com confirmação do usuário. O workflow é testado em dry-run.
- **Modelo por task** (pedido do usuário): cada task diz `Modelo: forte` (inicialização, atalhos, mouse do editor vim, release e instalador, pendências do ANALYZE e do formatador/autocomplete) ou `Modelo: intermediário` (mecânica, UI, tema, documentação). Revisões de diffs pequenos e re-revisões de correções usam o intermediário.

## Decisões deste plano (complementam o design)

1. **Nomes das ações** (`Action::config_name(self) -> &'static str` e a tabela a que pertencem):
   - **`[keys]`**:
     - `run`, `explain`, `explain_analyze`, `format`, `cancel`, `commit`, `rollback`;
     - `choose_connection`, `new_console`, `close_tab`, `next_tab`, `prev_tab`, `save`, `quit`, `help`;
     - `toggle_files`, `toggle_databases`, `toggle_result`, `toggle_output`, `fullscreen`;
     - `focus_next`, `focus_prev`, `focus_left`, `focus_right`, `focus_up`, `focus_down`, `back_to_editor`;
     - `command_palette`, `find`, `replace`;
     - `resize_left`, `resize_right`, `resize_up`, `resize_down` (Task 4);
     - os só da paleta: `toggle_keymap`, `toggle_tx_mode`, `reload_snippets`, `reset_layout`.
   - **`[keys.files]`**: `open`, `new_file`, `new_folder`, `rename`, `delete`, `filter`.
   - **`[keys.databases]`**: `toggle`, `new_connection`, `edit_connection`, `delete_connection`, `reload`, `filter`.
   - **`[keys.result]`**: `view_cell`, `prev_tab`, `next_tab`, `copy`, `copy_as`, `export`, `select_all`, `search`, `next_match`, `prev_match`.
   - **`[keys.plan]`**: `toggle`, `collapse`, `expand`, `details`, `raw`, `copy_raw`, `prev_tab`, `next_tab`.
   - **`[keys.output]`**: `go_to_error`, `reopen`, `filter`, `search`, `view_sql`, `copy_sql`.
   - **`[keys.vim]`**: `leader`, `run`, `explain`, `explain_analyze`, `format`.
2. **Tipos dos atalhos** (`src/app/keys.rs`):
   - `Binding.chords` passa a `Vec<Chord>` (owned), e `DEFAULT_BINDINGS: &[DefaultBinding]` guarda a forma estática;
   - `pub struct Bindings { entries: Vec<Binding>, vim: LeaderKeys }`, com:
     - `Bindings::defaults()`;
     - `Bindings::build(&KeySettings, Keymap) -> (Bindings, Vec<String>)` (os avisos já traduzidos);
     - `action_for`, `keys_label`, `status_hint`, `connecting_hint`, `leader()`;
   - `pub struct LeaderKeys { pub leader: char, pub run: char, pub explain: char, pub explain_analyze: char, pub format: char }` (padrão `' '`, `r`, `e`, `E`, `f`);
   - `Chord::parse(&str) -> Result<Chord, ChordError>` e `Chord::label` canônico, com `parse(label(c)) == c` para toda tecla da tabela;
   - `src/config/keys.rs`: `pub struct KeySettings { pub tables: BTreeMap<String, BTreeMap<String, KeySpec>> }`, com `enum KeySpec { One(String), Many(Vec<String>) }`, lido do `[keys]` sem validar (a validação é do `Bindings::build`, que conhece as ações). `Settings.keys: KeySettings`.
3. **Escopo das teclas do usuário:**
   - no `[keys]`, uma tecla de texto (design §6.6.3) vira `Scope::OutsideEditor`, e as outras, `Scope::Global`;
   - o `Esc` de `back_to_editor` continua `Keymaps::StandardOnly`; as outras teclas valem nos dois esquemas;
   - nas tabelas de painel, o escopo é o do painel.
4. **Sobreposição de escopos** para conflitos:
   - `Global` sobrepõe todos;
   - `OutsideEditor` sobrepõe a si e a todos os painéis;
   - cada painel sobrepõe só a si (`Result` e `Plan` nunca valem juntos);
   - `StandardOnly` e `Both` se sobrepõem.

   Os padrões não podem ter conflito entre si (teste).
5. **`Shift` exato nas teclas que não são caracteres:** em `Chord::matches`, para um `code` que não é `Char`, os bits `CTRL|ALT|SHIFT` do evento têm de ser iguais aos da tecla. Exceção: `BackTab`, cujo `SHIFT` é implícito e ignorado. Os caracteres seguem a regra de hoje.
6. **Tema** (`src/ui/theme.rs`):
   - `pub enum ColorMode { TrueColor, Indexed256 }` e `pub fn detect(colorterm: Option<&str>, term: Option<&str>) -> ColorMode`;
   - `pub enum ThemeName { Dark, Light }`;
   - `pub struct ThemeSettings { name, colors: ColorChoice, overrides: BTreeMap<String, String> }` em `Settings.theme`, com `ColorChoice { Auto, TrueColor, Indexed256 }` (`"auto"`, `"truecolor"`, `"256"`);
   - `Theme::resolve(&ThemeSettings, ColorMode) -> (Theme, Vec<String>)`;
   - `pub fn nearest_256(r, g, b) -> u8` (índices 16 a 255, distância "redmean").

   `main` chama `detect` com as variáveis reais. `App::new` recebe o tema resolvido pelo `Settings` (o `App` passa a guardar `Theme` sem `Default` fixo).
7. **Tamanhos:**
   - `pub struct PanelSizes { pub left_pct: u16, pub files_pct: u16, pub bottom_pct: u16 }` (`Default` 22/40/40);
   - `layout::compute(area, &Visibility, &PanelSizes) -> Rects`, e `Rects` ganha `dividers: Dividers { left: Option<Rect>, files: Option<Rect>, bottom: Option<Rect> }`;
   - `PanelState.sizes: Option<PanelSizes>` (serde, opcional);
   - `PanelSizes::nudge(&mut self, Divider, delta_cells: i32, area: Rect, &Visibility)` converte células em porcentagem em relação ao espaço disponível, e `PanelSizes::set_from_pointer(Divider, x_or_y, area, &Visibility)` faz o mesmo para o arraste.
8. **Mapa de alvos** (`src/ui/hit.rs`):
   - `pub struct HitMap { regions: Vec<(Rect, Target)> }`, com `clear`, `push(Rect, Target)` e `at(x, y) -> Option<Target>` (o último empurrado que contém o ponto vence);
   - `pub enum Target` com as variantes do design §6.5;
   - os widgets que precisam recebem `hits: Option<&'a mut HitMap>` no struct;
   - o `App` guarda `hits: HitMap` (refeito em `draw`) e `editor_geom: Option<EditorGeometry { area, gutter, top_line, left_col, tab }>` para converter coordenadas em `Pos`.
9. **Mouse no app** (`src/app/mouse.rs`):
   - `App::on_mouse(MouseEvent)` (só com `mouse = true`);
   - `MouseState { last_down: Option<(Instant, u16, u16, u8 /*count*/)>, drag: Option<Drag> }`, com `enum Drag { Divider(Divider), EditorSelect, GridSelect }`;
   - o editor recebe `editor::mouse` (padrão) e `VimState::mouse_*` (vim, Task 6):
     - `mouse_click(&mut self, buf, pos)`;
     - `mouse_drag(&mut self, buf, pos)`;
     - `mouse_word(&mut self, buf, pos)`;
     - `mouse_line(&mut self, buf, pos)`;
     - `mouse_scroll_clamp(&mut self, buf, first, last)`.
10. **Captura do mouse** (`src/main.rs`):
    - comandos próprios `EnableMouse`/`DisableMouse` (`crossterm::Command`) que escrevem `\x1b[?1000h\x1b[?1002h\x1b[?1006h` e o inverso;
    - desligados em `restore_terminal` e no gancho de pânico;
    - `Settings.mouse: bool` (padrão `true`).
11. **Linha de comando:** `src/cli.rs` com `pub enum Cli { Run, Version, Help }` e `pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Cli, String>`. O texto do `--help` é em inglês (como `--help` de ferramentas de terminal) e lista os caminhos de `AppPaths` desta plataforma, sem criar as pastas.
12. **Textos novos (pt-BR):**
    - paleta: `Mover divisória para a esquerda`/`para a direita`/`para cima`/`para baixo` (os quatro `Resize*`) e `Restaurar tamanhos dos painéis`;
    - avisos de atalho:
      - `[keys]: ação desconhecida "{name}" em [{table}]`;
      - `[keys]: tecla inválida "{key}" em {table}.{name}: {why}`;
      - `[keys]: {key} já é de {other}; {table}.{name} ficou com o padrão (remapeie {other} também)`;
      - `[keys]: {key} em {table}.{name} esconde o comando do vim`;
    - avisos de tema: `[theme]: tema desconhecido "{name}"`, `[theme]: cor inválida "{value}" em {name}`, `[theme]: chave desconhecida "{name}"`;
    - mensagens com `{key}`: `Sem resultado. Tecle {key} para executar.`, `o statement já é um EXPLAIN; rode com {key}`;
    - rodapé da aba Plan: `{raw} texto  {details} detalhes  {copy} copiar`;
    - formatar fora do editor: `formatado: {tab}` (e as variantes com não suportados);
    - Plan: `ANALYZE` (título de leitura).

## Review Focus

1. **Atalho do usuário que rouba a digitação ou o vim.**
   - `[keys] run = "r"` deixa digitar `r` no editor e roda com `r` só fora dele.
   - `[keys] find = "Ctrl+R"` no vim avisa que esconde o redo.
   - `[keys] format = "Ctrl+F"` sem remapear `find` avisa e mantém os dois padrões.
   - Testes: `keys::text_key_in_global_is_outside_editor`, `keys::vim_shadow_warns`, `keys::conflict_with_default_keeps_defaults` (Task 3) e `app_flow::remapped_key_runs` (Task 3).
2. **`Alt+Shift+←` contra `Alt+←`:** redimensiona e não muda o foco; `Alt+←` ainda muda o foco, com e sem kitty. Teste: `keys::shift_is_exact_for_non_chars` (Task 3) e `layout_flow::resize_keys_by_focus` (Task 4).
3. **Mouse no editor vim em cada modo:**
   - clique no insert continua insert;
   - arrastar a partir do normal entra em visual por caractere;
   - um clique cancela `3d` pendente;
   - `.` depois de um clique repete a última edição, não o clique;
   - `u` não desfaz cliques.

   Teste: `mouse_flow::vim_modes` (Task 6).
4. **Inicialização:**
   - nenhuma consulta de posição do cursor (`setup_terminal` não escreve `\x1b[6n`);
   - um terminal que não responde à consulta do teclado não impede de abrir;
   - o perfil pesado abaixo de 200 ms.

   Testes: `startup_bench::first_frame_under_budget` e `startup_bench::silent_terminal_still_opens` (Task 11, `#[ignore]`).
5. **Instalador:**
   - checksum errado não instala nada;
   - plataforma desconhecida falha;
   - caminho com espaço funciona;
   - o script nunca chama `sudo`.

   Teste: `scripts/test-install.sh` na CI (Task 12).
6. **ANALYZE e transação:** rodar de novo durante um `Alt+E` numa transação aberta do PostgreSQL não pergunta, e a transação continua (`TX`); durante uma query, continua perguntando. Teste: `plan_flow::rerun_during_explain_in_open_tx_skips_warning` (Task 9).

---

## File Structure

```
Cargo.toml                        # [[bin]] databasetui, feature testing, profile.release, mimalloc (musl), dev: libc, self
src/main.rs                       # cli, mouse capture, startup path
src/cli.rs                        # --version / --help — novo
src/lib.rs                        # cli, testing gated
src/db/mod.rs                     # #[cfg(any(test, feature = "testing"))] pub mod testing
src/db/postgres.rs                # application_name
src/ui/theme.rs                   # ColorMode, ThemeName, palettes, resolve, nearest_256
src/config/settings.rs            # mouse, theme, keys
src/config/keys.rs                # KeySettings — novo
src/app/keys.rs                   # DEFAULT_BINDINGS, Bindings, Chord::parse, validation, LeaderKeys
src/app/mod.rs, draw.rs           # Bindings, Theme, HitMap, MouseState
src/app/layout.rs                 # PanelSizes, Dividers
src/session.rs, app/persist.rs    # sizes
src/ui/hit.rs                     # HitMap, Target — novo
src/app/mouse.rs                  # mouse dispatch — novo
src/editor/mouse.rs               # standard keymap mouse — novo
src/editor/vim/mod.rs             # leader config, mouse_*
src/editor/view.rs                # combining marks, invisible chars, geometry
src/ui/tabs_bar.rs, result_panel.rs, files_panel.rs, db_tree.rs, output_panel.rs, plan_view.rs, modal.rs
src/format/mod.rs, structure.rs   # phrase keyword case, KEY, ;;
src/sql/complete/context/mod.rs   # non-reserved keywords as names
src/app/exec.rs, plan.rs          # RerunAbortsTx, plan title, format message
src/workspace.rs                  # case-only rename
src/i18n.rs
.github/workflows/release.yml     # novo
.github/workflows/ci.yml          # install test, shellcheck
install.sh                        # novo
scripts/test-install.sh           # novo
docs/RELEASING.md                 # novo
README.md, docs/README.pt-BR.md, docs/ARCHITECTURE.md, CHANGELOG.md, CONTRIBUTING.md, SECURITY.md
tests/startup_bench.rs, mouse_flow.rs, layout_flow.rs  # novos
tests/common/*, app_flow.rs, vim_flow.rs, plan_flow.rs, format_flow.rs, completion_flow.rs, readme_shortcuts*.rs
```

---

### Task 1: Binário `databasetui`, linha de comando, feature `testing` e perfil de release

**Modelo:** intermediário.

**Files:**
- Create: `src/cli.rs`
- Modify:
  - `Cargo.toml`, `src/main.rs`, `src/lib.rs`, `src/db/mod.rs`, `src/db/postgres.rs`, `src/i18n.rs`;
  - `README.md`, `docs/README.pt-BR.md`, `CONTRIBUTING.md`, `SECURITY.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md`;
  - `scripts/*.sh` (onde citarem o binário);
  - os testes que chamam o binário ou citam `dbtui` como nome do programa.
- Test: `src/cli.rs`, `tests/cli.rs` (novo)

**Interfaces:**
- Produces: `databasetui::cli::{Cli, parse}` (decisão 11); a feature `testing`.

- [ ] **Step 1: Testes.**
  - `cli::parses`:
    - sem argumentos → `Run`;
    - `--version`/`-V` → `Version`;
    - `--help`/`-h` → `Help`;
    - `--x` e `a` → `Err` com a mensagem.
  - `tests/cli.rs`: roda `env!("CARGO_BIN_EXE_databasetui")`:
    - com `--version`, imprime `databasetui <versão do Cargo.toml>` e sai com 0;
    - com `--help`, contém `config.toml`, sai com 0 e não cria `DATABASETUI_HOME` (aponta para uma pasta temporária inexistente e confere que continua inexistente);
    - com `--nope`, sai com 2 e escreve no stderr.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - `[[bin]] name = "databasetui"`.
  - `[features] testing = []`, com `db::testing` sob `#[cfg(any(test, feature = "testing"))]`, e `databasetui = { path = ".", features = ["testing"] }` nas dev-dependencies.
  - `[profile.release] lto = "thin"`, `codegen-units = 1`, `strip = true`.
  - `main` trata `Cli` antes de qualquer outra coisa (antes de `AppPaths::resolve`, que cria pastas). Para o `--help`, `AppPaths` ganha uma forma que só resolve os caminhos, sem criar.
  - `APPLICATION_NAME = "databasetui"`.
  - Os textos de i18n que dizem "dbtui" passam a "databasetui".
  - README (en/pt-BR), CONTRIBUTING, SECURITY e ARCHITECTURE: o binário e os comandos passam a `databasetui`, com uma nota no README sobre o nome antigo e o alias (`alias dbtui=databasetui`).
  - Não mudar o que a lista "Não mudam" do Global Constraints protege.
  - `CHANGELOG.md`: "Changed: the binary is now `databasetui`".
- [ ] **Step 4: Conferir** `cargo build --release` e `nm`/`strings` do binário sem símbolos de `db::testing` (`strings target/release/databasetui | grep -c FakeSession` dá 0). Anotar o tamanho do binário antes e depois no corpo do commit. Rodar a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat!: rename the binary to databasetui; add --version and --help`.

---

### Task 2: Tema: truecolor e 256, `dark` e `light`, `[theme]`

**Modelo:** intermediário.

**Files:**
- Modify: `src/ui/theme.rs`, `src/config/settings.rs`, `src/app/mod.rs`, `src/main.rs`, `src/i18n.rs`, `tests/common/app.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/ui/theme.rs`, `src/config/settings.rs`

**Interfaces:**
- Produces: decisão 6.

- [ ] **Step 1: Testes.**
  - `theme::detect_modes`:
    - `COLORTERM=truecolor`/`24bit` → `TrueColor`;
    - `TERM=xterm-direct` → `TrueColor`;
    - nada, ou `COLORTERM=yes` → `Indexed256`.
  - `theme::nearest_256_known_colors`: `#000000` → 16, `#ffffff` → 231, `#808080` → um cinza da escala (232–255), `#ff0000` → 196; o resultado nunca fica abaixo de 16.
  - `theme::dark_256_is_todays_palette`: `resolve(dark, Indexed256)` é igual ao `Theme::default()` de hoje, campo a campo (o teste copia os índices).
  - `theme::truecolor_palettes_are_rgb`: `dark` e `light` em `TrueColor` só têm `Color::Rgb`; em `Indexed256`, só `Color::Indexed`.
  - `theme::light_has_contrast`: no `light`, `text` contra `selection_bg` e contra `cursor_line_bg` com diferença de luminância relativa ≥ 0,4 (nas duas paletas).
  - `theme::overrides`:
    - `keyword = "#7aa2f7"` dá `Rgb` em truecolor e `Indexed(nearest)` em 256;
    - `keyword = 111` dá `Indexed(111)` nos dois;
    - `keyword = "azul"` dá aviso e o padrão;
    - `foo = "#000000"` dá aviso;
    - `name = "solarized"` dá aviso e `dark`;
    - `colors = "16"` dá aviso e `auto`.
  - `settings::theme_table`: lido com e sem `[theme]`; o resto do arquivo vale com um `[theme]` ruim.
  - `theme::no_color_outside_theme`: um teste que lê os `.rs` de `src/` e falha se `Color::` aparecer fora de `src/ui/theme.rs` (ignora `#[cfg(test)]` pelo nome de arquivo `tests.rs` e por blocos `mod tests`, ou lista exceções explícitas).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - `dark` em truecolor: os mesmos tons dos índices de hoje, mais ricos (a cor `Rgb` de cada índice como ponto de partida, ajustada à mão onde ficar apagada).
  - `light`: texto escuro, acento azul-petróleo, seleção azul-clara, linha do cursor cinza bem claro; as duas paletas.
  - Os valores de `[theme]` aceitam string (`"#rrggbb"`) ou inteiro (0–255); a leitura é tolerante (serde para `toml::Value`, validado em `resolve`).
  - O `App` recebe o tema em `App::new` (pelo `Settings`, com o `ColorMode` vindo do `main`). `TestApp` usa `Indexed256` fixo.
  - Os avisos vão para os avisos de inicialização, como os do `config.toml`.
  - README (en/pt-BR): seção "Theme" (detecção, por SSH e no tmux, `colors`, nomes das cores) e a tabela de configuração.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(ui): truecolor theme with a hand-picked 256-color fallback, light theme and [theme] overrides`.

---

### Task 3: Atalhos remapeáveis

**Modelo:** forte.

**Files:**
- Create: `src/config/keys.rs`
- Modify: `src/app/keys.rs`, `src/app/mod.rs`, `src/app/*.rs` (quem usa `keys::action_for`/`keys_label`/`status_hint`), `src/ui/modal.rs` (ajuda e paleta), `src/ui/plan_view.rs`, `src/ui/result_panel.rs`, `src/editor/vim/mod.rs`, `src/editor/vim/visual.rs`, `src/config/settings.rs`, `src/config/mod.rs`, `src/i18n.rs`, `tests/common/mod.rs`, `tests/readme_shortcuts*.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/app/keys.rs`, `src/config/keys.rs`, `tests/app_flow.rs`, `tests/vim_flow.rs`, `tests/readme_shortcuts*.rs`

**Interfaces:**
- Produces: decisões 1–5; `App::bindings(&self) -> &Bindings`.
- Consumes: os avisos de inicialização do `App::new`.

- [ ] **Step 1: Testes.**
  - `keys::chord_parse`:
    - todas as formas do design §6.6.1, com caixa misturada (`ctrl+alt+l`);
    - `Shift+Tab` → `BackTab`; `Shift+a` → `A`; `Space` → `' '`;
    - inválidas: `Ctrl+`, `Hyper+X`, `F13`, `""`, `Ctrl+Ctrl+A`;
    - `parse(label(c)) == c` para toda tecla de `DEFAULT_BINDINGS`.
  - `keys::defaults_have_no_conflict`: `Bindings::build(&KeySettings::default(), Standard)` e `(…, Vim)` não dão aviso, e `action_for` dá o mesmo que a tabela de hoje para cada caso dos testes existentes (`action_for_m1_keys`, `action_for_panel_keys`), que passam a usar `Bindings::defaults()`.
  - `keys::override_replaces_defaults`:
    - `run = "Ctrl+R"` faz `F5` não rodar mais e `Ctrl+R` rodar;
    - `run = ["F5", "Ctrl+R"]` faz os dois rodarem;
    - `run = []` deixa a ação sem tecla, e `keys_label(Run)` é `None`.
  - `keys::unknown_action_and_table_warn`: `[keys] foo = "F1"` e `[keys.nope] x = "a"` dão aviso e não mudam nada.
  - `keys::bad_chord_keeps_defaults`: `run = ["Ctrl+R", "Hyper+X"]` dá aviso e `run` fica com `F5`/`Ctrl+Enter` (entrada ignorada por inteiro).
  - `keys::conflict_with_default_keeps_defaults`: `format = "Ctrl+F"` dá aviso citando `find`, e `Ctrl+F` continua `Find` e `format` continua `Ctrl+Alt+L`/`Alt+Shift+F`. Com `find = "Ctrl+G"` junto, nenhum aviso.
  - `keys::conflict_between_user_entries`: `save = "Ctrl+G"` e `quit = "Ctrl+G"`: a segunda na ordem das ações é ignorada, com aviso.
  - `keys::text_key_in_global_is_outside_editor`: `run = "r"`: com foco no editor, `r` não é ação; em Files, é `Run`. Conflito de `r` com `[keys.files] rename` padrão é avisado.
  - `keys::panel_tables`:
    - `[keys.result] copy = "c"` faz `c` copiar e `y` não;
    - `[keys.files] filter = "f"` não muda o `/` do Databases;
    - a mesma tecla em `[keys.result]` e `[keys.output]` não é conflito.
  - `keys::shift_is_exact_for_non_chars`: `Alt+Shift+Left` não casa `Alt+Left`, `Shift+F5` não roda, e `BackTab` casa com e sem o bit `SHIFT`.
  - `keys::vim_shadow_warns`: `find = "Ctrl+R"` com `Vim` dá o aviso de sombra (e a tecla vale); com `Standard`, não; os padrões não dão aviso.
  - `keys::leader_keys`:
    - `[keys.vim] leader = ","` e `run = "x"` mudam a leader;
    - `leader = "Ctrl+A"` dá aviso;
    - `run = "e"` com `explain = "e"` dá aviso de conflito, e as duas ficam com o padrão.
  - `vim_flow::custom_leader`: com `leader = ","`, `,r` roda e o espaço no normal é só movimento (`l` do vim: o espaço anda um caractere, como no vim). A ajuda do vim mostra `,r`.
  - `app_flow::remapped_key_runs`:
    - `TestApp::with_settings` com `run = "Ctrl+R"`: `Ctrl+R` roda o statement;
    - a ajuda (`F12`) e a paleta mostram `Ctrl+R`;
    - a barra de status também;
    - a mensagem "Sem resultado" diz `Ctrl+R`.
  - `app_flow::key_warnings_at_startup`: um `[keys]` com dois problemas mostra os dois avisos nos avisos de inicialização.
  - `readme_action_names`: cada `Action` (fora as que não têm nome configurável, se houver) aparece com seu `config_name` e sua tabela na tabela "Remapping keys" dos dois READMEs, e vice-versa.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - **Tabela padrão:** `BINDINGS` vira `DEFAULT_BINDINGS` (mesmas entradas). `tests/common/mod.rs` e os `readme_shortcuts*` passam a ler `DEFAULT_BINDINGS`.
  - **`Bindings::build`:**
    1. Começa dos padrões.
    2. Para cada tabela e entrada do `KeySettings`, na ordem de `Action::ALL`, valida a entrada (ação, teclas e escopo pela decisão 3).
    3. Monta a tabela candidata com as entradas válidas substituindo as do padrão.
    4. Procura conflitos (decisão 4). Uma entrada do usuário em conflito com uma tecla padrão de outra ação é retirada (a ação volta ao padrão) e gera aviso. Entre duas do usuário, a segunda é retirada.
    5. Repete até não haver conflito: retirar uma entrada pode devolver uma tecla padrão que conflita.
    6. Gera os avisos de sombra do vim.
  - **`App`:** guarda `bindings: Bindings`, montada em `App::new` com o `Settings.keys` e o keymap; os avisos vão para os avisos de inicialização. Trocar o keymap pela paleta não refaz os avisos, mas atualiza a leader do `VimState`.
  - **Rótulos:** a ajuda (`ui::modal`, que hoje lê `BINDINGS` direto) recebe `&Bindings`. Também passam a usar a tabela efetiva:
    - a paleta;
    - `status_hint` e `connecting_hint`;
    - os textos `ResultHint`, `AlreadyExplain`, `PlanFooter` e `PlanFooterRaw` (com `{key}`);
    - as linhas `<Space>r/e/E/f` da ajuda do vim (com a leader efetiva; o espaço aparece como `<Space>`).
  - **`VimState`:** recebe `LeaderKeys` (um `set_leader_keys`), no lugar dos `' '`, `'r'`, `'e'`, `'E'`, `'f'` fixos de `vim/mod.rs` e `vim/visual.rs`.
  - **README (en/pt-BR):** seção "Remapping keys", com:
    - o formato;
    - a semântica (substitui; `[]`);
    - a notação;
    - as teclas de texto, que valem só fora do editor;
    - conflitos e avisos, e a sombra do vim;
    - o que não é remapeável (design §3);
    - a tabela de nomes por tabela.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(keys): remappable shortcuts in [keys] with conflict and vim-shadow warnings`.

---

### Task 4: Divisórias redimensionáveis e barra de abas com `‹ ›`

**Modelo:** intermediário.

**Files:**
- Modify: `src/app/layout.rs`, `src/app/keys.rs`, `src/app/mod.rs`, `src/app/draw.rs`, `src/app/persist.rs`, `src/session.rs`, `src/ui/tabs_bar.rs`, `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/app/layout.rs`, `src/ui/tabs_bar.rs`, `tests/layout_flow.rs` (novo)

**Interfaces:**
- Produces: decisão 7; `Action::{ResizeLeft, ResizeRight, ResizeUp, ResizeDown, ResetLayout}` (`Alt+Shift+←→↑↓`; `ResetLayout` só na paleta); `App::panel_sizes()`.
- Consumes: `Bindings` (Task 3).

- [ ] **Step 1: Testes.**
  - `layout::default_sizes_match_today`: com `PanelSizes::default()`, `compute` dá os mesmos `Rects` de hoje em 80×24, 120×40 e 200×60 (cópia dos números atuais antes de mudar).
  - `layout::sizes_are_clamped`:
    - `left_pct` 0 e 100, `files_pct` 0 e 100 e `bottom_pct` 0 e 100 respeitam os mínimos do Global Constraints em 80×24;
    - o tamanho guardado não muda.
  - `layout::dividers_rects`: a borda esquerda é uma coluna; a de Files, uma linha; a de baixo, a linha do título da área inferior. Painel oculto ou tela cheia → `None`.
  - `layout::nudge_steps`: `nudge(Left, +2)` em 120 colunas aumenta a coluna em 2 células desenhadas; o limite para.
  - `layout_flow::resize_keys_by_focus`:
    - foco no editor: `Alt+Shift+↓` aumenta o editor; `Alt+Shift+→`, a coluna;
    - foco em Files: `Alt+Shift+↓` aumenta Files;
    - foco em Databases: `↑` diminui Files;
    - foco embaixo: `↑` aumenta a área inferior;
    - `Alt+←` continua mudando o foco;
    - com a coluna oculta, `Alt+Shift+←` não faz nada.
  - `layout_flow::reset_layout`: pela paleta, volta aos padrões.
  - `layout_flow::sizes_survive_restart`: redimensionar, `restart`, mesmos tamanhos; um `session.toml` antigo sem `sizes` abre com os padrões.
  - `tabs_bar::overflow_markers`: com abas demais, `‹` aparece quando há abas escondidas à esquerda e `›` à direita, e a ativa fica visível (o teste atual `active_tab_stays_visible_when_overflowing` continua).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - `compute` passa a receber `&PanelSizes`. Todos os chamadores passam `&self.sizes`; os testes de snapshot existentes não mudam.
  - Na barra de abas, as setas ocupam uma célula de cada lado só quando há overflow, e a área clicável de cada aba fica guardada para a Task 5 (`TabsBar` devolve ou registra os retângulos: preparar um método `layout(&self, area) -> TabsLayout { tabs: Vec<(usize, Rect)>, prev: Option<Rect>, next: Option<Rect> }` usado pelo desenho e, depois, pelo mapa de alvos).
  - README (en/pt-BR): as teclas novas nas tabelas de atalhos e na de nomes, e uma linha sobre redimensionar na seção do layout.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(layout): resizable panel dividers saved in the session; tab overflow markers`.

---

### Task 5: Mouse: captura, mapa de alvos, painéis, abas, divisórias e modais

**Modelo:** intermediário.

**Files:**
- Create: `src/ui/hit.rs`, `src/app/mouse.rs`, `tests/mouse_flow.rs`
- Modify:
  - `src/main.rs`, `src/config/settings.rs`, `src/app/mod.rs`, `src/app/draw.rs`;
  - `src/ui/{tabs_bar,result_panel,files_panel,db_tree,output_panel,plan_view,modal}.rs`;
  - `src/ui/mod.rs`, `src/lib.rs`;
  - `tests/common/app.rs` (helpers de mouse);
  - `README.md`, `docs/README.pt-BR.md`.
- Test: `src/ui/hit.rs`, `tests/mouse_flow.rs`

**Interfaces:**
- Produces: decisões 8–10 (sem o editor, que é a Task 6; nesta task um clique no editor só foca e a roda rola a vista); `TestApp::click(x, y)`, `double_click`, `drag(from, to)`, `wheel(x, y, up: bool)`, `mouse(MouseEvent)`.
- Consumes: `PanelSizes`/`Dividers` e `TabsLayout` (Task 4).

- [ ] **Step 1: Testes** (cada um desenha com `screen_sized` antes, para preencher o mapa).
  - `hit::innermost_wins`: um retângulo empurrado depois, dentro de outro, vence; um ponto fora de todos dá `None`.
  - `mouse_flow::click_focuses_panel`: clicar no Databases foca o Databases; clicar no editor foca o editor.
  - `mouse_flow::wheel_scrolls_panel_under_pointer`: com o foco no editor, a roda sobre o Output rola o Output e o foco não muda.
  - `mouse_flow::tabs`:
    - clicar na segunda aba ativa;
    - o botão do meio numa aba sem alterações fecha;
    - o botão do meio numa aba alterada abre a confirmação de sempre;
    - clicar em `›` ativa a próxima escondida.
  - `mouse_flow::bottom_and_result_tabs`: clicar em `Output` troca a área inferior; clicar na segunda aba de resultado a mostra.
  - `mouse_flow::trees`:
    - Files: clique seleciona, clique no `▸` abre a pasta, duplo clique abre o arquivo numa aba;
    - Databases: duplo clique expande.
  - `mouse_flow::grid`:
    - clique seleciona a célula;
    - `Shift`+clique estende;
    - arrastar seleciona o intervalo (o `y` copia o intervalo);
    - duplo clique abre o valor;
    - `Shift`+roda anda nas colunas.
  - `mouse_flow::output_and_plan`:
    - Output: duplo clique numa entrada de erro leva o cursor ao erro;
    - Plan: clique no marcador recolhe, e a roda rola o texto bruto.
  - `mouse_flow::dividers`:
    - arrastar a borda esquerda de x=26 para x=40 deixa a coluna com a largura do ponteiro;
    - arrastar a borda de baixo muda a altura;
    - duplo clique na borda volta ao padrão.
  - `mouse_flow::modal`:
    - com a paleta aberta, a roda rola a lista;
    - o clique escolhe um item sem confirmar;
    - o duplo clique confirma;
    - clicar fora não fecha nem faz nada embaixo.
  - `mouse_flow::disabled`: com `mouse = false`, nenhum evento muda nada.
  - `mouse_flow::moved_is_ignored`: um `MouseEventKind::Moved` não muda o estado.
  - Um teste de `main` não é possível; a Task 13 confere a captura no tmux. Nesta task, um teste de unidade dos comandos `EnableMouse`/`DisableMouse` confere as sequências escritas (decisão 10).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - O `draw` limpa o mapa e cada widget registra seus alvos na ordem em que desenha (painéis, depois o conteúdo, depois o modal).
  - O retângulo de um painel inteiro é `Panel(Focus)`; os itens vêm depois, para vencer.
  - O `App::on_input` trata `Event::Mouse`. Com modal aberto, só os alvos `ModalItem`/`Modal` valem.
  - Duplo clique, arraste e soltar seguem a decisão 9. Cada ação chama as mesmas funções das teclas: foco, `files_action`, `tree_action`, seleção da grade, `ViewCell`, `OutputGoToError`, `PlanToggle`, troca de abas e `CloseTab`.
  - O botão do meio só fecha aba. `Moved` volta sem redesenhar: o `run` de `main` só redesenha quando um evento mudou algo, ou passa a ignorar `Moved` antes do `handle`.
  - `Settings.mouse` (padrão `true`); `main` liga a captura depois da tela alternativa quando `mouse` é `true`.
  - README (en/pt-BR): seção "Mouse":
    - a tabela do design §6.5 sem o editor;
    - como selecionar texto com o terminal (`Shift`+arrastar; `Option` no macOS);
    - tmux com `set -g mouse on`;
    - `mouse = false`.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(mouse): click, wheel and drag in panels, tabs, dividers and dialogs`.

---

### Task 6: Mouse no editor (padrão e vim)

**Modelo:** forte.

**Files:**
- Create: `src/editor/mouse.rs`
- Modify: `src/editor/mod.rs`, `src/editor/view.rs` (geometria), `src/editor/vim/mod.rs`, `src/editor/vim/visual.rs`, `src/app/mouse.rs`, `src/app/mod.rs`, `src/app/draw.rs`, `src/app/completion/*` (fechar a lista no clique), `README.md`, `docs/README.pt-BR.md`
- Test: `src/editor/mouse.rs`, `src/editor/vim/tests.rs`, `tests/mouse_flow.rs`

**Interfaces:**
- Produces: decisão 9 (`editor::mouse::{click, drag, word, line}` e `VimState::mouse_*`); `EditorGeometry::pos_at(x, y, &Buffer) -> Pos` (com tab, caractere largo, rolagem e calha).
- Consumes: `HitMap`/`MouseState` (Task 5).

- [ ] **Step 1: Testes.**
  - `view::pos_at`:
    - clique depois do fim da linha vai para o fim;
    - clique na segunda metade de um caractere largo vai para ele;
    - dentro de um tab vai para o tab;
    - com rolagem horizontal e vertical;
    - na calha de números vai para a coluna 0.
  - `editor::mouse::standard`:
    - clique move e desfaz a seleção;
    - `Shift`+clique estende;
    - arrastar seleciona;
    - duplo clique seleciona a palavra (as regras de `Ctrl+←/→`);
    - triplo clique seleciona a linha;
    - arrastar acima da área rola uma linha por evento.
  - `vim::mouse_modes` (tabela "estado + evento → estado"):
    - normal + clique além do fim → último caractere;
    - insert + clique → insert, cursor movido;
    - visual + clique → normal;
    - normal + arrastar → visual por caractere do ponto do clique ao ponteiro;
    - insert + arrastar → visual (o texto inserido antes fica, e o `.` é a inserção);
    - duplo → visual da palavra;
    - triplo → visual-line;
    - `3` e `d` pendentes + clique → cancelados;
    - `.` depois de um clique repete a última edição;
    - `u` não desfaz cliques;
    - `gv` depois de uma seleção pelo mouse reseleciona.
  - `mouse_flow::vim_modes`: os mesmos casos pelo app, com o modo na barra de status.
  - `mouse_flow::wheel_moves_cursor_only_when_needed`: rolar 3 linhas com o cursor no meio não o move; com o cursor no topo, ele desce para a primeira linha visível; vale nos dois esquemas.
  - `mouse_flow::click_closes_completion_and_ends_snippet`: a lista do autocomplete fecha; um clique fora do placeholder encerra a sessão de snippet, e dentro dele, não.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - **Geometria:** vem do `EditorViewState` do último quadro (rolagem e calha).
  - **Esquema padrão:** usa `Buffer::move_cursor_to(p, extend)`, que já existe, e as funções de palavra do buffer.
  - **Vim:** o clique é um movimento sem contagem, que zera o estado pendente como `Esc` faria (sem sair do insert). O arraste entra em `Mode::Visual` com âncora no ponto do clique e grava a seleção para o `gv`. Nada disso vai para o registro do `.` nem para o desfazer.
  - **Insert:** sair do insert pelo arraste fecha o grupo de desfazer e o `.` como o `Esc`.
  - **Rolagem:** muda `scroll` da vista e depois prende o cursor nas linhas visíveis (`mouse_scroll_clamp` no vim, para respeitar o modo).
  - **README (en/pt-BR):** "Mouse in the editor", com os dois esquemas.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(mouse): click, drag, word and line selection in the editor; Neovim-style in vim mode`.

---

### Task 7: Unicode no desenho do editor

**Modelo:** intermediário.

**Files:**
- Modify: `src/editor/view.rs`, `src/editor/buffer.rs` (se `display_col`/`cell_width_at` precisarem), `README.md`, `docs/README.pt-BR.md`
- Test: `src/editor/view.rs` (snapshots)

**Interfaces:**
- Produces: design §6.10; `pub fn is_invisible_format(c: char) -> bool` em `editor::view` (ou `editor::chars`).

- [ ] **Step 1: Testes.**
  - snapshot de `e\u{301}` e `a\u{308}`: a letra com o acento numa célula;
  - o cursor depois da letra, e sobre o acento, desenhado na célula da letra;
  - snapshot com `U+202E` e `U+200B`: um `·` numa célula, e o resto da linha na ordem lógica;
  - snapshot com tab, caractere largo e rolagem horizontal juntos (a pendência do M2);
  - a seleção e o destaque de busca cobrem a célula com o acento;
  - copiar uma seleção com `U+202E` copia o caractere real;
  - `display_col` com marcas combinantes conta zero.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** No desenho da linha, um caractere de largura 0 que não é invisível é anexado ao símbolo da célula anterior (`Cell::append_symbol` ou montagem do `String` da célula). Um invisível de formatação vira `·` com o estilo `dim`, com largura 1 no desenho e no cálculo de coluna da vista. A vista e o `pos_at` (Task 6) usam a mesma função de largura.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo. README: a limitação do cursor por caractere e dos emojis com ZWJ.
- [ ] **Step 5: Commit e push** `fix(editor): draw combining marks with their letter and invisible format characters as a visible mark`.

---

### Task 8: Formatador e autocomplete: frases, `KEY`, `;;` e palavras não reservadas

**Modelo:** forte.

**Files:**
- Modify: `src/format/mod.rs`, `src/format/structure.rs`, `src/sql/complete/context/mod.rs` (e onde o analisador decide se um token é nome), `src/sql/lexer.rs` (só se a lista de reservadas morar lá), `README.md`, `docs/README.pt-BR.md`
- Test: `src/format/mod.rs` (tabela), `src/sql/complete/context/tests.rs`, `tests/format_flow.rs`, `tests/completion_flow.rs`

**Interfaces:**
- Produces:
  - `sql::keywords::is_reserved(word: &str) -> bool`, uma lista conservadora de palavras que abrem ou ligam cláusulas:
    - `SELECT FROM WHERE GROUP ORDER BY HAVING LIMIT OFFSET`;
    - `JOIN INNER LEFT RIGHT FULL CROSS NATURAL ON USING`;
    - `UNION INTERSECT EXCEPT INSERT UPDATE DELETE INTO VALUES SET RETURNING`;
    - `AS AND OR NOT NULL IS IN LIKE BETWEEN EXISTS`;
    - `CASE WHEN THEN ELSE END WITH DISTINCT ALL`;
    - `CREATE ALTER DROP TABLE`;
    - mais o que os testes do analisador exigirem;
  - as frases do formatador.

- [ ] **Step 1: Testes.**
  - `format::phrase_keyword_case` (com `upper`, `lower` e `preserve`):
    - `timestamp with time zone` → `timestamp WITH TIME ZONE`;
    - `timestamptz at time zone 'UTC'` → `AT TIME ZONE`;
    - `without time zone`;
    - `lock in share mode` → `LOCK IN SHARE MODE`;
    - `rows between unbounded preceding and current row` → `CURRENT ROW` (e o resto da frase);
    - `nulls first`/`nulls last`;
    - `is distinct from`;
    - `true`/`false` em expressão.
  - `format::phrase_words_as_names_keep_case`:
    - `select time, mode, lock, row from t`;
    - `create table t (time int, mode text, key int)`;
    - `kv (key, value)` no SQLite;
    - `t.zone`;

    todos sem mudar a caixa dos nomes.
  - `format::stray_semicolon`: `select 1;;` → `SELECT 1;;` (idempotente), e a verificação aceita.
  - `format::corpus_property` e `format::tricky_inputs_pass_guard_or_stay` continuam passando.
  - `context::keyword_named_columns_derive`: em `with c as (select next, skip, first, key, rows, zone, current from t) select c.| from c`, a lista traz as 7 colunas. Idem para uma subquery com alias e para `select x as next from t`.
  - `context::reserved_still_breaks`: `select from from t` continua sem derivar (`from` é reservada).
  - `completion_flow::keyword_named_column_in_cte`: o mesmo pelo app, com o driver falso.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - **Frases:** reconhecidas na passagem de caixa do formatador, pela sequência de tokens (palavras e palavras-chave, sem diferença de caixa), fora de posição de nome. Uma palavra que não é palavra-chave do lexer muda de caixa só dentro de uma frase.
  - **Verificação:** compara palavras sem caixa (palavras-chave e as palavras de frase), e um teste confere que ela continua recusando mudança de caixa de um nome fora de frase.
  - **`KEY`:** em posição de nome de coluna (lista de colunas de `CREATE TABLE`, de um `INSERT` e de um CTE), fica com a caixa original.
  - **`;;`:** a impressão não põe espaço entre `;` seguidos.
  - **Analisador:** onde ele hoje marca `Broken` ao ver uma palavra-chave em posição de nome, passa a aceitar uma palavra-chave não reservada.
  - **README:** tirar da lista de limitações a frase do `timestamp WITH time ZONE` (agora `TIME ZONE` muda junto), mantendo a regra de que nomes fora de frases não mudam.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo. Rodar `format_bench` em release (`--ignored`) e anotar no commit.
- [ ] **Step 5: Commit e push** `fix(format,complete): keyword phrases change case together; keyword-named columns keep deriving`.

---

### Task 9: EXPLAIN: título do ANALYZE, `RerunAbortsTx` e texto bruto

**Modelo:** forte.

**Files:**
- Modify: `src/app/exec.rs`, `src/app/plan.rs`, `src/app/tabs.rs` (tipo da execução em andamento), `src/ui/plan_view.rs`, `src/result.rs` (se o `PlanTab` guardar se o statement escreve), `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`
- Test: `src/ui/plan_view.rs`, `tests/plan_flow.rs`, `tests/vim_flow.rs`, `tests/net_pg.rs`

**Interfaces:**
- Produces: `PlanTab.writes: bool` (ou equivalente decidido pelo `classify` do statement explicado, no app); `EditorTab` sabe o `RunKind` da execução em andamento.

- [ ] **Step 1: Testes.**
  - `plan_view::analyze_title_by_write`: ANALYZE de leitura → título `ANALYZE`; de escrita → `ANALYZE desfeito`; estimado → `estimado`. Os snapshots existentes do ANALYZE são atualizados conforme o caso.
  - `plan_flow::rerun_during_explain_in_open_tx_skips_warning` (driver falso):
    - numa aba com `TX` aberta e um EXPLAIN em andamento, `F5` não abre o `Confirm` de `RerunAbortsTx` e substitui a execução;
    - com uma query em andamento, continua perguntando.
  - `net_pg::rerun_cancels_explain_keeps_tx` (Docker): `BEGIN`, um `insert`, um `Alt+E` de `select pg_sleep(5)` em andamento e um novo run cancelam o EXPLAIN; o `insert` continua na transação (`select count(*)` vê a linha) e o estado não é `Failed`. Pode ser um teste de worker com a sessão real, se o app não for alcançável dali.
  - `plan_view::raw_hscroll_clamp`: no texto bruto, a rolagem horizontal para em `max_len - largura` (não em `max_len - 1`).
  - `plan_flow::raw_h_and_l`: no vim, `h`/`l` rolam o texto bruto de ponta a ponta.
  - `vim_flow::leader_explain_analyze_write_confirms`: `<Space>E` num `update` abre o `ConfirmAnalyze`, e `y` roda.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - **Título:** o app sabe se o statement escreve (`classify` ≠ `Select`, ou CTE que modifica, a mesma regra do `ask_analyze`) ao criar a aba Plan, e o título usa isso.
  - **`RerunAbortsTx`:** a condição em `exec.rs` ganha "e a execução em andamento não é um EXPLAIN". Todo EXPLAIN dos drivers de rede é envolvido (design §6.9). O SQLite já não chega ali (a condição exclui só MySQL/MariaDB; conferir o SQLite: um EXPLAIN QUERY PLAN cancelado não escreve, então também pode pular).
  - **`scroll_raw`:** usa a largura do painel.
- [ ] **Step 4: Rodar** a lista do Global Constraints e o `it.sh` → limpo.
- [ ] **Step 5: Commit e push** `fix(plan): title read-only ANALYZE plainly; rerunning during an EXPLAIN keeps the transaction without asking`.

---

### Task 10: Pendências pequenas: `F12 / ?`, formatar fora do editor, renomear só a caixa

**Modelo:** intermediário.

**Files:**
- Modify: `src/ui/modal.rs` (ajuda), `src/app/keys.rs`, `src/app/format.rs`, `src/workspace.rs`, `src/i18n.rs`, `README.md`, `docs/README.pt-BR.md`, `tests/readme_shortcuts*.rs` (se o rótulo mudar)
- Test: `src/workspace.rs`, `tests/format_flow.rs`, `src/ui/modal.rs`

- [ ] **Step 1: Testes.**
  - A ajuda mostra, numa linha só para `help`: `F12 / ?`, com a nota de que o `?` vale fora do editor. A regra é geral: a ajuda marca toda tecla de texto do escopo `OutsideEditor` com essa nota, o que cobre as teclas do usuário (Task 3).
  - `format_flow::format_from_files_panel_names_tab`: com o foco em Files, `Ctrl+Alt+L` formata a aba ativa e a barra de status diz `formatado: <título da aba>`.
  - `workspace::case_only_rename`: renomear `a.sql` para `A.sql` funciona.
    - Em Linux, usa um diretório normal.
    - O caminho de sistema sem distinção de caixa é testado com uma função que recebe o "mesmo arquivo?" como parâmetro: o teste simula que `A.sql` já "existe" porque é o mesmo inode, e o rename passa por um nome temporário.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
  - **Renomear:** quando o destino existe e é o mesmo arquivo da origem (mesmo `dev`/`ino`, ou a mesma forma canônica sem diferença de caixa), renomeia para `<nome>.dbtui-rename-<pid>` e depois para o destino. Uma falha no segundo passo tenta voltar ao nome original e informa o erro.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `fix: note editor caveat of ?, name the formatted tab, case-only renames on macOS`.

---

### Task 11: Inicialização < 200 ms

**Modelo:** forte.

**Files:**
- Create: `tests/startup_bench.rs`, `tests/common/heavy_home.rs` (gerador do perfil pesado)
- Modify: `src/main.rs`, `Cargo.toml` (dev: `libc`), e o que a medida apontar (`src/app/mod.rs`, `src/app/persist.rs`, `src/session.rs`, `src/workspace.rs`, `src/ui/files_panel.rs`…), `CONTRIBUTING.md`, `README.md`, `docs/README.pt-BR.md`
- Test: `tests/startup_bench.rs`

**Interfaces:**
- Produces: `heavy_home::build(dir: &Path)`; os testes `#[ignore]` abaixo.

- [ ] **Step 1: Gerador do perfil pesado** (design §6.7), escrevendo os arquivos nos formatos reais:
  - o `session.toml`, montado com os tipos de `databasetui::session` e serializado com eles;
  - o `history.sqlite`, pelo módulo de histórico ou pelo schema dele com `sqlx`;
  - o `connections.toml` com 200 conexões SQLite apontando para arquivos inexistentes, porque nada conecta no início;
  - o workspace e o `snippets.toml`;
  - um `config.toml` com 50 atalhos válidos e um `[theme]` com cores.
- [ ] **Step 2: Testes** (`#[cfg(unix)]`, `#[ignore]`, release):
  - `first_frame_under_budget`:
    - roda `target/release/databasetui` 10 vezes num pty (`libc::openpty` + `std::process::Command` com o escravo como stdin/stdout/stderr), com `TERM=xterm-256color`, tamanho 120×40 e `DATABASETUI_HOME` no perfil pesado;
    - lê a saída e responde `\x1b[c` com `\x1b[?62;22c` e `\x1b[6n` com `\x1b[1;1R` (para medir mesmo se a consulta voltar);
    - marca o primeiro quadro quando aparecer o texto da barra de status (`F12`) e o nome da aba ativa;
    - manda `Ctrl+Q` (com `Esc`/confirmações se aparecerem);
    - imprime mínimo, mediana e máximo; a mediana precisa ficar abaixo de 200 ms;
    - uma variante com a pasta vazia é impressa para comparação.
  - `silent_terminal_still_opens`: o mesmo, sem responder a nenhuma consulta. O app desenha o primeiro quadro em até 2,5 s (o tempo de espera do crossterm) e não morre.
  - Um teste de unidade (não `#[ignore]`) de que a preparação do terminal não escreve `\x1b[6n`. Por exemplo, extrair de `setup_terminal` a lista de comandos para uma função testável sobre um `Vec<u8>`.
- [ ] **Step 3: Medir.**
  - Com marcas de tempo temporárias (`eprintln!` com `Instant`, num arquivo; não commitadas), medir cada fase de `main` e `App::new` no perfil pesado: settings, runtime, `Secrets`, `Tunnels`, conexões, `FileConnections`, workspace, histórico, sessão, snippets, `Bindings`, tema, terminal e o primeiro `draw` (inclusive o `TokenCache` da aba ativa).
  - Anotar a tabela no corpo do commit.
- [ ] **Step 4: Corrigir.**
  - Trocar `terminal.clear()` por limpar sem consultar o cursor (`execute!(out, Clear(ClearType::All))` antes de criar o `Terminal`, ou `terminal.clear()` substituído por algo que não pergunte a posição).
  - Tudo o que passar de 1 ms no perfil pesado vai para depois do primeiro quadro ou para uma thread, sem mudar o comportamento:
    - abas não ativas restauradas sem tokenizar;
    - a lista do workspace sob demanda, se for o caso.
  - Se a consulta do teclado bloquear um terminal que não responde por mais de 2,5 s, documentar e limitar.
- [ ] **Step 5: Rodar** os dois testes `--ignored` em release e a lista do Global Constraints → limpo. CONTRIBUTING: como rodar o `startup_bench`. README: a nota de que, por SSH, a primeira tela espera uma ida e volta ao terminal.
- [ ] **Step 6: Commit e push** `perf(startup): first frame without a cursor-position query; heavy-profile startup benchmark`.

---

### Task 12: Release: workflow, `install.sh`, testes e `RELEASING.md`

**Modelo:** forte.

**Files:**
- Create: `.github/workflows/release.yml`, `install.sh`, `scripts/test-install.sh`, `docs/RELEASING.md`
- Modify: `.github/workflows/ci.yml`, `Cargo.toml` (`mimalloc` no musl), `src/main.rs` (alocador global no musl), `README.md`, `docs/README.pt-BR.md`, `SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `deny.toml` (se o `mimalloc` precisar de licença listada)

**Interfaces:**
- Produces: design §6.8.

- [ ] **Step 1: `install.sh`.**
  - POSIX `sh` com `set -eu`.
  - Opções: `--version vX.Y.Z`, `--to DIR`, `--help`; variáveis `DATABASETUI_INSTALL_DIR` e `DATABASETUI_INSTALL_BASE_URL`.
  - O padrão da base é `https://github.com/brabao/DatabaseTUI/releases/latest/download`, ou `…/releases/download/<versão>` com `--version`.
  - Detecta a plataforma, baixa o tar.gz e o `SHA256SUMS` (`curl -fsSL --proto '=https' --tlsv1.2`; só `curl`: o `wget --https-only` não impede um redirecionamento de HTTPS para HTTP) e confere o hash da linha do arquivo.
  - Extrai num `mktemp -d` com `trap` de limpeza e instala com `install -m 755` (ou `cp` + `chmod`).
  - Mensagens curtas.
  - A base `file://` é aceita só quando vem de `DATABASETUI_INSTALL_BASE_URL`, para os testes.
- [ ] **Step 2: `scripts/test-install.sh`:**
  - um release falso numa pasta temporária: um "binário" shell que imprime `databasetui 9.9.9`, empacotado como os artefatos reais para a plataforma da máquina, mais o `SHA256SUMS`;
  - casos:
    - instala e roda;
    - checksum errado falha sem deixar arquivo;
    - plataforma desconhecida (`uname` falso no `PATH`) falha;
    - `--to` com espaço;
    - pasta sem permissão de escrita falha com a dica.
  - Rodar localmente e com `shellcheck install.sh scripts/*.sh`.
- [ ] **Step 3: `mimalloc` no musl.**
  - `[target.'cfg(target_env = "musl")'.dependencies] mimalloc = { version = "…", default-features = false }` e `#[global_allocator]` em `main.rs` sob o mesmo `cfg`.
  - Compilar localmente `--target x86_64-unknown-linux-musl` (instalar `musl-tools` com apt e `rustup target add` se faltarem) e conferir que o binário é estático (`file`, `ldd`).
  - Rodar `format_bench` e `editor_bench` no alvo musl com e sem o `mimalloc` e anotar os números no commit. Se o ganho for menor que 10%, retirar o `mimalloc` e registrar a decisão.
  - `cargo deny check` limpo.
- [ ] **Step 4: `release.yml`.**
  - **Disparos:**
    - `push: tags: ['v*']`;
    - `workflow_dispatch`;
    - `pull_request` com `paths` nos arquivos de release (`release.yml`, `install.sh`, `scripts/test-install.sh`, `Cargo.toml`).
  - **Jobs:**
    1. `check-version`: no push de tag, a tag é `v` + a versão do `Cargo.toml`.
    2. `build` (matriz do design §6.8):
       - `cargo build --release --locked --target …`;
       - smoke test de `--version`;
       - no Linux, conferir que é estático;
       - empacotar.
    3. `checksums`: junta os artefatos, gera o `SHA256SUMS` e anexa o `install.sh`.
    4. `attest`: `actions/attest-build-provenance` dos tar.gz, com `id-token: write` e `attestations: write`; só fora de PR.
    5. `release`: só no push de tag, com `contents: write`. Cria o release **rascunho** com os artefatos e as notas da seção da versão no `CHANGELOG.md`, extraídas por um passo de shell testado no dry-run.
  - `permissions: contents: read` no topo.
  - Ações fixadas em versões maiores, como o `ci.yml`.
  - No dry-run, os artefatos ficam como `actions/upload-artifact`.
  - `ci.yml` ganha o job `install-script`: `shellcheck` e `scripts/test-install.sh` em `ubuntu-latest` e `macos-latest`.
- [ ] **Step 5: `docs/RELEASING.md`.**
  - O roteiro:
    1. a versão no `Cargo.toml`;
    2. `CHANGELOG.md` com `[x.y.z] - data`;
    3. PR e merge;
    4. `git tag vX.Y.Z && git push origin vX.Y.Z`;
    5. conferir o rascunho e os artefatos;
    6. publicar.
  - Como rodar o dry-run (`workflow_dispatch`) e como testar o instalador.
  - Os canais futuros (pendências).
  - README (en/pt-BR): "Install", no topo de "Usage":
    - `curl … | sh`, as opções e onde instala;
    - verificar com `gh attestation verify`;
    - `cargo install --locked --git https://github.com/brabao/DatabaseTUI`;
    - desinstalar.
  - SECURITY: como verificar um binário.
- [ ] **Step 6: Rodar** a lista do Global Constraints, `shellcheck` e `scripts/test-install.sh` → limpo. O dry-run do `release.yml` roda no PR da Task 13 (registrar o resultado ali).
- [ ] **Step 7: Commit e push** `ci(release): static Linux and macOS builds, checksums, provenance and a curl | sh installer`.

---

### Task 13: Verificação manual, documentação e pendências

**Modelo:** intermediário.

**Files:**
- Modify:
  - `README.md`, `docs/README.pt-BR.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md`, `CONTRIBUTING.md`;
  - `docs/superpowers/plans/2026-11-28-roadmap.md`;
  - `docs/superpowers/plans/2026-11-28-m1-followups.md`, `2026-11-29-m2-followups.md`, `2026-12-01-m4-followups.md`, `2026-12-03-m7-followups.md`;
  - `docs/superpowers/specs/2026-12-04-m8-polimento-design.md` (status e §10).
- Create: `docs/superpowers/plans/2026-12-04-m8-followups.md`

- [ ] **Step 1: Verificação manual** com o binário de release no tmux (como no M7), com `DATABASETUI_HOME` temporário:
  - abrir com o perfil pesado e conferir a primeira tela;
  - `--version`/`--help`;
  - `colors = "256"` e `"truecolor"`, `name = "light"`, uma cor própria e um `[theme]` ruim (aviso);
  - `[keys]` com remapeamentos, um conflito, uma tecla de texto e a leader `,` no vim;
  - `Alt+Shift+←→↑↓` nos quatro focos e o reinício com os tamanhos;
  - formatar `timestamp with time zone`;
  - autocomplete numa CTE com coluna `next`;
  - `Alt+E` de leitura (título) e o rerun durante o EXPLAIN numa transação aberta do PostgreSQL (Docker);
  - Unicode (colar `e\u{301}` e `U+202E`).

  O mouse no tmux: tentar com `set -g mouse on` e `tmux send-keys -M` / sequências SGR escritas no pane; registrar o que não deu para testar (o tmux não envia algumas combinações nem eventos de mouse como um terminal real). Rodar os benches `--ignored` (`startup_bench`, `editor_bench`, `format_bench`) em release e anotar.
- [ ] **Step 2: Documentação.**
  - README (en/pt-BR):
    - status do marco ("M8 (done)") e "Available now";
    - roadmap e o caminho dos arquivos no macOS (`~/Library/Application Support/databasetui`);
    - limitações novas, revisadas;
    - conferir que cada task deixou a sua seção.
  - `docs/ARCHITECTURE.md`: `Bindings`, `HitMap`/`app::mouse`, tema e modo de cor, `PanelSizes`, caminho de inicialização, feature `testing` e release.
  - `CHANGELOG.md`: o M8 completo em `[Unreleased]` (o cabeçalho de versão entra no PR de release, com o usuário).
- [ ] **Step 3: Pendências.**
  - Marcar como resolvidos nos arquivos de follow-ups os itens do design §7, com uma frase de como.
  - A linha das linhas fracionárias do MySQL fecha como decisão.
  - Criar `2026-12-04-m8-followups.md` com:
    - os minors adiados das revisões das Tasks 1–12 (vindos do ledger e dos corpos dos commits);
    - o que a verificação manual não cobriu;
    - os canais de distribuição futuros: crates.io, Homebrew tap, AUR `databasetui-bin`, `.deb`/`.rpm` e repositórios apt/COPR, com o que cada um exige (conta, token ou chave).
  - Roteiro: M8 ✔. Design: status "implementado" e §10 com as emendas.
- [ ] **Step 4: Rodar** a lista do Global Constraints, mais `cargo +stable clippy --all-targets -- -D warnings` → limpo.
- [ ] **Step 5: Commit e push** `docs: M8 usage, architecture and follow-ups`.

Depois desta task: revisão final da branch (modelo forte, focada nas costuras entre tasks: `Bindings` × ajuda/mouse/leader, `HitMap` × layout/tamanhos/Unicode, tema × `TestApp`, inicialização × tudo o que entrou no `App::new`, nome do binário × release/instalador), uma rodada de correção, PR para a `main` (`.github/pull_request_template.md`), CI verde (inclusive o dry-run do `release.yml`) e merge com rebase. Tag e release só com o usuário.
