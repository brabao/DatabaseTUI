# M6 — Autocomplete e snippets — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** O editor sugere tabelas, colunas, aliases, palavras-chave, funções, cláusulas de JOIN pelas FKs e snippets conforme o ponto da query, no estilo do DataGrip, nos dois esquemas de teclado, com metadados carregados em lote e em segundo plano. O marco também fecha as pendências escolhidas no design.

**Architecture:**
- Um núcleo puro `sql::complete`: o analisador de contexto sobre o lexer existente, as cláusulas de JOIN, os candidatos, a ordem e a inserção. Ele lê o `MetadataCache` por uma visão `Catalog`.
- Um módulo `snippets` (formato, embutidos e `snippets.toml`).
- No editor, marcas no `Buffer` e a sessão de snippet.
- Um widget de lista (`ui::completion_popup`).
- `app::completion`, que liga teclas, temporizador e metadados.
- Os metadados vêm por pedidos novos ao worker de metadados (`SearchPath` e `Columns` por schema), com geração no cache e cargas "silenciosas" que nunca perguntam.

**Tech Stack:** o do M5, sem dependência nova. A busca aproximada estende o `crate::fuzzy` que o projeto já tem.

**Spec:** `docs/superpowers/specs/2026-12-02-m6-autocomplete-snippets-design.md` (manda neste marco) · Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` · Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` · Pendências: `2026-11-28-m1-followups.md`, `2026-12-01-m4-followups.md`, `2026-12-02-m5-followups.md` (mapa no design §7).

## Global Constraints

- Nome do binário: `dbtui`. Nome do pacote: `databasetui`. Plataformas: Linux e macOS.
- A thread de UI nunca faz E/S de rede, de keyring nem de banco. A única leitura de arquivo síncrona nova é o `snippets.toml`, ao abrir o app e no comando da paleta, como o `config.toml`.
- **Desempenho:** calcular a lista leva ≤ **5 ms** num catálogo de 10 mil tabelas × 20 colunas (release). O teste `#[ignore]` `complete_bench::ten_thousand_tables_under_budget` mede isso.
- **Números do design:**
  - abertura automática **60 ms** depois da última tecla (`auto_open_delay_ms`, de 0 a 1000);
  - colunas de todas as tabelas antes do `FROM` só a partir de **2** caracteres;
  - no máximo **200** itens mantidos e **10** visíveis;
  - largura da lista de **30** a **60** colunas.
- **Cargas implícitas nunca perguntam** (senha, passphrase, fingerprint, 2FA). Numa conexão com túnel, só usam um túnel já estabelecido.
- Conexões e abas sem autocomplete se comportam como no M5. Todos os testes do M1 ao M5 continuam passando, com ajustes mecânicos de API só onde a task diz.
- **Projeto open source profissional** (como no M5):
  - **Idioma:** código, identificadores, comentários, rustdoc, commits, `README.md`, `CONTRIBUTING.md`, `SECURITY.md` e `docs/ARCHITECTURE.md` em **inglês**.
  - **Commits:** Conventional Commits.
  - **Documentação:** todo item `pub` tem doc comment (`#![warn(missing_docs)]`).
  - **Robustez:** nada de `unwrap()` nem `expect()` fora de testes, exceto em invariantes comentadas; nada de `unsafe` novo.
  - **Dependências:** nenhuma nova.
- **Textos via i18n** (`crate::i18n`, `en` e `pt-BR`). Os textos citados aqui são os valores `pt-BR`; o implementador escreve também o `en`. Os testes usam `tr(Msg::…)`/`trf(…)`, nunca texto literal traduzido.
- **Testes de app:** `tests/common/app.rs` (`TestApp`), driver falso (`db::testing`), clipboard `osc52`, `MemorySecretStore`, túneis falsos (`register_fake_ssh`).
- **Integração** (`tests/net_*.rs`): rodam com `DBTUI_IT=1`. Nesta sessão:
  - se `docker info` falhar, `nohup dockerd &`;
  - se o Docker Hub der 429, `/etc/docker/daemon.json` com `{"registry-mirrors": ["https://mirror.gcr.io"]}` e reiniciar o `dockerd`;
  - a imagem do `sshd` não constrói aqui (CDN do Alpine bloqueado), então rodar `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114`. O `tests/net_ssh.rs` roda só na CI.
- Ao fim de **cada** task, limpos:
  - `cargo test`;
  - `cargo clippy --all-targets -- -D warnings`;
  - `cargo fmt --check`;
  - `cargo +1.94 check --all-targets --locked`;
  - `cargo deny check` (se mexer em `Cargo.toml`/`Cargo.lock`);
  - `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` (se mexer em `src/db/`).
- **Commit e push a cada task** (`git push -u origin claude/nifty-dirac-qtb8x8`).
- **Modelo por task** (pedido do usuário): cada task diz `Modelo: forte` (núcleo do algoritmo, concorrência, vim) ou `Modelo: intermediário` (mecânica, UI simples, documentação). Revisões de diffs pequenos e re-revisões de correções usam o intermediário.

## Decisões deste plano (complementam o design)

1. **Busca aproximada:** `crate::fuzzy` estendido (o design §5, emendado), não `nucleo-matcher`. Ganha:
   - `Matcher`, que reaproveita buffers;
   - as posições encontradas;
   - camelCase como início de palavra.

   A paleta, os filtros e a busca do Output continuam com a mesma ordem.
2. **Visão do catálogo:** em vez de um trait, o núcleo recebe `metadata::Catalog<'a>` (cache + chave + search path efetivo). Os testes montam um `MetadataCache` com `apply`.
3. **Geração** viaja no comando e no evento do worker: `SessionCommand::LoadMetadata { generation, request }` e `SessionEvent::Metadata { generation, request, result }`. O worker só ecoa o número.
4. **Silencioso:** `ConnectContext` ganha `interactive: bool`. Com `false`, uma conexão com `ssh` usa `Tunnels::lease_existing`, que falha com `SshError::NotEstablished` sem abrir túnel. O app trata esse erro e `needs_password` como `NeedsLogin`.
5. **Search path do MySQL** vem da aba (`session_database`, senão `database`) e é aplicado pelo app na `Catalog`. O pedido `SearchPath` ao worker MySQL só serve à árvore/testes.
6. **Marcas no `Buffer`** (`add_mark`/`mark`/`remove_mark`, com gravidade) ajustadas nos dois pontos que mexem na rope (`edit` e `apply_swap`). A sessão de snippet usa marcas; nada mais as usa neste marco.
7. **Sessão de snippet segura um grupo de desfazer** (`begin_group` na expansão, `end_group` no fim) nos dois esquemas: `u`/`Ctrl+Z` depois da sessão desfaz o snippet inteiro com o que foi digitado nele.
8. **`.` do vim:** a gravação do vim passa de `Vec<KeyEvent>` para `Vec<RecKey>`, com `RecKey::Key(KeyEvent)` e `RecKey::Edit { before, after, text, cursor }`. Aceitar um item grava um `Edit`. Durante uma sessão de snippet a gravação de teclas fica pausada, e no fim da sessão um único `Edit` grava o texto final do snippet.
9. **Temporizador:** `App::next_wakeup() -> Option<Instant>` e `App::poll_timers(now: Instant)`. O laço de `main` espera `min(POLL, wakeup)`, e os testes chamam `poll_timers` com um instante no futuro.
10. **Avisos no Output:** `RunStatus::Warning` (gravado como `"warning"`), entrada com `kind = Other`, `sql` = texto do aviso, `tab_key = None`. Um binário antigo lê `"warning"` como `ok`, o que é aceitável. Não há migração de tabela.
11. **Textos novos (pt-BR):**
    - rodapé da lista: `carregando…`, `metadados: Ctrl+Space para conectar`, `metadados: erro`, `nenhuma sugestão`;
    - paleta: `Recarregar metadados`, `Recarregar snippets`;
    - avisos: `snippets.toml linha {line}: {msg}` e `metadados de {schema}: {msg}`;
    - erro SSH: `o túnel SSH não está aberto`.

## Review Focus

1. **Schema enorme por um túnel lento enquanto se digita.** Esperado: a digitação nunca espera, a lista mostra `carregando…` e se completa quando os dados chegam, e uma recarga no meio não mistura respostas velhas. Testes: `completion_flow::typing_while_metadata_loads_never_waits` e `completion_flow::reload_drops_stale_answers` (Task 12), `metadata::stale_generation_is_dropped` (Task 5).
2. **Sessão restaurada com conexões que pedem senha ou passam por SSH.** Esperado: nenhum modal ao abrir o app nem ao digitar, rodapé `metadados: Ctrl+Space para conectar`, e o `Ctrl+Space` pergunta. Uma aba que conecta depois por conta própria não tem as perguntas recusadas por causa da carga silenciosa. Testes: `completion_flow::implicit_load_never_prompts`, `completion_flow::ssh_quiet_load_never_starts_a_tunnel` e `completion_flow::ctrl_space_asks_for_password` (Task 12).
3. **Nomes difíceis:** tabela `"Pedido"` (maiúscula, PG), palavra reservada (`order`, `user`), nome com espaço ou acento, backticks no MySQL, aspas já abertas pelo usuário. Esperado: aspas certas por dialeto, nada duplicado. Testes: `complete::insertion_quotes_by_dialect` (Task 9) e `context::quoted_prefix` (Task 7).
4. **SQL bagunçado no buffer:** vários statements, cursor em comentário ou string, string ou dollar-quote sem fechar, `;` dentro de string, 5 níveis de subquery, CTE que cita CTE, statement sem `FROM`. Esperado: contexto certo ou `None`, nunca pânico. Teste: `context::every_offset_of_corpus_never_panics` (Task 7), que roda `analyze` em todo offset de um corpus.
5. **Memória muscular do vim:**
   - `Esc Esc` sai do insert;
   - `Enter` no fim da linha com a lista fechada quebra linha;
   - `Ctrl+P` com a lista fechada abre a paleta;
   - `.` repete o item aceito e o snippet;
   - `u` desfaz o insert inteiro.

   Testes: `completion_flow::vim_keys_follow_design` e `completion_flow::vim_dot_repeats_accepted_item_and_snippet` (Task 13).

---

## File Structure

```
src/fuzzy.rs                      # Matcher, posições, camelCase — modificado
src/db/types.rs                   # TableColumns, TableInfo.partition_of
src/db/mod.rs                     # Session::search_path/schema_columns; ConnectContext.interactive
src/db/worker.rs                  # pedidos SearchPath/Columns; geração no LoadMetadata/Metadata
src/db/postgres.rs, mysql.rs, sqlite.rs, net.rs  # consultas novas; FK implícita (SQLite); partições (PG)
src/db/testing.rs                 # fake: colunas, FKs, search path, pedidos de metadados
src/metadata.rs                   # geração, LoadState, índices, Catalog
src/ssh/env.rs, src/ssh/tunnel/mod.rs, src/ssh/error.rs  # startup preguiçoso, lease_existing, NotEstablished
src/output.rs                     # RunStatus::Warning
src/sql/complete/mod.rs           # API pública do núcleo — novo
src/sql/complete/context.rs       # analisador — novo
src/sql/complete/joins.rs         # JOIN/ON pelas FKs — novo
src/sql/complete/alias.rs         # alias — novo
src/sql/complete/dialect.rs       # palavras-chave, funções, aspas — novo
src/sql/complete/candidates.rs    # itens, ordem, inserção — novo
src/snippets/mod.rs, parse.rs, builtin.rs, store.rs  # snippets — novo
src/editor/buffer.rs              # marcas
src/editor/snippet.rs             # SnippetSession — novo
src/editor/completion.rs          # CompletionState — novo
src/editor/vim/mod.rs             # RecKey, record_edit, pausa da gravação
src/ui/completion_popup.rs        # widget — novo
src/ui/output_panel.rs            # entrada de aviso
src/config/settings.rs            # [completion]
src/app/completion.rs             # teclas, temporizador, metadados do autocomplete — novo
src/app/dbpanel.rs, exec.rs, keys.rs, mod.rs, vim.rs, draw.rs, event.rs  # ligações
src/main.rs                       # next_wakeup no laço; Tunnels sem trabalho no startup
scripts/it.sh, compose.yaml, Cargo.lock  # manutenção
tests/completion_flow.rs          # novo
tests/net_pg.rs, net_mysql.rs, sqlite_driver.rs, worker.rs, app_flow.rs
```

---

### Task 1: Startup sem SSH e manutenção

**Modelo:** intermediário.

**Files:**
- Modify: `src/ssh/env.rs`, `src/ssh/tunnel/mod.rs`, `src/main.rs`, `scripts/it.sh`, `compose.yaml`, `Cargo.lock`
- Test: `src/ssh/env.rs`, `src/ssh/tunnel/mod.rs`

**Interfaces:**
- Produces:
  - `SshEnv::from_process()` não cria arquivo nenhum. O uid passa a ser `SshEnv::uid(&self) -> u32`, calculado na primeira chamada (`OnceLock`): no Linux pelo dono de `/proc/self` (`std::os::unix::fs::MetadataExt::uid`); nos outros sistemas, pelo método atual (arquivo temporário, depois o dono de `HOME`). `local_user` não depende mais do uid no construtor: o fallback `passwd_name(uid)` também passa a ser preguiçoso, dentro de um `SshEnv::local_user(&self) -> &str`. Os campos `uid`/`local_user`, se públicos hoje, viram métodos; atualizar os usos.
  - `Tunnels::new`/`with_idle` não tocam o disco. A remoção das sobras (`socket::remove_leftovers`) acontece uma vez por processo, no primeiro `lease` (`OnceLock`/`Once` no `Manager`), na task tokio do lease (`spawn_blocking`), antes de criar o diretório.

- [ ] **Step 1: Escrever os testes**
  - `env::from_process_creates_no_file`: com `TMPDIR` apontando para um diretório temporário vazio (o teste ajusta `std::env::temp_dir` via `SshEnv::isolated`, ou, se o construtor real for necessário, chama a função interna que recebe o diretório), nenhum arquivo é criado até `uid()` ser chamado.
  - `env::uid_matches_proc_self` (`cfg(target_os = "linux")`): `uid()` == dono de `/proc/self`.
  - `tunnel::new_touches_no_disk`: `Tunnels::with_idle(SshEnv::isolated(dir), …)` com sobras falsas no diretório raiz não as remove nem cria nada. O primeiro `lease` (túnel falso) remove as sobras.
- [ ] **Step 2: Rodar** `cargo test env:: tunnel::` → FAIL.
- [ ] **Step 3: Implementar** como em Interfaces. `main.rs` deixa de comentar "blocking file work" no `Tunnels::new`.
- [ ] **Step 4: Manutenção.**
  - `scripts/it.sh`: `docker compose up -d --wait --build`, com comentário no topo explicando que a primeira vez precisa de rede.
  - `compose.yaml`: `ssh-inner` passa a usar a imagem construída por `ssh-bastion` (`image:` igual, **sem** `build:` próprio), e `ssh-bastion` mantém o `build:`, para não haver build em paralelo da mesma imagem. Conferir com `docker compose config` que as duas usam a mesma imagem.
  - `cargo update -p sha2`, para sair da versão yanked, e conferir `cargo deny check`.
- [ ] **Step 5: Rodar** a lista do Global Constraints (com `cargo deny check`) → limpo.
- [ ] **Step 6: Commit e push** `perf(ssh): no socket directory or uid probe until the first tunnel` (o código) e `chore: rebuild test images in it.sh and bump yanked sha2` (a manutenção), em dois commits.

---

### Task 2: Avisos de conexão no Output

**Modelo:** intermediário.

**Files:**
- Modify: `src/output.rs`, `src/ui/output_panel.rs`, `src/app/exec.rs`, `src/app/history.rs` (ou onde as entradas são criadas), `src/i18n.rs`
- Test: `src/output.rs`, `tests/app_flow.rs`, snapshot em `src/ui/output_panel.rs`

**Interfaces:**
- Produces:
  - `RunStatus::Warning` (`as_str` → `"warning"`, `parse("warning")` → `Warning`);
  - `App::record_notice(&mut self, conn_id: &str, text: String)`: cria e grava, pelo mesmo caminho das execuções, uma `HistoryEntry` com `kind: StatementKind::Other`, `status: Warning`, `sql: text`, `rows: None`, `duration_ms: 0`, `error: None` e `tab_key: None`;
  - `tunnel_warnings` e `server_warnings` chamam `record_notice` (uma entrada por aviso, prefixada como hoje com `ssh {host}: `) **e** continuam pondo o resumo na barra de status.

- [ ] **Step 1: Escrever os testes**
  - `output::warning_status_round_trips`: gravar e reler uma entrada `Warning` → `Warning`; `parse("bogus")` → `Ok`.
  - `app_flow::tunnel_warnings_persist_in_output`: túnel falso com avisos (`FakeSsh` com `warnings`, ou o caminho que o M5 usa em `ConnectStage::Warnings`) → depois de uma tecla qualquer, a barra de status apagou e o Output tem uma entrada `Warning` por aviso, com o nome da conexão.
  - `app_flow::old_server_warning_in_output`: fake com versão `Postgres 12.0` → entrada `Warning` com o texto de versão antiga.
  - snapshot `output_panel::warning_entry`: a entrada mostra o marcador de aviso (`⚠`) na cor de aviso do tema, o texto no lugar do SQL e nenhuma contagem de linhas nem duração.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** O filtro do Output por aba mostra avisos só em "todas as abas". O modal de SQL completo abre o texto do aviso, e "ir para o erro" não faz nada numa entrada de aviso.
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(output): keep tunnel and server warnings as Output entries`.

---

### Task 3: `crate::fuzzy` para o autocomplete

**Modelo:** intermediário.

**Files:**
- Modify: `src/fuzzy.rs`
- Test: `src/fuzzy.rs`

**Interfaces:**
- Produces:
  - `pub struct Matcher`, com `Matcher::new(query: &str) -> Matcher`;
  - `Matcher::score(&mut self, candidate: &str) -> Option<u32>` (sem alocar por candidato: o `fold` vai para um buffer interno reaproveitado);
  - `Matcher::positions(&mut self, candidate: &str) -> Option<(u32, Vec<usize>)>` (índices **em chars** do candidato, da melhor correspondência);
  - `Matcher::is_empty(&self) -> bool`;
  - `score` e `rank` continuam com a mesma assinatura e passam a usar o `Matcher`;
  - início de palavra passa a valer também numa transição minúscula→maiúscula do candidato **original** (antes do `fold`): `customerId` com `ci` casa nos inícios.

- [ ] **Step 1: Escrever os testes**
  - `fuzzy::custid_matches_customer_id`: `score("custid", "customer_id")` é `Some`, maior que o de `"custodian_kind_id"`.
  - `fuzzy::camel_case_word_starts`: `ci` pontua mais em `customerId` que em `cityname`.
  - `fuzzy::positions_are_char_indices`: `positions("nm", "nome_ção_m")` dá índices de char (não de byte), com a pontuação igual à de `score`.
  - `fuzzy::matcher_equals_free_score`: para uma tabela de pares (consulta, candidato) dos testes existentes, `Matcher::new(q).score(c) == score(q, c)`.
  - Os testes atuais do módulo continuam passando sem mudança.
- [ ] **Step 2: Rodar** `cargo test fuzzy::` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(fuzzy): reusable matcher with match positions and camelCase word starts`.

---

### Task 4: Metadados em lote nos drivers

**Modelo:** intermediário (consultas de catálogo com teste de integração; a revisão confere as consultas nos três bancos).

**Files:**
- Modify: `src/db/types.rs`, `src/db/mod.rs`, `src/db/worker.rs`, `src/db/postgres.rs`, `src/db/mysql.rs`, `src/db/sqlite.rs`, `src/db/net.rs`, `src/db/testing.rs`, `src/ui/db_tree.rs` (só o necessário para o campo novo de `TableInfo`)
- Test: `tests/sqlite_driver.rs`, `tests/net_pg.rs`, `tests/net_mysql.rs`, `tests/worker.rs`

**Interfaces:**
- Produces:
  - `db::types`:
    - `pub struct TableColumns { pub table: String, pub columns: Vec<ColumnInfo> }`;
    - `TableInfo` ganha `pub partition_of: Option<String>` (o pai, só no PG).
  - `Session` (trait):
    - `async fn search_path(&mut self) -> Result<Vec<String>, DbError>`;
    - `async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError>`;
    - as duas seguem o mesmo `meta_begin`/`meta_end` dos outros métodos de metadados.
  - `MetadataRequest::SearchPath` e `MetadataRequest::Columns { schema: String }`; `MetadataResponse::SearchPath(Vec<String>)` e `MetadataResponse::Columns { schema: String, columns: Vec<TableColumns> }`.
  - Consultas:
    - **PG:**
      - `SELECT unnest(current_schemas(false))::text`;
      - colunas: o mesmo conteúdo do `COLUMNS_SQL` para todas as relações `r p f v m` do schema que não são partição (`NOT c.relispartition`), em `ORDER BY c.relname, a.attnum`;
      - `TABLES_SQL` ganha o pai de cada partição (`pg_inherits`) em `partition_of`.
    - **MySQL/MariaDB:**
      - `SELECT DATABASE()` (lista vazia quando `NULL`);
      - colunas de `information_schema.COLUMNS` (`TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY = 'PRI', EXTRA LIKE '%GENERATED%'`) com `ORDER BY TABLE_NAME, ORDINAL_POSITION`.
    - **SQLite:**
      - search path: `main`, `temp` (só se tiver tabelas) e os anexados, de `pragma_database_list` na ordem dele;
      - colunas: `SELECT m.name, p.name, p.type, p."notnull", p.pk, p.hidden FROM sqlite_schema m JOIN pragma_table_xinfo(m.name, ?1) p WHERE m.type IN ('table','view') AND m.name NOT LIKE 'sqlite\_%' ESCAPE '\'`, com `sqlite_schema` qualificado pelo schema (`"{schema}".sqlite_schema`, nome escapado);
      - **FK para a PK implícita:** em `table_fks`, `to` nulo → as colunas da PK do pai (`pragma_table_info(pai, schema)` com `pk > 0`, ordenadas por `pk`), e `rowid` se o pai não tem PK declarada.
  - `db::testing::FakeBehaviour`:
    - `.columns(schema, table, &[(name, type_name)])`: também faz a tabela aparecer em `list_tables` se não estiver lá;
    - `.foreign_key(fk: ForeignKey)`;
    - `.search_path(&[&str])`, com padrão `["public"]` no PG, `[]` no MySQL e `["main"]` no SQLite;
    - `.meta_hold(Arc<Notify>)`: segura toda resposta de metadados até um `notify_one` por resposta.
  - `db::testing::FakeServer::metadata_requests(&self) -> Vec<MetadataRequest>`: na ordem em que chegaram.

- [ ] **Step 1: Escrever os testes**
  - `sqlite_driver::schema_columns_lists_every_table_in_order`: duas tabelas e uma view → `TableColumns` em ordem de nome, colunas em ordem, PK e coluna gerada marcadas; e o mesmo num banco anexado (`ATTACH … AS aux`).
  - `sqlite_driver::fk_to_implicit_primary_key`: `create table p(a, b, primary key(a, b)); create table c(x, y, foreign key(x, y) references p)` → `to_columns == ["a", "b"]`. Pai sem PK → `["rowid"]`.
  - `sqlite_driver::search_path_main_and_attached`.
  - `net_pg::schema_columns_and_search_path` (nas versões 13 e 18):
    - schema `app` com tabela particionada `ev` e partições `ev_2026_01`/`ev_2026_02` → `schema_columns("app")` não tem as partições, e `list_tables` as tem com `partition_of == Some("ev")`;
    - `SET search_path` do papel com `ALTER ROLE … SET search_path = app, public` numa conexão nova → `["app", "public"]`.
  - `net_mysql::schema_columns_and_database` (nas quatro versões): colunas com `COLUMN_TYPE` (`varchar(20)`) e coluna gerada; `search_path` == `[db]` e, numa conexão sem database, `[]`.
  - `net_pg::metadata_unknown_branch` e `net_mysql::metadata_unknown_branch` (pendência do M4): o ramo `Unknown` de `meta_end` (erro de metadados depois de `meta_begin` numa sessão em modo manual com transação aberta) relata o erro sem fechar a transação do usuário; conferir no código qual condição leva a esse ramo e testar exatamente ela.
  - `worker::columns_and_search_path_requests`: com o fake, `LoadMetadata` de `SearchPath` e `Columns` chegam como `Metadata` com as respostas novas.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.** Esta task ainda não muda a assinatura de `LoadMetadata` (a geração entra na Task 5).
- [ ] **Step 4: Rodar** a lista do Global Constraints, com `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` → limpo.
- [ ] **Step 5: Commit e push** `feat(db): search path and whole-schema columns for autocomplete; resolve SQLite implicit FK targets`.

---

### Task 5: Cache com geração, estado por schema e `Catalog`

**Modelo:** forte (a geração protege contra respostas velhas, e os índices são o caminho quente do autocomplete).

**Files:**
- Modify: `src/metadata.rs`, `src/db/worker.rs`, `src/app/dbpanel.rs`, `src/ui/db_tree.rs`, `src/db/testing.rs` (se o fake montar eventos)
- Test: `src/metadata.rs`, `tests/worker.rs`, `src/ui/db_tree.rs`

**Interfaces:**
- Consumes: `MetadataResponse::SearchPath`/`Columns`, `TableColumns`, `TableInfo.partition_of` (Task 4).
- Produces:
  - `SessionCommand::LoadMetadata { generation: u64, request: MetadataRequest }` e `SessionEvent::Metadata { generation: u64, request, result }`. O worker só ecoa `generation`; todos os usos atuais são atualizados.
  - `metadata::LoadState { Pending, Loaded, Failed(String), NeedsLogin }` (`Clone`, `PartialEq`).
  - `MetadataCache`:
    - `generation(&self, key: &MetaKey) -> u64`, que começa em 0;
    - `apply(&mut self, key: &MetaKey, generation: u64, resp: MetadataResponse) -> bool`, que devolve `false` e não aplica quando `generation < self.generation(key)`; o `Databases` continua indo para a chave da conexão;
    - `clear(&mut self, key)` e `clear_conn(&mut self, conn)`, que esquecem os dados e **incrementam** a geração (a geração sobrevive);
    - `refresh(&mut self, key: &MetaKey) -> u64`, que incrementa a geração **sem** apagar dados e marca `Pending` os schemas que estavam `Loaded`; devolve a geração nova;
    - `schema_state(&self, key, schema: &str) -> Option<&LoadState>`;
    - `set_schema_state(&mut self, key, schema: &str, state: LoadState)`;
    - `search_path(&self, key) -> Option<&[String]>`;
    - `columns(&self, key, schema, table) -> Option<&[ColumnInfo]>`.

    O `apply` de `Columns` usa `Loaded` só quando `Tables`, `Columns` e `ForeignKeys` do schema chegaram. A regra fica num método privado `update_state`.
  - `metadata::Catalog<'a>`, construído com `Catalog::new(cache: &'a MetadataCache, key: &'a MetaKey, search_path: Option<&'a [String]>)`. Com `None`, usa o search path do cache, e o app passa o do MySQL (decisão 5). Métodos:
    - `search_path(&self) -> &[String]`;
    - `schemas(&self) -> &[SchemaInfo]` (vazio se não carregado);
    - `tables(&self, schema: &str) -> &[TableInfo]`;
    - `resolve_table(&self, schema: Option<&str>, name: &str) -> Option<&TableInfo>`: sem schema, procura no search path em ordem; nome exato primeiro, depois sem diferenciar caixa;
    - `columns(&self, schema: &str, table: &str) -> &[ColumnInfo]`;
    - `fks_from(&self, schema: &str, table: &str) -> impl Iterator<Item = &ForeignKey>`;
    - `fks_to(&self, schema: &str, table: &str) -> impl Iterator<Item = &ForeignKey>`, sobre as FKs de **todos** os schemas carregados da chave;
    - `state(&self, schema: &str) -> LoadState`, com `Pending` para o que não foi pedido;
    - `all_columns(&self) -> impl Iterator<Item = (&TableInfo, &ColumnInfo)>` (tabelas do search path, sem partições).

    Os índices (nome dobrado → posição, FKs por origem e por destino) são reconstruídos no `apply` da resposta correspondente, nunca na leitura.
  - O worker de metadados da árvore passa a enviar a geração atual; `on_meta_event` descarta respostas velhas (`apply` → `false`) sem avisar a árvore. A árvore usa as colunas de `Columns` quando existirem.

- [ ] **Step 1: Escrever os testes**
  - `metadata::stale_generation_is_dropped`: aplicar `Tables` com geração 0, `refresh` → 1; um `Tables` atrasado com geração 0 devolve `false` e não muda nada, e o de geração 1 aplica.
  - `metadata::refresh_keeps_data_until_replaced`: depois de `refresh`, `tables`/`columns` ainda respondem os dados antigos, e o estado é `Pending` até as três respostas novas chegarem.
  - `metadata::clear_bumps_generation`: `clear` esquece os dados e uma resposta com a geração de antes do `clear` é descartada.
  - `metadata::catalog_resolves_through_search_path`: `public.users` e `app.users`, search path `["app","public"]` → `resolve_table(None, "users")` é a de `app`; `resolve_table(None, "USERS")` também (sem diferenciar caixa depois do exato); `resolve_table(Some("public"), "users")` é a de `public`.
  - `metadata::fks_to_crosses_schemas`: FK de `sales.orders` para `public.customers` aparece em `fks_to("public", "customers")`.
  - `metadata::state_loaded_after_three_answers`.
  - `worker::metadata_echoes_generation`.
  - Os testes atuais de `db_tree` e de `metadata` são adaptados à assinatura nova sem perder asserções.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(metadata): generations, per-schema load state and an indexed Catalog view`.

---

### Task 6: Snippets — formato, embutidos e `snippets.toml`

**Modelo:** intermediário.

**Files:**
- Create: `src/snippets/mod.rs`, `src/snippets/parse.rs`, `src/snippets/builtin.rs`, `src/snippets/store.rs`
- Modify: `src/lib.rs`, `src/paths.rs` (só se precisar de um helper para o caminho), `src/i18n.rs`
- Test: nos próprios módulos

**Interfaces:**
- Produces (`crate::snippets`):
  - `pub struct Placeholder { pub index: u32, pub range: std::ops::Range<usize> }`: faixa em **chars** do texto expandido; `index` 0 = posição final.
  - `pub struct SnippetBody { pub text: String, pub placeholders: Vec<Placeholder> }`: placeholders ordenados por posição. Sem `$0` no corpo, um `Placeholder { index: 0, range: len..len }` é acrescentado.
  - `pub struct SnippetError { pub line: usize, pub message: String }` (`Display`).
  - `pub fn parse_body(src: &str) -> Result<SnippetBody, SnippetError>`:
    - aceita `$N`, `${N}`, `${N:padrão}` (padrão com placeholders aninhados) e `$0`;
    - escapes `\$`, `\}` e `\\`;
    - `$` seguido de algo que não é dígito nem `{` é literal;
    - `${` sem fechar é erro com a linha.
  - `impl SnippetBody { pub fn instantiate(&self, indent: &str, unit: &str) -> SnippetBody }`: a partir da segunda linha, prefixa `indent`; cada `\t` do corpo vira `unit`. As faixas são recalculadas.
  - `pub struct Snippet { pub prefix: String, pub description: String, pub body: SnippetBody, pub dialects: Vec<Dialect>, pub builtin: bool }`, com `Snippet::applies_to(&self, d: Dialect) -> bool` (lista vazia ou `Generic` = todos).
  - `pub fn builtins() -> Vec<Snippet>`, com os prefixos `sel selw selc cnt ins upd del cte join ljoin grp ord case`. Corpos:

    ```
    sel   SELECT ${2:*}\nFROM ${1:table}$0;
    selw  SELECT ${3:*}\nFROM ${1:table}\nWHERE ${2:condition}$0;
    selc  SELECT count(*)\nFROM ${1:table}$0;
    cnt   SELECT count(*)\nFROM ${1:table}\nWHERE ${2:condition}$0;
    ins   INSERT INTO ${1:table} (${2:columns})\nVALUES (${3:values})$0;
    upd   UPDATE ${1:table}\nSET ${2:column} = ${3:value}\nWHERE ${4:condition}$0;
    del   DELETE FROM ${1:table}\nWHERE ${2:condition}$0;
    cte   WITH ${1:name} AS (\n\t${2:SELECT 1}\n)\nSELECT ${3:*}\nFROM $1$0;
    join  JOIN ${1:table} ${2:t} ON $2.${3:id} = ${4:other}$0
    ljoin LEFT JOIN ${1:table} ${2:t} ON $2.${3:id} = ${4:other}$0
    grp   SELECT ${2:column}, count(*)\nFROM ${1:table}\nGROUP BY $2$0;
    ord   ORDER BY ${1:column} ${2:DESC}$0
    case  CASE\n\tWHEN ${1:condition} THEN ${2:value}\n\tELSE ${3:other}\nEND$0
    ```

    As descrições (en/pt-BR) ficam no i18n.
  - `pub struct SnippetStore`:
    - `SnippetStore::load(path: &Path) -> (SnippetStore, Option<String>)`: o aviso já vem localizado (`snippets.toml linha {line}: {msg}`). Arquivo ausente → só os embutidos, sem aviso. Erro de TOML ou de corpo → só os embutidos, com aviso.
    - `SnippetStore::builtin_only() -> SnippetStore`.
    - `for_dialect(&self, d: Dialect) -> impl Iterator<Item = &Snippet>`.
    - `get(&self, prefix: &str, d: Dialect) -> Option<&Snippet>`.

    Um `prefix` do usuário igual a um embutido substitui o embutido. Prefixos repetidos no arquivo: o último vence, sem aviso.
  - Formato TOML: `[[snippet]]` com `prefix`, `body`, `description` (opcional, vazio) e `dialects` (opcional: `"postgres"`, `"mysql"`, `"sqlite"`; outro valor é erro).

- [ ] **Step 1: Escrever os testes**
  - `parse::placeholders_and_defaults`: `"SELECT ${2:*} FROM ${1:t}$0"` → texto `SELECT * FROM t`, placeholders `{2: 7..8}`, `{1: 14..15}`, `{0: 15..15}`.
  - `parse::nested_and_mirrors`: `"${1:a ${2:b}} $1"` → texto `a b a`; `1` aparece duas vezes, `2` dentro do primeiro.
  - `parse::escapes_and_literal_dollar`: `"\\$1 costs $5 \\} $x"` → `$1 costs ` literal, `$5` é placeholder 5, `}` literal, `$x` literal.
  - `parse::unclosed_is_error_with_line`: `"a\n${1:b"` → `SnippetError { line: 2, .. }`.
  - `parse::implicit_final_position`.
  - `body::instantiate_indents_and_tabs`: o corpo do `cte` com indentação `"  "` e unidade `"    "` → linhas 2+ prefixadas e `\t` trocado, com as faixas certas.
  - `store::user_overrides_builtin_and_filters_dialect`.
  - `store::bad_file_keeps_builtins_with_warning`: TOML inválido e corpo inválido → `builtins()` inteiros e o aviso com a linha.
  - `builtin::all_builtins_parse`: todo embutido passa no `parse_body` e tem descrição nos dois idiomas.
- [ ] **Step 2: Rodar** `cargo test snippets::` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(snippets): TextMate-style snippet bodies, built-ins and snippets.toml`.

---

### Task 7: Analisador de contexto

**Modelo:** forte.

**Files:**
- Create: `src/sql/complete/mod.rs`, `src/sql/complete/context.rs`
- Modify: `src/sql/mod.rs`
- Test: `src/sql/complete/context.rs` (testes em submódulo `tests`, com um helper que lê `|` como cursor)

**Interfaces:**
- Produces (`crate::sql::complete::context`, reexportados em `complete`):
  - `pub fn analyze(stmt: &str, cursor: usize, dialect: Dialect) -> Context`: `cursor` em **bytes** dentro de `stmt`, que é o statement sob o cursor (`statement_at`). Nunca falha nem entra em pânico, e é O(tokens).
  - `pub struct Context { pub kind: ContextKind, pub prefix: Prefix, pub scope: Scope }`.
  - `pub struct Prefix`, com estes campos:
    - `pub text: String`: o identificador digitado até o cursor, sem aspas;
    - `pub quote: Option<char>`: aspas abertas pelo usuário, `"` ou `` ` ``;
    - `pub start: usize`: byte onde o identificador começa, incluindo a aspa;
    - `pub word_end: usize`: byte onde o identificador termina depois do cursor, para o `Tab`;
    - `pub qualifier: Vec<String>`: `a.b.` → `["a","b"]`, sem aspas.
  - `pub enum ContextKind`:
    - `None`;
    - `Keyword { statement_start: bool }`;
    - `TableName { schema: Option<String>, after_join: bool }`;
    - `ColumnOf { qualifier: Vec<String> }`;
    - `Expression { after_on: bool, clause: Clause }`;
    - `InsertColumns { table: TableRef }`.
  - `pub enum Clause { Select, Where, On, Having, GroupBy, OrderBy, Set, Returning, Values, FunctionArgs, Other }`.
  - `pub struct TableRef { pub schema: Option<String>, pub name: String }`.
  - `pub enum Source { Table(TableRef), Cte(String), Subquery(Vec<DerivedColumn>) }`.
  - `pub enum DerivedColumn { Named(String), Star(Option<String>) }`: `Star(Some(q))` é `q.*`.
  - `pub struct ScopeTable { pub source: Source, pub alias: Option<String>, pub level: usize, pub offset: usize }`: `level` 0 = nível do cursor e 1, 2… para fora; `offset` é o byte da referência no statement.
  - `pub struct Cte { pub name: String, pub columns: Vec<DerivedColumn> }`.
  - `pub struct Scope { pub tables: Vec<ScopeTable>, pub ctes: Vec<Cte>, pub select_aliases: Vec<String> }`: `tables` ordenadas por `level`, depois por `offset`.

  Regras (design §6.3):
  - `TableName` depois de `FROM`, `JOIN` (qualquer tipo; `after_join: true`), `UPDATE`, `INTO`, `TABLE`, `DESCRIBE`/`DESC` (no início do statement), `TRUNCATE [TABLE]` e `,` numa lista de `FROM`. Com prefixo qualificado (`app.`), `schema: Some("app")`.
  - Depois de uma referência completa (`FROM t |`, `FROM t x |`) vem `Keyword`. Depois de `AS` vem `None`.
  - `ColumnOf` para `q.` numa posição de expressão.
  - `InsertColumns` dentro do primeiro parêntese depois de `INSERT INTO t`.
  - O escopo considera o statement **inteiro**: o `FROM` depois do cursor entra.
  - Cada parêntese de subquery (`( SELECT`/`( WITH`) abre um nível. Parênteses de função ou de lista não abrem nível.
  - O `ORDER BY` enxerga os aliases da lista do `SELECT` em `select_aliases`.
  - Colunas derivadas: `AS x` → `x`; expressão simples `a.b` ou `b` → `b`; `*` → `Star(None)`; `t.*` → `Star(Some(t))`; expressões sem nome são ignoradas; `WITH x(a, b) AS` vence.
  - `None` quando o cursor está em string, comentário, número, ou logo depois de um identificador completo seguido de espaço onde só caberia outro nome novo.

- [ ] **Step 1: Escrever os testes** (helper `ctx("SELECT | FROM t", Dialect::Postgres)`)
  - `context::table_positions`: `FROM |`, `JOIN |` (`after_join`), `LEFT OUTER JOIN app.|` (`schema: Some("app")`), `UPDATE |`, `INSERT INTO |`, `FROM a, |`, `TRUNCATE TABLE |`.
  - `context::column_of_alias`: `SELECT o.| FROM orders o` → `ColumnOf { ["o"] }`, com `orders` com alias `o` no escopo.
  - `context::from_after_cursor_is_in_scope`.
  - `context::subquery_levels`: `SELECT * FROM a WHERE x IN (SELECT | FROM b)` → `b` no nível 0 e `a` no nível 1; a subquery com alias no `FROM` traz as colunas derivadas.
  - `context::cte_columns`: `WITH x AS (SELECT o.id, total AS t, count(*) FROM o) SELECT x.| FROM x` → CTE `x` com `[Named(id), Named(t)]`; `WITH x(a, b) AS (…)` → `[a, b]`; CTE que cita CTE.
  - `context::insert_columns`: `INSERT INTO app.t (a, |` → `InsertColumns { table: app.t }`.
  - `context::on_and_clauses`: `JOIN b ON |` (`after_on: true`, `On`), `WHERE |`, `GROUP BY |`, `ORDER BY |` com `select_aliases`, `UPDATE t SET |`.
  - `context::keyword_positions`: início do statement (`statement_start: true`), `FROM t |`.
  - `context::nothing_in_strings_comments_numbers`: `'abc|'`, `-- x|`, `/* | */`, `$$ a| $$` (PG), `12|`, `AS |`.
  - `context::quoted_prefix`: `SELECT "Ped|` → `quote: Some('"')` e `text: "Ped"`; MySQL `` `ord| `` → `` quote: Some('`') ``; `word_end` no fim de `cust|omer_id`.
  - `context::every_offset_of_corpus_never_panics` (Review Focus 4): corpus de ~20 statements bagunçados (sem fechar string, dollar-quote e parêntese; `;` em string; 5 subqueries aninhadas; texto não ASCII; vazio) × os quatro dialetos × todo offset que é fronteira de char → sem pânico.
- [ ] **Step 2: Rodar** `cargo test complete::context` → FAIL.
- [ ] **Step 3: Implementar.** Um passe nos tokens (`tokenize`) monta a pilha de níveis e as cláusulas; o cursor é localizado pelo token que o contém ou o precede. Sem regex, sem recursão sem limite (profundidade máxima de níveis: 64, além disso trata como texto).
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(complete): token-based completion context with scopes, CTEs and subqueries`.

---

### Task 8: Alias e cláusulas de JOIN pelas FKs

**Modelo:** forte.

**Files:**
- Create: `src/sql/complete/alias.rs`, `src/sql/complete/joins.rs`, `src/sql/complete/dialect.rs` (só a parte de aspas nesta task: `needs_quotes`/`quote_ident`)
- Test: nos próprios módulos

**Interfaces:**
- Consumes: `Context`, `Scope`, `ScopeTable` (Task 7); `Catalog::fks_from`/`fks_to`/`resolve_table`/`search_path` (Task 5).
- Produces:
  - `alias::generate(table: &str, taken: &[&str]) -> String`. São iniciais das palavras (separadas por `_`, espaço ou transição camelCase), em minúsculas. Se colidir (sem diferenciar caixa) com `taken` ou com uma palavra reservada do lexer (`KEYWORDS`), acrescenta a próxima letra da última palavra; esgotadas as letras, um número a partir de 2.
  - `dialect::needs_quotes(name: &str, d: Dialect) -> bool`. É `true` quando o nome:
    - é palavra reservada;
    - tem caractere fora de `[a-z0-9_]` (no PG, também maiúsculas);
    - começa com dígito;
    - está vazio.

    No MySQL e no SQLite as maiúsculas não pedem aspas.
  - `dialect::quote_ident(name: &str, d: Dialect) -> Cow<'_, str>`: `"…"` (PG, SQLite, Generic) ou `` `…` `` (MySQL), dobrando a aspa interna; sem aspas quando `!needs_quotes`.
  - `pub struct JoinSuggestion { pub label: String, pub text: String, pub detail: String }`: `text` é o que se insere; `detail` é o nome da FK, ou `from_table → to_table`.
  - `joins::join_clauses(ctx: &Context, cat: &Catalog, d: Dialect) -> Vec<JoinSuggestion>`. Gera `X x ON x.c1 = a.c1 AND …` para cada FK entre uma tabela do escopo de nível 0 e outra tabela, nos dois sentidos e com autorrelação. Ordem:
    - primeiro a tabela de maior `offset` (a citada por último);
    - dentro dela, "de T para X" antes de "de X para T";
    - depois, a ordem das FKs.

    `X` é qualificado com o schema quando `cat.resolve_table(None, X)` não é ele, e os nomes saem com `quote_ident`. Os aliases já usados no statement, mais os nomes das tabelas do escopo, entram em `taken`.
  - `joins::on_conditions(ctx: &Context, cat: &Catalog, d: Dialect) -> Vec<JoinSuggestion>`: para `JOIN X x ON |`, as condições de FK entre a tabela recém-juntada (a de maior `offset` no nível 0) e as demais, sem a parte `X x ON`.

- [ ] **Step 1: Escrever os testes** (catálogo montado com `MetadataCache::apply`)
  - `alias::initials_and_collisions`:
    - `order_items` → `oi`;
    - `customerAddress` → `ca`;
    - `customers` com `["c"]` tomado → `cu`;
    - `t` com `["t"]` tomado → `t2`;
    - `on_hold` → não `oh`, se `oh` colidir, e nunca `on`.
  - `dialect::quotes`: PG `Pedido` → `"Pedido"`, `order` → `"order"`, `ação` → `"ação"`, `my table` → `"my table"`, `a"b` → `"a""b"`; MySQL `order` → `` `order` ``, `Pedido` → `Pedido`.
  - `joins::both_directions`: `orders.customer_id → customers.id`.
    - `SELECT * FROM orders o JOIN |` → primeiro `customers c ON c.id = o.customer_id`;
    - `FROM customers c JOIN |` → `orders o ON o.customer_id = c.id`.
  - `joins::composite_and_self_reference`: FK `(a, b)` → `… ON x.a = t.a AND x.b = t.b`; `employees.manager_id → employees.id` → `employees e2 ON e2.id = e.manager_id` (alias não colide).
  - `joins::last_cited_first`: `FROM a JOIN b ON … JOIN |` → as FKs de `b` vêm antes das de `a`.
  - `joins::cross_schema_is_qualified`: FK para `billing.invoices` com search path `["public"]` → `billing.invoices i ON …`.
  - `joins::on_conditions_after_on`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(complete): foreign-key JOIN clauses and generated aliases`.

---

### Task 9: Candidatos, ordem e inserção

**Modelo:** forte.

**Files:**
- Create: `src/sql/complete/candidates.rs`, `tests/complete_bench.rs`
- Modify: `src/sql/complete/dialect.rs` (palavras-chave e funções por dialeto), `src/sql/complete/mod.rs`
- Test: `src/sql/complete/candidates.rs`, `tests/complete_bench.rs`

**Interfaces:**
- Consumes: Tasks 3, 5, 6, 7 e 8.
- Produces (`crate::sql::complete`):
  - `pub enum ItemKind { Keyword, Function, Schema, Table, View, Column, Alias, Join, Snippet }`, com `ItemKind::letter(self) -> char` (`k f s t v c a j +`).
  - `pub enum Insertion { Text { text: String, cursor: usize }, Snippet(String) }`: no `Text`, `cursor` é o offset em chars dentro de `text`; o `Snippet` carrega o prefixo do snippet.
  - `pub struct Item { pub label: String, pub kind: ItemKind, pub detail: String, pub insertion: Insertion, pub positions: Vec<usize> }`: `positions` em chars de `label`, para o destaque.
  - `pub enum MetaStatus { Ready, Loading, NeedsLogin, Failed }`.
  - `pub enum KeywordCase { Preserve, Upper, Lower }` (`Deserialize` em minúsculas, padrão `Preserve`).
  - `pub struct Request<'a>`, com estes campos:
    - `pub context: &'a Context`;
    - `pub catalog: Option<&'a Catalog<'a>>`;
    - `pub snippets: &'a SnippetStore`;
    - `pub dialect: Dialect`;
    - `pub keyword_case: KeywordCase`;
    - `pub manual: bool`.
  - `pub struct Completion { pub items: Vec<Item>, pub status: MetaStatus }`: `status` resume os schemas que o contexto precisava.
  - `pub fn complete(req: &Request) -> Completion`, que faz:
    - monta os candidatos por faixa (design §6.4): JOIN/ON → alias e colunas do escopo → tabelas do search path → snippets → funções → palavras-chave → o resto;
    - filtra com `fuzzy::Matcher` pelo `prefix.text`;
    - ordena por faixa, depois prefixo exato (sem caixa), depois pontuação, depois nome mais curto, depois alfabética;
    - corta em **200**.

    Colunas de todas as tabelas (sem tabela no escopo, numa `Expression`) só entram com prefixo ≥ **2** chars. Snippets entram só em `Keyword` e em `Expression` com `clause: Other`, e só os que `applies_to(dialect)`.
  - `pub fn render_insertion(item: &Item, ctx: &Context, d: Dialect, case: KeywordCase) -> Insertion`. É chamada dentro de `complete`; o resultado vai em `item.insertion`:
    - nomes com `quote_ident`, ou sem a aspa de abertura quando `ctx.prefix.quote` já a tem (fecha a aspa);
    - coluna ambígua no escopo vira `alias.coluna`;
    - função sai como `nome()` com `cursor` dentro dos parênteses;
    - palavra-chave segue `Preserve`: a caixa do primeiro caractere do prefixo; prefixo vazio → maiúsculas.
  - `dialect::keywords(d: Dialect) -> &'static [&'static str]` e `dialect::functions(d: Dialect) -> &'static [(&'static str, &'static str)]` (nome, detalhe curto). São listas estáticas, por dialeto, com as funções embutidas mais usadas: agregação, texto, data, JSON e condicionais. Cada dialeto tem pelo menos 40 funções, e as palavras-chave cobrem as cláusulas do analisador.

- [ ] **Step 1: Escrever os testes**
  - `complete::tables_after_from`: `FROM |` → tabelas do search path, depois schemas; views com `ItemKind::View`; partições ausentes.
  - `complete::columns_of_alias_with_detail`: `SELECT c.| FROM customers c` → colunas de `customers`, `detail` com o tipo e o nome da tabela.
  - `complete::custid_finds_customer_id` (busca aproximada) e `complete::exact_prefix_beats_fuzzy`.
  - `complete::band_order`: em `SELECT | FROM orders o`, a ordem é colunas de `orders` e `o` → funções → palavras-chave.
  - `complete::join_suggestions_first`: depois de `JOIN`, os itens `Join` vêm antes das tabelas.
  - `complete::all_columns_need_two_chars`: `SELECT n|` sem `FROM` → nenhuma coluna; `SELECT na|` → colunas de todas as tabelas, abaixo de funções e palavras-chave.
  - `complete::insertion_quotes_by_dialect` (Review Focus 3): `"Pedido"` no PG, `` `order` `` no MySQL, completar dentro de `"Ped|` gera `Pedido"`.
  - `complete::ambiguous_column_is_qualified`: `id` em duas tabelas do escopo → `o.id`.
  - `complete::function_inserts_parens` e `complete::keyword_case_follows_prefix`.
  - `complete::snippets_listed_in_keyword_positions`: `sel|` no início → `sel` e `selw` marcados `Snippet`; dentro de `WHERE` não aparecem.
  - `complete::status_reflects_schema_state`: `Pending` → `Loading`, `NeedsLogin`, `Failed`; sem catálogo (aba sem conexão) → palavras-chave, funções e snippets com `Ready`.
  - `complete::cap_at_200`.
  - `complete_bench::ten_thousand_tables_under_budget` (`#[ignore]`): catálogo de 10 000 tabelas × 20 colunas, contextos `FROM cu|`, `SELECT na|` sem `FROM`, `SELECT o.| FROM t0001 o` → cada `complete` < 5 ms (média de 50, em release: `cargo test --release --test complete_bench -- --ignored`).
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints e o bench em release → limpo e dentro do orçamento.
- [ ] **Step 5: Commit e push** `feat(complete): ranked completion items with dialect-aware insertion`.

---

### Task 10: Marcas no buffer e sessão de snippet

**Modelo:** forte.

**Files:**
- Modify: `src/editor/buffer.rs`, `src/editor/mod.rs`
- Create: `src/editor/snippet.rs`
- Test: `src/editor/buffer.rs`, `src/editor/snippet.rs`

**Interfaces:**
- Consumes: `SnippetBody`, `Placeholder` (Task 6).
- Produces:
  - `editor::buffer`:
    - `pub struct MarkId`;
    - `pub enum Gravity { Left, Right }`;
    - `Buffer::add_mark(&mut self, char_idx: usize, g: Gravity) -> MarkId`;
    - `Buffer::mark(&self, id: MarkId) -> Option<usize>`;
    - `Buffer::remove_mark(&mut self, id: MarkId)`.

    Regras: uma inserção exatamente na marca mantém a marca `Left` antes do texto e move a `Right` para depois dele; uma remoção que cobre a marca a leva ao início da remoção. Vale nas edições, no desfazer e no refazer (`edit` e `apply_swap`). Marcas não entram no histórico de desfazer.
  - `editor::snippet`:
    - `pub struct SnippetSession`;
    - `pub enum SessionStep { Moved, Finished }`;
    - `SnippetSession::start(buf: &mut Buffer, replace: std::ops::Range<usize>, body: &SnippetBody) -> SnippetSession`: `replace` é em chars. Abre um grupo de desfazer (decisão 7), troca `replace` pelo texto, cria marcas (início `Right`, fim `Left`; o fim de um placeholder vazio também `Right`) e seleciona o padrão do primeiro placeholder de índice ≥ 1 (ou vai ao `$0` e termina, se não houver nenhum).
    - `next(&mut self, buf: &mut Buffer) -> SessionStep` e `prev(&mut self, buf: &mut Buffer) -> SessionStep`: seleção = placeholder inteiro. No último, `next` vai ao `$0`, fecha o grupo e devolve `Finished`.
    - `after_edit(&mut self, buf: &mut Buffer) -> bool`: copia o texto do placeholder ativo para os espelhos, dentro do grupo. Devolve `false` (e fecha o grupo) se o cursor saiu da área do snippet ou se o texto do snippet foi desfeito além da expansão (marca de início = marca de fim, com o corpo não vazio).
    - `end(self, buf: &mut Buffer)`: fecha o grupo e remove as marcas.
    - `ranges(&self, buf: &Buffer) -> Vec<(std::ops::Range<usize>, bool)>`: as faixas em chars e se é a ativa, para o desenho.
    - `final_text(&self, buf: &Buffer) -> (String, usize)`: o texto atual do snippet e o cursor relativo, para o `.` do vim (Task 13).

- [ ] **Step 1: Escrever os testes**
  - `buffer::marks_follow_edits`: marca `Left`/`Right` na posição de uma inserção, antes e depois; remoção cobrindo a marca.
  - `buffer::marks_follow_undo_redo`: depois de `undo`/`redo`, as marcas voltam às posições que acompanham o texto.
  - `snippet::expand_selects_first_placeholder`: `sel` → `SELECT *\nFROM table;` com `table` selecionado (placeholder 1 vem antes do 2 na ordem de navegação, mesmo depois no texto).
  - `snippet::typing_replaces_default_and_tab_moves`: `insert_str("users")` troca `table`; `next` seleciona `*`; `next` vai ao `$0` e devolve `Finished`.
  - `snippet::prev_goes_back`.
  - `snippet::mirrors_follow`: o `cte` (`$1` espelhado) → digitar `x` no 1 muda o `FROM x` final.
  - `snippet::session_ends_when_cursor_leaves`.
  - `snippet::undo_after_session_removes_whole_snippet`: um `undo` volta ao texto de antes da expansão.
  - `snippet::indentation_applied`: expandir numa linha com 4 espaços de indentação, depois de `instantiate`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(editor): buffer marks and live snippet placeholders`.

---

### Task 11: Estado da lista e o widget

**Modelo:** intermediário.

**Files:**
- Create: `src/editor/completion.rs`, `src/ui/completion_popup.rs`
- Modify: `src/editor/mod.rs`, `src/ui/mod.rs`, `src/ui/theme.rs` (cores, se faltar alguma), `src/editor/view.rs` (desenhar as faixas de placeholder), `src/i18n.rs`
- Test: nos próprios módulos (snapshots `insta` com `TestBackend`)

**Interfaces:**
- Consumes: `Item`, `ItemKind`, `MetaStatus` (Task 9); `SnippetSession::ranges` (Task 10).
- Produces:
  - `editor::completion::CompletionState`, com estes campos:
    - `pub items: Vec<Item>`;
    - `pub selected: usize`;
    - `pub scroll: usize`;
    - `pub replace_start: usize`: char do início do prefixo no buffer;
    - `pub status: MetaStatus`;
    - `pub manual: bool`;
    - `pub empty_until: Option<Instant>`: `nenhuma sugestão` mostrado até esse instante.

    Métodos:
    - `CompletionState::move_by(&mut self, delta: isize)`, que dá a volta;
    - `page(&mut self, delta: isize)` (10 por página, sem volta);
    - `selected_item(&self) -> Option<&Item>`;
    - `replace_items(&mut self, items: Vec<Item>, status: MetaStatus)`: mantém selecionado o mesmo `label`, se ainda existir, senão o primeiro.

    A rolagem mantém o selecionado visível (10 linhas).
  - `ui::completion_popup::popup_rect(cursor: (u16, u16), area: Rect, rows: u16, width: u16) -> Rect`: abaixo do cursor; acima se não couber; deslocada para a esquerda para caber; nunca fora de `area`.
  - `ui::completion_popup::CompletionPopup<'a> { pub state: &'a CompletionState, pub theme: &'a Theme }` (`Widget`). Desenho:
    - borda arredondada e `Clear` embaixo;
    - por linha: letra do tipo colorida, `label` com `positions` em destaque e `detail` alinhado à direita em cor apagada, truncado com `…`;
    - largura de **30** a **60**, conforme o maior `label + detail`;
    - rodapé na borda de baixo: `i/n` e, se `status ≠ Ready`, o texto do estado (`carregando…`, `metadados: Ctrl+Space para conectar` ou `metadados: erro`);
    - sem itens e com `empty_until`: uma linha `nenhuma sugestão`.
  - `EditorView` ganha `pub snippet_ranges: &'a [(Range<usize>, bool)]`: faixas de placeholder em chars, com fundo sutil e a ativa sublinhada.

- [ ] **Step 1: Escrever os testes**
  - `completion::move_wraps_and_page_clamps`, `completion::replace_items_keeps_selection`.
  - `completion_popup::rect_below_above_and_shifted`: cursor no fim da área → acima; cursor na coluna 75 de 80 → deslocada; área de 80×24.
  - snapshots `completion_popup::list_below`, `completion_popup::list_above_with_loading_footer`, `completion_popup::needs_login_footer`, `completion_popup::narrow_80x24`, `completion_popup::no_suggestions`.
  - snapshot `view::snippet_placeholders_highlighted`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(ui): completion popup and snippet placeholder highlighting`.

---

### Task 12: Metadados do autocomplete no app

**Modelo:** forte (concorrência entre workers, túnel compartilhado e senhas).

**Files:**
- Create: `src/app/completion.rs` (a parte de metadados; a Task 13 acrescenta a de teclas)
- Modify: `src/db/mod.rs` (`ConnectContext.interactive`), `src/ssh/tunnel/mod.rs` (`lease_existing`), `src/ssh/error.rs` (`NotEstablished`), `src/app/mod.rs`, `src/app/dbpanel.rs`, `src/app/exec.rs`, `src/app/tx.rs`, `src/app/keys.rs` (ações da paleta), `src/config/settings.rs` (`[completion]`), `src/db/testing.rs` (o túnel falso respeita `lease_existing`), `src/i18n.rs`
- Test: `tests/completion_flow.rs` (novo), `src/config/settings.rs`, `src/ssh/tunnel/mod.rs`

**Interfaces:**
- Consumes: Tasks 2, 4, 5, 6 e 9.
- Produces:
  - `ConnectContext` ganha `pub interactive: bool`: `true` em `headless` e no `connect_ctx` atual, e `App::quiet_ctx()` dá `false`. Em `open_session`, uma conexão com `ssh` e `!interactive` usa `Tunnels::lease_existing(&self, cfg: &ConnectionConfig) -> Result<TunnelLease, SshError>`, que devolve `SshError::NotEstablished` quando não há túnel pronto e não perdido para a chave do `cfg`, sem nada de E/S.
  - `app::completion::needs_login(e: &DbError) -> bool`: `needs_password(e)` ou `DbError::Ssh` com `NotEstablished`.
  - O worker de metadados guarda se é interativo: `meta: HashMap<MetaKey, MetaWorker>`, com `MetaWorker { handle: SessionHandle, interactive: bool, connected: bool }`. Um pedido interativo (árvore, seletor, `Ctrl+Space`, recarga) para uma chave cujo worker é silencioso e ainda não conectou fecha esse worker e abre um interativo, reenviando os pedidos não respondidos.
  - `App::ensure_completion_metadata(&mut self, tab_id: u64, trigger: Trigger)`, com `pub enum Trigger { Explicit, Implicit }`. Para a `MetaKey` da aba:
    - pede `SearchPath` (exceto no MySQL, onde vem da aba: decisão 5) e `Schemas`;
    - quando o search path chega, pede `Tables`, `Columns` e `ForeignKeys` de cada schema dele que não esteja `Loaded`/`Pending`, marcando `Pending`;
    - com `Implicit`, o worker é silencioso; um erro `needs_login` marca `NeedsLogin` em todos os schemas pendentes, sem modal e sem mensagem;
    - com `Explicit`, segue o fluxo interativo atual (diálogo de senha, perguntas SSH).

    Gatilhos (design §6.2):
    - `Explicit`: depois de escolher conexão ou database no seletor, `Ctrl+Space` sem metadados prontos, "Recarregar metadados";
    - `Implicit`: o `Connected` da sessão da aba, abrir o app com abas restauradas (só a ativa) e ativar uma aba.
  - `App::ensure_schema(&mut self, key: &MetaKey, schema: &str, trigger: Trigger)`, para `outro.`. Chamada pela Task 13 quando a `Completion` mostra o schema como não pedido.
  - Falha de metadados (`Failed`): uma entrada de aviso no Output (`metadados de {schema}: {msg}`), uma vez por geração, via `record_notice` (Task 2).
  - DDL: quando um statement termina `Done` com `StatementKind::Ddl` numa aba, `cache.refresh(key)` e um pedido novo de cada schema que estava carregado, no worker atual, sem fechá-lo. Em transação manual, a aba guarda `ddl_pending: bool` e a recarga acontece no `TxDone` de `Commit` (e o rollback zera a marca).
  - `Action::ReloadMetadata` (paleta, recarrega a `MetaKey` da aba ativa: `Explicit`) e `Action::ReloadSnippets` (relê `snippets.toml` com `SnippetStore::load`; aviso no Output se houver). `App` guarda `snippets: SnippetStore` (lido em `App::new` a partir de `config_dir/snippets.toml`).
  - `Settings.completion: CompletionSettings { auto_open: bool, auto_open_delay: Duration, keyword_case: KeywordCase }`, lido de `[completion]` com `auto_open_delay_ms` de 0 a 1000, padrões `true`, 60 ms e `preserve`. Valor fora da faixa → erro, e a regra atual do `config.toml` vale.
  - `App::completion_catalog(&self, tab_id: u64) -> Option<(MetaKey, Option<Vec<String>>)>`: a chave e o search path a aplicar (`Some` só no MySQL), para a Task 13 montar a `Catalog`.

- [ ] **Step 1: Escrever os testes** (`tests/completion_flow.rs`)
  - `completion_flow::picking_connection_loads_search_path_schemas`: fake PG com `search_path(["app","public"])` → depois do seletor, `metadata_requests` tem `SearchPath`, `Schemas`, e `Tables`/`Columns`/`ForeignKeys` de `app` e de `public`, e nenhum outro schema.
  - `completion_flow::implicit_load_never_prompts` (Review Focus 2): conexão com senha fora do keyring, sessão restaurada → nenhum modal, estado `NeedsLogin`. `Ctrl+Space` não é testado aqui.
  - `completion_flow::ctrl_space_asks_for_password`: a mesma situação; `App::ensure_completion_metadata(tab, Trigger::Explicit)` abre o diálogo de senha, e responder carrega os schemas.
  - `completion_flow::ssh_quiet_load_never_starts_a_tunnel`: túnel falso com uma pergunta (`FakeSsh { prompts: [passphrase] }`). A carga implícita não estabelece túnel (`establishments() == 0`) e marca `NeedsLogin`; depois um `F5` na aba faz a pergunta normalmente (não é recusada) e, ao conectar, a carga implícita completa.
  - `completion_flow::interactive_request_replaces_quiet_worker`: a árvore expande uma conexão enquanto o worker silencioso ainda conecta → o silencioso é fechado e os pedidos dele são reenviados ao novo.
  - `completion_flow::typing_while_metadata_loads_never_waits` (Review Focus 1): `meta_hold` segurando as respostas → teclas no editor são processadas, com estado `Pending`; soltar → `Loaded`.
  - `completion_flow::reload_drops_stale_answers`: com uma resposta presa, "Recarregar metadados" e depois soltar a resposta velha → não aplicada; a nova aplica.
  - `completion_flow::ddl_refreshes_schema`: `create table novo(...)` executado com sucesso → novo pedido de `Tables`/`Columns`/`ForeignKeys`, sem fechar o worker; em modo manual, só depois do `Commit`.
  - `completion_flow::mysql_search_path_is_the_tab_database`: fake MySQL, aba com database `shop` → nenhum pedido `SearchPath`, e carga de `shop`.
  - `completion_flow::metadata_failure_noted_once`.
  - `completion_flow::reload_snippets_reads_file`.
  - `settings::completion_section`: padrões, valores válidos, `auto_open_delay_ms = 5000` → erro.
  - `tunnel::lease_existing_needs_ready_tunnel`.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints, com `scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` → limpo.
- [ ] **Step 5: Commit e push** `feat(app): background completion metadata that never prompts implicitly`.

---

### Task 13: Teclas, abertura automática, aceitar e snippets no app

**Modelo:** forte (vim, `.`/`u` e a ordem das teclas).

**Files:**
- Modify: `src/app/completion.rs`, `src/app/mod.rs` (`editor_key`, `next_wakeup`, `poll_timers`, Tick), `src/app/vim.rs`, `src/editor/vim/mod.rs` (`RecKey`, `record_edit`, pausa), `src/app/draw.rs` (lista e faixas), `src/app/tabs.rs` (estado por aba), `src/main.rs` (espera do laço)
- Test: `tests/completion_flow.rs`, `tests/vim_flow.rs`, `src/editor/vim/tests.rs`

**Interfaces:**
- Consumes: Tasks 9 a 12.
- Produces:
  - `EditorTab` ganha `pub completion: Option<CompletionState>`, `pub completion_due: Option<Instant>` e `pub snippet: Option<SnippetSession>`.
  - `App::next_wakeup(&self) -> Option<Instant>` e `App::poll_timers(&mut self, now: Instant)`. O `Tick` chama `poll_timers(Instant::now())`, e o laço de `main.rs` espera `min(POLL, wakeup − agora)`.
  - `Vim`:
    - a gravação passa a `Vec<RecKey>`, com `pub enum RecKey { Key(KeyEvent), Edit { before: usize, after: usize, text: String, cursor: usize } }`, que no replay apaga `before` chars antes do cursor e `after` depois, insere `text` e põe o cursor em `cursor` chars do início de `text`;
    - `Vim::record_edit(&mut self, before: usize, after: usize, text: &str, cursor: usize)`;
    - `Vim::set_recording_paused(&mut self, paused: bool)`: teclas não são gravadas enquanto pausada.
  - Ordem das teclas no editor (padrão e insert do vim), antes do keymap:
    1. Lista aberta: as teclas da tabela do design §6.6.
    2. Sessão de snippet: `Tab`/`Shift+Tab` andam entre os placeholders.
    3. `Ctrl+Space`/`Ctrl+@` abre a lista (`manual`). No insert do vim, `Ctrl+N`/`Ctrl+P` com a lista fechada também abrem.
    4. `Tab` com o texto antes do cursor igual a um prefixo de snippet expande.
    5. O keymap normal.

    Depois de uma tecla que digitou um caractere de identificador ou `.` (não colagem, não desfazer, não movimento), `completion_due = now + auto_open_delay`, se `auto_open`. Com a lista aberta, a tecla digitada recalcula na hora. Caractere que não é de identificador fecha a lista e é digitado.
  - Aceitar:
    - substitui `replace_start..cursor`, ou `..word_end` no `Tab`, pelo `Insertion::Text`, com o cursor em `cursor`;
    - no padrão, é um passo de desfazer próprio;
    - no vim, vai dentro do insert, com `record_edit(before = chars do prefixo, after = chars apagados depois do cursor, text, cursor)`.

    `Insertion::Snippet` expande com `SnippetSession::start`; no vim, `set_recording_paused(true)`.
  - Fim de sessão de snippet no vim (qualquer causa, inclusive o `Esc` que sai do insert, tratado **antes** de passar o `Esc` ao vim): `record_edit(before = prefixo, after = 0, text = final_text, cursor)` e `set_recording_paused(false)`.
  - Fecham a lista: sair do insert, trocar de aba, o foco sair do editor, abrir modal, clicar, `←`/`→`/`Home`/`End`.
  - Encerram a sessão de snippet (`SnippetSession::end`): sair do insert (vim), `Esc` com a lista fechada (padrão), trocar de aba, e `after_edit` devolvendo `false` (chamado depois de toda tecla que mudou o buffer ou moveu o cursor). Teste `completion_flow::snippet_session_ends_on_esc_and_tab_switch`.
  - Lista vazia: só aparece com `manual` (`nenhuma sugestão` por 1,5 s).
  - Um item de schema não carregado (`outro.`) chama `ensure_schema(…, Trigger::Implicit)`; com `manual`, `Explicit`.

- [ ] **Step 1: Escrever os testes**
  - `completion_flow::auto_opens_after_delay`: digitar `SELECT * FROM cu` → nada aberto antes de `poll_timers(now + 59 ms)`; aberto depois de `now + 61 ms`, com `customers` primeiro.
  - `completion_flow::paste_and_undo_do_not_open`.
  - `completion_flow::enter_accepts_tab_replaces_word`: `cust|omer` + `Tab` em `customer_id` → `customer_id` sem sobra; `Enter` com a lista aberta aceita; com a lista fechada, `Enter` quebra linha.
  - `completion_flow::esc_closes_list_only` (padrão).
  - `completion_flow::ctrl_p_is_palette_when_closed`.
  - `completion_flow::join_clause_accepted`: fake com FK → `FROM orders o JOIN ` + `Ctrl+Space` + `Enter` → `JOIN customers c ON c.id = o.customer_id`.
  - `completion_flow::snippet_prefix_tab_expands_and_navigates`: `sel` + `Tab` (lista fechada) → snippet com `table` selecionado; digitar `users`, `Tab`, digitar `id`, `Tab` → `SELECT id\nFROM users;` e sessão encerrada.
  - `completion_flow::list_tab_inside_snippet_accepts_item`: dentro do placeholder `table`, a lista aberta → `Tab` aceita a tabela e a sessão continua.
  - `completion_flow::vim_keys_follow_design` (Review Focus 5):
    - no insert, `Esc` com a lista aberta fecha só a lista e continua em insert; o segundo `Esc` vai a normal;
    - `Ctrl+N`/`Ctrl+P` andam com a lista aberta; `Ctrl+Y` aceita; `Ctrl+E` fecha;
    - `Ctrl+N` com a lista fechada abre;
    - `Ctrl+P` com a lista fechada no modo normal abre a paleta.
  - `completion_flow::vim_dot_repeats_accepted_item_and_snippet` (Review Focus 5):
    - `ciw` + `cu` + `Enter` em `customers` + `Esc`, e `.` noutra palavra → `customers`;
    - `o` + `sel` + `Tab` + `users` + `Tab` + `Esc`, e `.` → outra linha `SELECT *\nFROM users;`;
    - `u` desfaz o insert inteiro.
  - `completion_flow::list_closes_on_tab_switch_and_focus`.
  - `completion_flow::needs_login_footer_and_ctrl_space_asks`: integração com a Task 12 pela tecla real.
  - `vim::tests::rec_key_edit_replays`: unitário do replay de `RecKey::Edit`.
  - snapshot `app::completion_popup_in_editor`: a lista desenhada sobre o editor na posição do cursor, com a borda do editor intacta.
- [ ] **Step 2: Rodar** → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4: Rodar** a lista do Global Constraints → limpo.
- [ ] **Step 5: Commit e push** `feat(app): DataGrip-style completion keys, auto-open and snippets in both keymaps`.

---

### Task 14: Verificação manual e documentação

**Modelo:** intermediário (o roteiro manual é seguido à risca; problema encontrado vira correção numa task nova e enxuta).

**Files:**
- Modify:
  - `README.md`, `docs/README.pt-BR.md`, `CHANGELOG.md`, `docs/ARCHITECTURE.md`, `CONTRIBUTING.md`;
  - `docs/superpowers/plans/2026-11-28-m1-followups.md`, `2026-12-01-m4-followups.md` e `2026-12-02-m5-followups.md`: marcar resolvido item a item, como nos marcos anteriores;
  - `docs/superpowers/plans/2026-11-28-roadmap.md` (M6 ✔);
  - `docs/superpowers/specs/2026-12-02-m6-autocomplete-snippets-design.md`: status implementado e emendas.
- Create: `docs/superpowers/plans/2026-12-XX-m6-followups.md` (só se houver pendências novas; data do dia)

- [ ] **Step 1: Verificação manual no tmux.**

  Preparação:
  - `DATABASETUI_HOME=$(mktemp -d)`;
  - os bancos da compose (`scripts/it.sh pg18 mysql84` deixa os containers de pé), com um schema de exemplo: `customers`, `orders`, `order_items` com FKs, uma tabela `"Pedido"`, um schema `billing` com FK cruzada e uma tabela particionada no PG;
  - `tmux new-session -d -x 120 -y 40 'cargo run --release'`, usando `send-keys`/`capture-pane -p`.

  Roteiro (no modo vim e no padrão):
  - escolher a conexão PG → digitar `select * from cu` → a lista aparece em ~60 ms com `customers`;
  - `select c.| from customers c` → colunas com tipo;
  - `from orders o join` + `Ctrl+Space` → `customers c ON c.id = o.customer_id` primeiro; aceitar;
  - `"Ped` → completa `"Pedido"`;
  - `sel` + `Tab` → navegar e preencher;
  - `.` e `u` no vim;
  - `create table nova(id int)` + `F5` → `from no` sugere `nova`;
  - MySQL: aba com database `shop` → tabelas de `shop`; `outro_db.` → carrega o outro;
  - sair e reabrir com a senha fora do keyring → nenhum modal; rodapé `metadados: Ctrl+Space para conectar`; `Ctrl+Space` pergunta;
  - rodar o bench: `cargo test --release --test complete_bench -- --ignored` → dentro do orçamento.
- [ ] **Step 2: Atualizar a documentação.**
  - **README (en e pt-BR):**
    - status "milestone M6";
    - seção "Autocomplete and snippets": gatilhos, teclas nos dois esquemas, `[completion]`, `snippets.toml` (formato, exemplo e lista dos embutidos), recarga de metadados;
    - limitações novas: `SET search_path`, `ATTACH` e `USE` na aba não mudam as sugestões; uma conexão com senha ou túnel só carrega metadados sozinha depois de conectar uma vez;
    - roteiro atualizado.

    Os testes `readme_shortcuts*` cobrem os atalhos novos.
  - **ARCHITECTURE:** seção "Completion (M6)", com `sql::complete` (fluxo e por que um analisador próprio), `Catalog` e a geração, cargas silenciosas e `lease_existing`, marcas e sessão de snippet, `RecKey`.
  - **CONTRIBUTING:** como rodar o bench e como acrescentar palavras-chave, funções e snippets embutidos.
  - **CHANGELOG:** `[Unreleased]` com Added, Changed e Fixed do M6, incluindo as pendências.
- [ ] **Step 3: Rodar** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check && cargo +1.94 check --all-targets --locked && cargo deny check && scripts/it.sh pg13 pg18 mysql80 mysql84 mariadb106 mariadb114` → limpo.
- [ ] **Step 4: Commit e push** `docs: M6 autocomplete and snippets usage and architecture`.
