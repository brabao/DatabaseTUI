# Grupos de conexões — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An optional one-level `group` per saved connection, shown as folders in the TUI, a filter in the CLI and an isolation barrier in `databasetui mcp --group`.

**Architecture:** `group: Option<String>` on `ConnectionConfig`; small helpers in `config/connections.rs` give every layer the same grouping and order. `headless::target::find_saved` and `headless::password` learn groups; the CLI and the MCP server pass the group through; the Databases tree gets a `NodeKey::Group` level; the F6 picker and the connection form follow.

**Tech Stack:** Rust, ratatui, serde/toml, rmcp, insta snapshots.

**Spec:** `docs/superpowers/specs/2026-12-10-grupos-conexoes-design.md`

## Global Constraints

- Group comparison is case-insensitive everywhere (`str::to_lowercase`); a group's display name is the spelling of the first connection in file order that uses it.
- `group` is trimmed on load and on save; empty becomes `None`; never written to the file when `None`.
- Display order (tree, F6, CLI `connections`, MCP `list_connections`): groups alphabetical by lowercase key; inside a group, file order; ungrouped connections last, in file order.
- A connection outside an MCP server's `--group` behaves exactly like one that does not exist; no message, hint or instruction names a connection or group outside the restriction.
- Every gate before a commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Error codes stay those of `headless::ErrorCode`; new errors use `Usage` (bad group in arguments) or `Connection` (no such group / connection), like the existing ones.

## Review Focus

1. A restricted MCP server whose group shares a connection name with another group: the in-group one must be found by name alone (`find_saved` over visible connections) — test in Task 4.
2. The `connections.toml` edited while the MCP server runs (connection moved out of the group) — the next call must not see it; test in Task 4.
3. Password variable collisions across groups (two "Produção") must not disable a grouped connection's qualified variable, and must not leak names in a restricted server — tests in Task 2 and 4.
4. Tree selection on a group row: edit/delete/reload must do nothing (no panic, no action on an empty id) — test in Task 5.
5. Mixed-case spellings of one group ("Vebi" and "vebi") form one folder, one F6 section and one CLI filter — tests in Tasks 1, 3, 5.

---

### Task 1: The `group` field and grouping helpers

**Files:**
- Modify: `src/config/connections.rs`
- Modify: every `ConnectionConfig { … }` literal (45 sites: `rg -l "ConnectionConfig \{" src`) — add `group: None`.

**Interfaces:**
- Produces (in `crate::config::connections`):
  - field `pub group: Option<String>` (after `name`; serde `default`, `skip_serializing_if = "Option::is_none"`, `deserialize_with` a helper that trims and maps empty to `None`).
  - `pub fn group_key(g: &str) -> String` — `g.trim().to_lowercase()`.
  - `impl ConnectionConfig { pub fn in_group(&self, key: &str) -> bool }` — `key` already a `group_key`.
  - `pub struct GroupSection { pub name: Option<String>, pub members: Vec<usize> }` — `name: None` is the ungrouped section; `members` index into the given slice.
  - `pub fn sections(conns: &[ConnectionConfig]) -> Vec<GroupSection>` — display order (Global Constraints); the ungrouped section only when non-empty, always last.
  - `pub fn display_order(conns: &[ConnectionConfig]) -> Vec<usize>` — `sections` flattened.
  - `pub fn group_names(conns: &[ConnectionConfig]) -> Vec<String>` — display names, sorted as in `sections`.
  - `pub fn normalize_group(g: &str) -> Option<String>` — trim, empty → `None` (the form uses it).

- [ ] **Step 1: Tests in `connections.rs` `mod tests`**
  - `group_is_optional_and_trimmed`: TOML without `group` → `None`; `group = "  Vebi "` → `Some("Vebi")`; `group = ""` → `None`; `toml::to_string` of a `None` group contains no `group`.
  - `sections_order_groups_then_loose`: conns in file order `[a(group "Vebi"), b(None), c(group "gestcom"), d(group "vebi"), e(None)]` → sections `[("gestcom",[2]), ("Vebi",[0,3]), (None,[1,4])]`; `display_order` = `[2,0,3,1,4]`; `group_names` = `["gestcom","Vebi"]`.
  - `no_groups_is_one_loose_section`: two ungrouped → one section `None` with `[0,1]`.
- [ ] **Step 2:** `cargo test config::connections` — fails to compile.
- [ ] **Step 3:** Implement the field and helpers; add `group: None` to all literals (`cargo build --all-targets` lists them).
- [ ] **Step 4:** `cargo test` — all pass (existing round-trip tests unchanged).
- [ ] **Step 5:** Commit `feat(config): an optional group per saved connection`.

### Task 2: Group-aware lookup and password variables

**Files:**
- Modify: `src/headless/target.rs`, `src/headless/password.rs`, callers in `src/cli/exec.rs`, `src/mcp/server.rs`, `src/mcp/mod.rs`.

**Interfaces:**
- Consumes: Task 1 helpers.
- Produces:
  - `pub fn find_saved<'a>(conns: &'a [ConnectionConfig], key: &str, group: Option<&str>) -> Result<&'a ConnectionConfig, CliError>`.
    - With `group`: candidates are `conns` with `in_group(group_key(g))`; none → `CliError::new(ErrorCode::Connection, "No connection group named '{g}'.")` with hint `"List the groups with 'databasetui connections'."` (the MCP layer rewrites the hint, Task 4).
    - Exact name: one → it; several → `ErrorCode::Usage`, message `"'{key}' matches several connections: 'Produção' (Gestcom), 'Produção' (Vebi)"` (ungrouped shown as `'X'` without parentheses), hint `"Give the group (--group) or the id from 'databasetui connections'."`.
    - Then case-insensitive name (same ambiguity error), then id, then the existing not-found error.
  - `pub fn check_group(conns: &[ConnectionConfig], g: &str) -> Result<(), CliError>` — the "No connection group" error when no connection is in `g` (reused by CLI `connections` and MCP).
  - `password::resolve(target, peers: &[ConnectionConfig], stdin_line, env)`, `password::missing(target, peers)`, `password::missing_for_mcp(target, peers)` — `peers` replaces `saved_names: &[String]`: the connections whose variables can collide.
  - `pub fn qualified_var_name(group: &str, name: &str) -> String` = `env_var_name(&format!("{group} {name}"))`.

Variable rule (the one algorithm the tests do not fully pin):
```
claims(peer)  = [qualified(peer)]            if peer has a group
              = [env_var_name(peer.name)]    otherwise
count(V)      = number of peers whose claims contain V
plain_count(V)= number of peers with env_var_name(peer.name) == V
grouped target: try qualified if count(qualified) <= 1,
                then plain if plain_count(plain) <= 1 and count(plain) == 0
ungrouped target: plain if count(plain) <= 1
```
The first usable variable that is set wins. Hints: name the first usable variable; when none is usable, `"Two connections share {var}: put one of them in a group or rename it, or pass --password-stdin."` (MCP variant: `… or save the password in the TUI (OS keyring).`), `{var}` being the qualified one for a grouped target, the plain one otherwise.

- [ ] **Step 1: Tests**
  - target.rs `group_narrows_the_lookup`: two "Produção" (Gestcom, Vebi) → `find_saved(.., "Produção", None)` is `Usage` and its message contains `(Gestcom)` and `(Vebi)`; with `Some("vebi")` → the Vebi one; `Some("Nada")` → `Connection` with "No connection group named 'Nada'."; id lookup still works with `None`.
  - target.rs `exact_duplicates_are_ambiguous`: two ungrouped "x" → `Usage`.
  - password.rs `grouped_reads_the_qualified_variable`: Vebi/"Produção" with env `DATABASETUI_PASSWORD_VEBI_PRODU_O` → found.
  - password.rs `grouped_falls_back_to_the_plain_variable`: single grouped "vendas", env `DATABASETUI_PASSWORD_VENDAS` → found.
  - password.rs `same_name_in_two_groups_ignores_the_plain_variable`: Gestcom/"vendas" + Vebi/"vendas", env only plain → `PasswordRequired`, hint names `DATABASETUI_PASSWORD_GESTCOM_VENDAS`.
  - password.rs `ungrouped_keeps_its_plain_variable_beside_a_grouped_namesake`: ungrouped "vendas" + Vebi/"vendas", env plain → the ungrouped one gets it.
  - Update the existing tests to pass `peers`.
- [ ] **Step 2:** `cargo test headless` — fails.
- [ ] **Step 3:** Implement. Callers for now pass `None` as group and `&store.connections` (CLI) / `&v.connections` (MCP) as peers; drop `Visible::names` and the CLI `names` vector.
- [ ] **Step 4:** `cargo test` passes.
- [ ] **Step 5:** Commit `feat(headless): find connections and password variables by group`.

### Task 3: CLI `--group`

**Files:**
- Modify: `src/cli/args.rs`, `src/cli/exec.rs`, `src/cli/render.rs`, `src/cli/help.rs`, snapshots under `src/cli/snapshots/`.

**Interfaces:**
- Consumes: Task 2 `find_saved`, `check_group`; Task 1 `display_order`.
- Produces:
  - `OptSpec { name: "--group", short: None, value: true, applies: every_command }` (new `fn every_command(_: CommandName) -> bool { true }`): `connections`, the connecting commands and `mcp` (Task 4 reads it for `mcp`; until then `mcp` ignores it).
  - `Command::Connections { format, group: Option<String> }`; `ConnArgs.group: Option<String>`.
  - `--group` with `--url` → parse error `"--group applies only to saved connections (--connection)"`.
  - `render::connections` prints in `display_order` and adds `group` (table/markdown/csv column after `name`; JSON `"group": "Vebi"` or `null`).

- [ ] **Step 1: Tests**
  - args.rs: `connections --group Vebi` → `Command::Connections { group: Some("Vebi"), .. }`; `query -c x --group Vebi "select 1"` → `conn.group == Some("Vebi")`; `query --url postgres://u@h/db --group V "select 1"` → error text above.
  - render.rs `connections_show_the_group`: JSON item has `"group": "Vebi"`, ungrouped has `null`; table output snapshot (insta) with a group column; order follows `display_order`.
  - exec-level: `connections --group nada` on a store with groups → `Connection` error "No connection group named 'nada'." (test through the function that filters, not the process).
- [ ] **Step 2:** run — fails.
- [ ] **Step 3:** Implement; `exec.rs` passes `conn.group.as_deref()` to `find_saved` and filters `connections` with `check_group` + `in_group`.
- [ ] **Step 4: Help text** (`help.rs`), general options:
  `--group <name>   only the connections of this group (a filter; to isolate an agent use 'databasetui mcp --group')`
  and the example `databasetui query -c "Sete Lagoas" --group Gestcom "select …"`. Update help snapshots.
- [ ] **Step 5:** `cargo test` passes; commit `feat(cli): --group filters the saved connections`.

### Task 4: MCP `--group` and the `group` parameter

**Files:**
- Modify: `src/cli/args.rs` (`McpArgs.groups: Vec<String>`), `src/mcp/mod.rs`, `src/mcp/server.rs`, `src/mcp/tools.rs`, `src/mcp/reply.rs`, `src/cli/help.rs` (mcp help), snapshots under `src/mcp/snapshots/`.

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  - `McpArgs.groups: Vec<String>` parsed from `--group a,b` exactly like `--connections` (comma-separated, trimmed, empty list is an error `"invalid --group '{v}' (groups, comma-separated)"`). (Options cannot repeat in this parser; the spec's "repeatable" becomes comma-only — Task 8 updates the spec.)
  - `server::Server.groups: Vec<String>` — group keys (`group_key`), empty = all.
  - Startup (`mcp::run`): for each group, `check_group` against the store, failing with exit 2 `"--group: no connection group named '{g}'"`. Then `--connections` names resolve with `find_saved` over the connections already narrowed to `groups` (so `--group Vebi --connections Produção` finds Vebi's).
  - `Server::visible` filters by `groups` (re-read every call) and by `only`.
  - `Conn.group: Option<String>`; every tool with `connection` accepts optional `"group"` (description: `"Group (company or client folder) of the connection, as list_connections shows it; give it when the user names one, or when two connections share a name."`). `parse` allowed lists add `"group"`.
  - `Call::ListConnections { group: Option<String> }`; `list_connections` schema gets optional `group` (`"Only the connections of this group."`). Unknown or out-of-restriction group → error `Connection`, `"No connection group named '{g}'."`, hint `"Call list_connections without group to see the groups."`.
  - `find_saved` errors from tools: the CLI hints mention `--group`/`databasetui connections`; rewrite them in `server.rs` to `"Pass group, or the id from list_connections."` and `"Call list_connections …"`.
  - Password peers = `v.connections` (visible ones only).
  - `tools::instructions(p: &Policy, groups: &[String])` — `groups` = display names of the restricted groups (empty = all). Add, after the first sentence: `"Connections are organized in groups (usually a company or client): when the user names a group, pass it as group."` and, when restricted, `"This server sees only the connections of group {list}."` (`list` joined with ", ").

- [ ] **Step 1: Tests**
  - args.rs: `mcp --group Vebi,Gestcom` → `groups == ["Vebi","Gestcom"]`; `mcp --group ,` → error.
  - server/tools tests (follow the existing ones that build a temp store):
    - `restricted_server_lists_only_its_group`: store Gestcom/a, Vebi/b, loose c; groups `["vebi"]` → `list_connections` returns only b, with `"group": "Vebi"`.
    - `outside_connection_is_not_found`: same server, `query` on `a` → error message equals the one for a nonexistent name; its hint and message contain neither `Gestcom` nor `a'`… (assert exact text `"No saved connection named 'a'."`).
    - `restriction_follows_the_file`: rewrite the file moving b to Gestcom → next `list_connections` is empty.
    - `name_shared_across_groups_resolves_inside_the_restriction`: Gestcom/"Produção" + Vebi/"Produção", groups `["vebi"]`, call with `connection: "Produção"` and no group → the Vebi id.
    - `group_param_disambiguates`: unrestricted, same store, `connection: "Produção", group: "Gestcom"` → Gestcom id; without group → ambiguity error whose hint says `group`.
    - `list_connections_group_filter`: `{group: "gestcom"}` → Gestcom only; `{group: "Nada"}` → the "No connection group" error; restricted to vebi, `{group: "Gestcom"}` → the same error.
    - `startup_rejects_an_unknown_group`: the startup check function returns the exit-2 message for `["Vebbi"]`.
    - `connections_within_groups`: `--group Vebi --connections Produção` resolves Vebi's id.
  - Snapshot updates: `tools/list` (new `group` properties) and instructions (restricted and not).
- [ ] **Step 2:** run — fails.
- [ ] **Step 3:** Implement. Factor the startup resolution of `groups` + `only` into `fn restriction(store: &ConnectionStore, args: &McpArgs) -> Result<(Vec<String>, Vec<String>, Vec<String>), String>` (group keys, display names, ids) so it is testable without stdin.
- [ ] **Step 4: mcp help** (`help.rs`): `--group <names>   serve only the connections of these groups (comma-separated); the agent cannot reach any other`, and the example `claude mcp add databasetui-vebi -- databasetui mcp --group Vebi`.
- [ ] **Step 5:** `cargo test` passes; commit `feat(mcp): --group isolates the server, group parameter on the tools`.

### Task 5: Groups in the Databases tree

**Files:**
- Modify: `src/ui/db_tree.rs`, `src/app/dbpanel.rs`, `src/app/buttons.rs`, `src/ui/icons.rs` only if a group icon needs a new `Icon` (reuse `FolderOpen`/`FolderClosed`).

**Interfaces:**
- Consumes: Task 1 `sections`, `group_key`.
- Produces:
  - `NodeKey::Group(String)` (the group key). `NodeKey::conn(&self) -> Option<&str>` (`None` for `Group`); `depth()` returns 0 for `Group`. Retain/reset code treats `None` as "not this connection"; `set_connections` keeps `Group` keys whose group still exists.
  - `TreeLine.conn: Option<String>` (`None` on a group row). `selected_conn`, `selected_meta_key` and `TreeSelection.meta` give `None` on a group row; the row-id fallback uses the group key.
  - `pub fn selected_group(&self, cache: &MetadataCache) -> Option<String>` — display name of the group of the selected row (the group row itself, or any row under a grouped connection).
  - `pub fn expand_group_of(&mut self, conn_id: &str)` — inserts the `Group` key of that connection's group, if any.
  - `DbTreeAction::NewConnection(Option<String>)` — the group to pre-fill (Task 7 consumes it; until then the form ignores it).
- Behaviour:
  - `all_lines` walks `sections`: a group row (depth 0, label = display name, expandable, folder icon open/closed via `row_icon`, colour `folder_color` in nerd mode like schemas, label not bold), then — when expanded — its connections at depth 1 with everything under them shifted by 1 (`schema_lines` already takes a depth; add a `base` to the connection's own rows). Ungrouped section: connections at depth 0, as today. No group rows at all when no connection has a group (the tree looks as today).
  - Filter: while a filter text is non-empty, connection rows of collapsed groups are emitted too (only the connection rows; their children still need the connection expanded). Implement by passing `filtering: bool` into `all_lines`. A matched group row keeps its connection rows (mark the rows following a matched group row at greater depth as kept).
  - `clear_filter`: before dropping the filter, if the selected row is inside a collapsed group, insert that group into `expanded`.
  - Group rows: `toggle` expands/collapses without a metadata request (`node_load` → `None`). Edit/Delete/Reload buttons disabled on a group row (`buttons.rs` already keys off `NodeKey::Conn` and `meta`).

- [ ] **Step 1: Tests (db_tree.rs `mod tests`, using the existing helpers)**
  - `groups_come_first_then_loose`: conns Vebi/b, loose c, gestcom/a → rows labels `["gestcom", "Vebi", "c"]`, depths `[0,0,0]`, group rows collapsed.
  - `expanding_a_group_shows_its_connections`: toggle `NodeKey::Group("vebi")` → returns `None` (no request); rows `["gestcom","Vebi","b","c"]`, `b` at depth 1.
  - `connection_in_group_children_shift`: expand Vebi and connection b with cached schemas → schema rows at depth 2.
  - `mixed_case_is_one_folder`: Vebi/x and vebi/y → one group row.
  - `group_row_has_no_connection`: selecting the group row → `selected_conn == None`, `selected_meta_key == None`, `selected_group == Some("Vebi")`.
  - `filter_finds_connections_in_collapsed_groups`: filter "b" → rows `["Vebi","b"]`; `clear_filter` → `Vebi` stays expanded and `b` stays selected.
  - `filter_matching_a_group_keeps_its_connections`: filter "veb" → `["Vebi","b"]`.
  - `expand_group_of_opens_the_folder`.
  - Render snapshot (existing insta pattern for the tree) with one expanded and one collapsed group, emoji icons.
- [ ] **Step 2:** run — fails.
- [ ] **Step 3:** Implement; `tree_command` passes `self.tree.selected_group(&self.cache)` to `NewConnection`.
- [ ] **Step 4:** `cargo test` passes (existing tree snapshots unchanged: no groups → identical tree).
- [ ] **Step 5:** Commit `feat(tui): connection groups as folders in the Databases tree`.

### Task 6: F6 picker, editor tooltip and revealing the connection in use

**Files:**
- Modify: `src/ui/modal.rs` (picker), `src/app/dbpanel.rs` (`open_picker`, the re-open at ~line 195), `src/app/mod.rs` (`ModalOutcome::Picked`), `src/app/mouse.rs` (item clicks), `src/app/draw.rs` (TipConnection), app start-up where the session's tabs are restored.

**Interfaces:**
- Consumes: Task 1 `sections`/`display_order`; Task 5 `expand_group_of`.
- Produces:
  - `Modal::ConnectionPicker { selected }`: `selected` becomes a **position in `display_order`**. `ModalOutcome::Picked(i)` keeps that meaning; `App` maps it with `display_order(&self.store.connections)[i]` before `pick_connection`. Up/Down/Enter logic unchanged.
  - `pub fn picker_lines(conns: &[ConnectionConfig]) -> Vec<PickerLine>` in `modal.rs`, `enum PickerLine { Header(String), Conn(usize /* display position */) }` — headers only when some connection has a group; drawing, the "keep the highlighted row in view" offset, the dialog height and `ModalItem` hit rects all go through it (a click on a header selects nothing).
  - Rendering: header line in `t.dim`, connection lines indented two spaces under a header; ungrouped section gets no header (its connections follow the last group unindented).
  - `TipConnection`'s `{conn}` becomes `"{group} › {name}"` for a grouped connection.
  - After the session restores tabs and after `pick_connection`, call `self.tree.expand_group_of(id)` for the active tab's connection.

- [ ] **Step 1: Tests**
  - modal.rs `picker_groups_connections`: conns Vebi/b, loose c, gestcom/a → `picker_lines` = `[Header("gestcom"), Conn(0), Header("Vebi"), Conn(1), Conn(2)]`; render snapshot of the picker.
  - modal.rs `picker_without_groups_is_unchanged`: no headers; existing snapshots unchanged.
  - modal.rs `picker_click_on_header_selects_nothing` via `select_item` on a header line.
  - app test (where `open_picker`/`pick_connection` are tested) `picking_follows_display_order`: store order [Vebi/b, gestcom/a]; Enter on position 0 picks `a`.
- [ ] **Step 2:** run — fails.
- [ ] **Step 3:** Implement. `select_item(i, conn_count)` receives the item index already mapped from the line (map in the hit registration, so `ModalItem(i)` carries the display position).
- [ ] **Step 4:** `cargo test` passes.
- [ ] **Step 5:** Commit `feat(tui): the connection picker groups its connections`.

### Task 7: The Group field in the connection form

**Files:**
- Modify: `src/ui/modal/connection_form.rs`, `src/i18n.rs`, `src/app/dbpanel.rs` (form opening), the form's snapshots.

**Interfaces:**
- Consumes: Task 1 `normalize_group`, `group_names`; Task 5 `DbTreeAction::NewConnection(Option<String>)`.
- Produces:
  - `FormField::Group` (text field) right after `Name` in `fields()` for every engine; `ConnectionFormState.group: String`, `.groups: Vec<String>` (existing group names, for the suggestion; not compared in `PartialEq`).
  - `ConnectionFormState::new_in(group: Option<String>, groups: Vec<String>) -> Self`; `edit(c)` fills `group`; the app sets `groups` from `group_names(&self.store.connections)` for both.
  - `fn suggestion(&self) -> Option<&str>`: the rest of the first entry of `groups` whose lowercase starts with the lowercase typed text, when the text is non-empty and not already equal (ignoring case) to that group.
  - Keys on `FormField::Group`: `Right` accepts the suggestion (text becomes the full group name, as spelled in `groups`); everything else as other text fields.
  - Saving: `group: normalize_group(&self.group)`.
  - i18n: `Msg::FormGroup` — En `"Group"`, PtBr `"Grupo"`; include it in the label-width list.
  - Rendering: the suggestion's rest drawn after the typed text in `t.dim`.

- [ ] **Step 1: Tests**
  - `group_field_follows_name`: `fields()` starts `[Name, Group, Kind, …]`.
  - `group_is_saved_trimmed`: group `"  Vebi "` → config `Some("Vebi")`; `""` → `None`.
  - `suggestion_completes_existing_group`: groups `["Gestcom","Vebi"]`, typed `"ve"` → suggestion `"bi"`; `Right` → text `"Vebi"`; typed `"vebi"` → no suggestion.
  - `edit_keeps_the_group`; `new_in_prefills_the_group`.
  - Form render snapshot with the Group row and a suggestion.
- [ ] **Step 2:** run — fails.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test` passes.
- [ ] **Step 5:** Commit `feat(tui): a Group field with suggestions in the connection form`.

### Task 8: Docs, changelog and spec touch-ups

**Files:**
- Modify: `docs/pt-BR/guides/connections.md`, `docs/en/guides/connections.md`, `docs/*/guides/cli.md`, `docs/*/guides/mcp.md`, `CHANGELOG.md` (Unreleased), the spec.

- [ ] **Step 1:** connections guides: the Group field, TOML example with `group = "Vebi"`, folders in the tree, case-insensitive grouping.
- [ ] **Step 2:** cli guides: `--group` as a filter, qualified password variable `DATABASETUI_PASSWORD_<GROUP>_<NAME>` with the fallback, ambiguity error.
- [ ] **Step 3:** mcp guides: `--group` as isolation with `claude mcp add databasetui-vebi -- databasetui mcp --group Vebi`; the `group` parameter; one server per company.
- [ ] **Step 4:** CHANGELOG Unreleased → Added (groups in TUI/CLI/MCP), Changed (exact duplicate names are now an ambiguity error; password hint mentions groups).
- [ ] **Step 5:** Spec: `--group` in MCP is comma-separated (not repeated); drop the "Duplicar conexão" line (no such feature); status "implementado".
- [ ] **Step 6:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`; commit `docs: connection groups`.
