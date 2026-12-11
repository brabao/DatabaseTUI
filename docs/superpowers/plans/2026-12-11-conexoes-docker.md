# Conexões Docker — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** escolher um container MySQL/MariaDB/Postgres no formulário de
conexão, guardar o vínculo e reler a porta publicada a cada conexão; ícones
dos bancos e do Docker no formulário, árvore, F6 e cabeçalho.

**Architecture:** módulo novo `src/docker/` (modelo do `docker inspect`,
detecção, execução do comando com tempo limite, descoberta e resolução),
consumido por `db::connect_with` (resolução única para TUI/CLI/MCP) e pelo
formulário (descoberta em segundo plano no `App`, como a prévia SSH).

**Tech Stack:** Rust, tokio::process, serde_json, ratatui, insta.

**Spec:** `docs/superpowers/specs/2026-12-11-conexoes-docker-design.md`

## Global Constraints

- Sem dependências novas; o Docker é falado só pelo comando (`docker`, ou
  `DATABASETUI_DOCKER`).
- Tempo limite de 3 s para a descoberta e para a resolução.
- Toda mensagem nova em `src/i18n.rs` em En e PtBr.
- Arquivos `connections.toml` antigos carregam sem mudança; `docker` só é
  escrito quando existe.
- Nunca ler senha do container ao conectar; nunca mudar estado do Docker.
- Ícone Docker: emoji `🐳`, nerd `\u{f0868}`; manual: `✎`, nerd `\u{f03eb}`;
  conjunto `none` sem ícone de árvore.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` e `cargo test`
  limpos a cada commit.

## Review Focus

1. Docker instalado mas daemon parado (Docker Desktop fechado): formulário
   abre normal, sem linha Origem, sem travar — teste de descoberta com
   executor que falha/expira (Task 2).
2. `docker compose down` + `up` com porta sorteada nova: a reconexão usa a
   porta nova — teste de resolução com dois inspects diferentes (Task 2) e
   integração (Task 8).
3. Imagem não oficial (`bitnami/postgresql`, `postgis/postgis`) e
   variáveis `*_FILE`: engine detectado, senha não inventada (Task 2).
4. Publicação só em IPv6 (`::`) ou em IP específico: host certo (Task 2).
5. Editar conexão com vínculo numa máquina sem Docker: linha Origem
   aparece e "manual" remove o vínculo (Task 5).

---

### Task 1: `[connection.docker]` no arquivo

**Files:**
- Modify: `src/config/connections.rs` (+ todos os `ConnectionParams::Network { .. }` que listam campos; o compilador aponta)
- Test: `src/config/connections.rs` (módulo de testes)

**Interfaces:**
- Produces:
  - `pub struct DockerLink { pub target: DockerTarget, pub container_port: Option<u16> }` (serde: `target` flatten; `container_port` omitido quando `None`)
  - `#[serde(untagged)] pub enum DockerTarget { Compose { project: String, service: String }, Container { container: String } }`
  - campo `docker: Option<DockerLink>` em `ConnectionParams::Network` (`#[serde(default, skip_serializing_if = "Option::is_none")]`)
  - `impl DockerLink { pub fn label(&self) -> String /* "proj · svc" | nome */; pub fn cli_text(&self) -> String /* "proj/svc" | nome */; pub fn port_in(&self, kind: DriverKind) -> u16 /* container_port ou 5432/3306 */ }`
  - `impl ConnectionConfig { pub fn docker(&self) -> Option<&DockerLink> }` (None também quando há `ssh`)

- [ ] **Step 1: testes** `docker_compose_round_trips`, `docker_container_round_trips` (salvar/carregar `ConnectionStore` e comparar; o toml gerado contém `[connection.docker]` e `project = "meuprojeto"`), `old_files_have_no_docker` (toml sem a tabela → `docker() == None`, e salvar não escreve `docker`), `ssh_wins_over_docker` (`docker()` é `None` com `ssh`), `label_and_port` (`label()` = `"meuprojeto · db"`, `cli_text()` = `"meuprojeto/db"`, `port_in(Mysql)` = 3306 sem `container_port`).
- [ ] **Step 2:** `cargo test --lib config::connections` → falha (tipos inexistentes).
- [ ] **Step 3:** implementar; atualizar os padrões `Network { .. }` do crate (form, cli render, testes) com `docker: None` ou `..`.
- [ ] **Step 4:** `cargo test --lib` → passa.
- [ ] **Step 5:** commit `feat(config): docker link of a network connection`.

### Task 2: módulo `src/docker/`

**Files:**
- Create: `src/docker/mod.rs` (API pública, `Candidate`), `src/docker/inspect.rs` (modelo serde do JSON e leitura), `src/docker/detect.rs` (engine, credenciais, portas, host), `src/docker/cli.rs` (executor), `tests/fixtures/docker/*.json` (inspects reais: postgres rodando com porta sorteada, mariadb com `MARIADB_*`, mysql parado com porta fixa, postgres sem publicação, bitnami/postgresql, redis, postgres publicado em `::`)
- Modify: `src/lib.rs` (`pub mod docker;`)

**Interfaces:**
- Consumes: `DockerLink`, `DockerTarget` (Task 1).
- Produces:
  - `#[async_trait] pub trait Runner: Send + Sync { async fn run(&self, args: &[String]) -> Result<Vec<u8>, Unavailable>; }`
  - `pub struct SystemRunner;` — programa de `DATABASETUI_DOCKER` (padrão `docker`), `kill_on_drop`, stdout em sucesso; programa ausente/status ≠ 0/stderr → `Unavailable(String)`.
  - `pub struct Unavailable(pub String);`
  - `pub const TIMEOUT: Duration = Duration::from_secs(3);`
  - `pub struct Candidate { pub kind: DriverKind, pub label: String, pub suggested_name: String, pub image: String, pub running: bool, pub host: String, pub port: Option<u16>, pub selectable: bool, pub user: Option<String>, pub user_from: Option<&'static str>, pub password: Option<Secret>, pub password_from: Option<&'static str>, pub database: Option<String>, pub database_from: Option<&'static str>, pub link: DockerLink }` (Clone/PartialEq feitos à mão por causa do `Secret`, como em `ConnectionFormState`)
  - `pub async fn discover(r: &dyn Runner) -> Result<Vec<Candidate>, Unavailable>` — `ps -a -q`, depois `inspect <ids>`; lista vazia sem segundo comando; ordem: rodando primeiro, depois rótulo; tudo sob `TIMEOUT`.
  - `pub enum Resolved { At { host: String, port: u16 }, Unavailable(String) }`
  - `pub enum LinkError { NotFound(String), NotRunning(String), NotPublished(String, u16) }` (o `String` é o `label()`)
  - `pub async fn resolve(r: &dyn Runner, link: &DockerLink, kind: DriverKind, saved_host: &str) -> Result<Resolved, LinkError>` — regras da spec §7 (scale: rodando de menor `com.docker.compose.container-number`; `0.0.0.0`/`::`/vazio → `saved_host`, ou `127.0.0.1` se vazio).
  - `pub fn candidate(c: &inspect::Container) -> Option<Candidate>` (puro; regras da spec §6).

- [ ] **Step 1: testes de detecção** sobre as fixtures: `detects_engine_by_image_env_and_port` (bitnami → Postgres; mariadb → Mariadb; redis → None); `credentials_from_env` (postgres: user `app`/`de POSTGRES_USER`, senha exposta = valor, db; mysql sem `MYSQL_USER` → `root` com `MYSQL_ROOT_PASSWORD`; `POSTGRES_PASSWORD_FILE` → senha `None`); `ports_running_stopped_unpublished` (rodando → porta publicada; parado fixo → `HostConfig.PortBindings`; parado sorteado → `port None`, `selectable true`; rodando sem publicação → `selectable false`); `host_of_binding` (`0.0.0.0` → `127.0.0.1`; `::` → `127.0.0.1`; `192.168.1.5` → ele); `labels_and_names` (compose → `"proj · svc"`/`"proj-svc"`; avulso → nome sem `/`).
- [ ] **Step 2: testes de descoberta/resolução** com `struct FakeRunner(Mutex<VecDeque<Result<Vec<u8>, Unavailable>>>)` que também grava os args: `discover_unavailable` (erro → `Err`), `discover_times_out` (runner que dorme 10 s, `#[tokio::test(start_paused = true)]` → `Err` em 3 s), `discover_empty_runs_one_command`, `resolve_compose_picks_running_lowest_number`, `resolve_reads_port_again` (dois inspects com portas 55432 e 55999 → `At` com cada uma), `resolve_not_found` / `not_running` / `not_published`, `resolve_unavailable_is_fallback`, `resolve_wildcard_keeps_saved_host` (`saved_host = "10.0.0.7"` → `10.0.0.7`). Conferir os args do `ps` com os dois `--filter label=…`.
- [ ] **Step 3:** `cargo test --lib docker` → falha.
- [ ] **Step 4:** implementar.
- [ ] **Step 5:** `cargo test --lib docker` → passa; commit `feat(docker): discover database containers and resolve their port`.

### Task 3: resolução em `connect_with`, erros e CLI

**Files:**
- Modify: `src/db/mod.rs` (`DbError::Docker(LinkError)` + `localized`; `connect_with`), `src/i18n.rs`, `src/headless/error.rs` (`ErrorCode::Docker` → `"docker"`, saída 1)
- Test: `src/db/mod.rs`, `src/headless/error.rs`

**Interfaces:**
- Consumes: `docker::{resolve, Resolved, LinkError, SystemRunner}`, `ConnectionConfig::docker`.
- Produces: `async fn docker_target(r: &dyn Runner, cfg: &ConnectionConfig) -> Result<(ConnectionConfig, Option<String>), DbError>` em `src/db/mod.rs` — devolve a config com host/porta trocados e, se o Docker estava indisponível, a nota para anexar a um `DbError::Connect`. `connect_with` chama com `&SystemRunner` antes do túnel; o resto usa a config devolvida (o `id` não muda).
- Mensagens (Msg): `DockerNotFound {name}` "container {name} não encontrado no Docker (rodou docker compose up?)" / "container {name} not found in Docker (did you run docker compose up?)"; `DockerNotRunning {name}` "o container {name} não está rodando" / "container {name} is not running"; `DockerNotPublished {name} {port}` "o container {name} não publica a porta {port} (adicione ports: no compose)" / "container {name} does not publish port {port} (add ports: to the compose file)"; `DockerFallback {host} {port}` "Docker indisponível: usou {host}:{port} salvos" / "Docker unavailable: used the saved {host}:{port}".

- [ ] **Step 1: testes** `docker_target_swaps_host_and_port`, `docker_target_without_link_is_identity` (não chama o runner), `docker_target_fallback_note`, `docker_target_errors_map` (`NotRunning` → `DbError::Docker`, `localized()` contém o rótulo); `db_errors_map_to_codes` ganha `Docker → "docker"`, `codes_as_written` e `exit_codes` incluem `Docker`.
- [ ] **Step 2:** rodar → falha. **Step 3:** implementar (na falha de conexão após reserva, `Connect(m)` → `Connect(format!("{m} ({nota})"))`). **Step 4:** `cargo test --lib` passa.
- [ ] **Step 5:** commit `feat(db): resolve docker-linked connections at connect`.

### Task 4: ícones

**Files:** Modify `src/ui/icons.rs`.

**Interfaces:** Produces `Icon::Docker`, `Icon::Manual` (fora de `Icon::BUTTONS`; árvore: `glyph(None, …) == None` para `Docker`; `Manual` tem `✎` em emoji e none, por ser texto de escolha).

- [ ] **Step 1:** estender `none_has_no_tree_or_tab_icons`/`glyph_widths_are_known` com `Docker` (emoji 2 colunas, nerd 1) e um teste `docker_and_manual_glyphs` com os valores das Global Constraints.
- [ ] **Step 2–4:** falha → implementar → passa. **Step 5:** commit `feat(icons): docker and manual icons`.

### Task 5: formulário com Origem, Container, lista e ícones

**Files:**
- Create: `src/ui/modal/form_docker.rs` (estado da descoberta, lista, linhas da lista, aplicação de um `Candidate`)
- Modify: `src/ui/modal/connection_form.rs`, `src/ui/modal.rs` (`ModalView.icons: IconSet`; título/botões/altura/`items`/`select_item` da lista; Esc fecha a lista antes do formulário), `src/i18n.rs`, construções de `ModalView` (app e testes)
- Test: `src/ui/modal/connection_form.rs`, `src/ui/modal.rs` (snapshots)

**Interfaces:**
- Consumes: `Candidate`, `DockerLink`, `Icon::{Docker, Manual, Engine}`.
- Produces (em `ConnectionFormState`):
  - `pub docker: DockerScan` — `pub enum DockerScan { Pending, Unavailable, Found(Vec<Candidate>) }` (padrão `Pending`)
  - `pub docker_rescan: bool` (pedido de nova descoberta ao abrir a lista)
  - `pub docker_link: Option<DockerLink>`
  - `pub docker_picker: Option<usize>` (lista aberta e linha destacada)
  - `pub docker_hints: Vec<(FormField, String)>`
  - `FormField::Origin`, `FormField::Container` (Origin é escolha; Container abre a lista com Enter/Espaço/→)
  - `pub fn origin_shown(&self) -> bool` = vínculo ou `Found` não vazio
  - `pub fn apply_candidate(&mut self, c: &Candidate)` — preenche kind, host, port (`port_edited = true`), user, password, database, name se vazio, link e hints (`FormDockerFromContainer` "do container" para Host, `FormDockerPortLive` "relida a cada conexão" para Porta, `"de VAR"` via `FormDockerFromVar {var}`), desliga SSH.
  - `validate` grava `docker: self.docker_link.clone()` e `ssh: None` quando há vínculo.
- Comportamento (spec §8): `fields()` = `[Origin?, Container?, Name, Group, Kind, …]`, sem SSH com vínculo; Kind sem sqlite com vínculo; escolher docker na Origem abre a lista (`docker_rescan = true`); Esc na lista sem vínculo mantém manual; manual remove vínculo e hints; Enter numa linha não escolhível → `error = Some(Msg::FormDockerUnpublished)`; `changed()` remove a hint do campo editado; `edit()` com vínculo põe hints de Host/Porta.
- Lista: linhas `"● 🐘 rótulo  imagem  host:porta"`, `○` parado, "parado", "sem porta publicada" (cinza); vazia/pendente/indisponível com `FormDockerSearching`/`FormDockerNone`/`FormDockerUnavailable`. Título `FormDockerTitle` "Containers Docker"; botões `[Escolher Enter][Voltar Esc]`.
- Kind: `"{ícone} {nome}"` quando o conjunto tem ícone.

- [ ] **Step 1: testes de estado** `origin_hidden_without_docker`, `origin_shown_when_found`, `origin_shown_when_editing_a_link_without_docker`, `choosing_docker_opens_the_list`, `picking_fills_the_form` (kind Postgres, porta 55432, user, senha, db, nome, link, hints, SSH fora dos `fields()`), `esc_in_list_keeps_manual`, `manual_drops_the_link_keeps_values`, `kind_skips_sqlite_when_linked`, `editing_a_field_drops_its_hint`, `unpublished_row_is_refused`, `validate_writes_the_link`.
- [ ] **Step 2: snapshots** 80x24: `connection_form_docker_80x24` (vínculo + hints, emoji), `docker_list_80x24` (quatro linhas da spec), `connection_form_kind_icons_80x24` (manual, linha Tipo com ícones). Atualizar snapshots existentes do formulário que mudam (linha Tipo) com `cargo insta review` conferindo à mão.
- [ ] **Step 3:** falha → implementar → `cargo test --lib ui::modal` passa.
- [ ] **Step 4:** commit `feat(form): docker origin, container list and engine icons`.

### Task 6: descoberta em segundo plano no App

**Files:**
- Create: `src/app/docker_scan.rs`
- Modify: `src/app/mod.rs` (campo `docker_scan: Option<AbortHandle>`, chamar `sync_docker_scan()` ao lado de `sync_ssh_preview()`, passar `icons` ao `ModalView`), `src/app/event.rs` (`AppEvent::DockerScan(Result<Vec<Candidate>, String>)`)

**Interfaces:**
- Consumes: `docker::{discover, SystemRunner}`, `DockerScan`, `docker_rescan`.
- Produces: `fn sync_docker_scan(&mut self)` — formulário aberto com `Pending` ou `docker_rescan` e nenhuma tarefa → `spawn` de `discover`, `docker_rescan = false`; formulário fechado → aborta. `fn on_docker_scan(&mut self, r)` — grava `Found`/`Unavailable` no formulário aberto (ou no posto de lado pela pergunta SSH) e mantém `docker_picker` dentro da lista nova.

- [ ] **Step 1: testes** (padrão dos testes de `ssh_preview`/App existentes): `scan_starts_when_the_form_opens`, `scan_result_fills_the_form`, `scan_stops_when_the_form_closes`, `rescan_on_list_open`.
- [ ] **Step 2–3:** falha → implementar → passa. **Step 4:** commit `feat(app): discover docker containers while the form is open`.

### Task 7: 🐳 na árvore, no F6, no cabeçalho; coluna `docker` no CLI/MCP

**Files:** Modify `src/ui/db_tree.rs` (`pub fn docker_of(&self, id) -> bool`; 🐳 depois do nome), `src/ui/modal.rs` (F6: ícone do engine antes do nome, 🐳 depois), `src/app/draw.rs` (🐳 depois do nome no cabeçalho), `src/cli/render.rs` (coluna `docker` entre `ssh` e `password`: `cli_text()` ou nulo), `src/cli/help.rs` se a ajuda lista as colunas.

- [ ] **Step 1: testes** `tree_marks_docker_connections` (linha contém `🐳`; conjunto none não), snapshot do F6 com uma conexão docker, `connections_show_docker` (JSON `"docker": "meuprojeto/db"`, outra conexão `null`); atualizar snapshots afetados do F6/MCP.
- [ ] **Step 2–3:** falha → implementar → `cargo test` passa. **Step 4:** commit `feat: docker badge in tree, picker and header; docker column in CLI`.

### Task 8: integração e documentação

**Files:**
- Create: `tests/net_docker.rs` (padrão dos `tests/net_*.rs`, só com `DBTUI_IT=1`)
- Modify: docs do usuário onde `[connection.ssh]` e o formulário estão descritos (achar com `grep -rln "connection.ssh" docs site README.md`), referência do CLI (coluna e código `docker`), `CHANGELOG.md` (Unreleased)

- [ ] **Step 1: teste de integração** `discovers_compose_postgres` (descobre um `Candidate` Postgres com rótulo `"<projeto> · pg18"` e porta publicada), `connects_through_a_compose_link` (config com `DockerTarget::Compose` e host/porta de reserva errados `127.0.0.1:1` → `open_session` conecta e `SELECT 1` funciona), `missing_container_is_a_docker_error` (serviço inexistente → `DbError::Docker(NotFound)`). Projeto lido do label do container, não fixo.
- [ ] **Step 2:** rodar `cargo test --test net_docker` sem `DBTUI_IT` → testes pulados; com Docker local (se houver) `scripts/it.sh pg18`.
- [ ] **Step 3:** documentação e CHANGELOG.
- [ ] **Step 4:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` limpos; commit `test,docs: docker connections`.
