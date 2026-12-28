# MongoDB, etapa 2c (CLI e MCP somente leitura, guia, README) — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** O `databasetui query/tables/describe/schemas` e o servidor MCP abrem conexões MongoDB
e rodam scripts mongosh, somente leitura: vários statements por chamada, resultado do último,
o que `print` escreveu num campo `log`, contexto JavaScript novo a cada chamada, documentos em
Extended JSON; `--url mongodb://` funciona; o guia do MongoDB (en/pt-BR), o README e o GIF
`docs/media/mongodb.gif` saem. Nada escreve no servidor.

**Architecture:** Primeiro as pendências da 2b (servidor falso estrito, `class extends class`,
`let static`, marcas de índice), depois as peças que o CLI e o MCP compartilham: a ordem das
chaves no JSON (`serde_json/preserve_order`), o Extended JSON na exportação
(`ExportOptions::documents`), `[mongodb]` lido sem a UI (`MongoSettings::load`) e um contexto
limpo por chamada (`Session::reset_context`). O núcleo `headless::run` ganha o caminho de
script (`run_script`: divide com `mongo::split_statements`, roda cada statement na mesma
sessão, junta o log, devolve o último resultado) e `headless::access::decide_in` (Mongo é
sempre `Plan::ReadOnly`; a barreira da sessão recusa escritas). O CLI e o MCP trocam a guarda
`ensure_supported` por esse caminho; o MCP ganha `script` (sinônimo de `sql`) e `language`
em `list_connections`.

**Tech Stack:** Rust 2021 (rust-version 1.94), tokio, rmcp 3.13, insta; nenhuma crate nova
(`serde_json` ganha a feature `preserve_order`, cuja `indexmap` 2.x já está na árvore por
`bson`, `rmcp` e `sqlx-core`). Demo: VHS 0.12.2, ttyd 1.7.7, ffmpeg, Docker Compose.

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§5 linha 2c; §7.6 exportação
em Extended JSON; §7.8 barreira; §7.10 inteira; §9; §11 documentação; §12 decisões 13, 21,
29 e 31; §13). Plano anterior, modelo deste:
`docs/superpowers/plans/2026-12-13-mongodb-etapa-2b.md`. O que a 2b deixou:
`docs/superpowers/plans/2026-12-12-mongodb-progresso.md`, seção "Etapa 2b" (pendências para a
2c), e a seção "Deixado para as próximas etapas" do plano da 2b.

**Pré-requisito:** a etapa 2b completa na branch `claude/charming-einstein-4sf4x9`, base
`5c51c96`. Antes da Task 1, conferir que existem com estes nomes:
`db::testing::{FakeDocs, FakeDocsServer, register_fake_docs, fake_docs_backend,
FAKE_HOST_PREFIX}` e a função privada `check_filter`; `mongo::{split_statements,
rewrite_declarations, Rewritten}` e a privada `split::is_binding_name`;
`db::mongo::{session::MongoSession, convert::{to_value, relaxed_json},
engine::LOG_LIMIT}` e o método privado `MongoSession::lose_engine`; `db::net::Tunneled`;
`db::{Session, ConnectContext::headless, open_session}`, `db::types::{SinkMsg::Log,
IndexInfo::{ttl_seconds, partial}, Product::Mongodb}`; `headless::run::{connect, run_query,
execute_on, QueryOutcome, Describe, describe, default_schema, split_table}` e a privada
`take`; `headless::access::{decide, Plan, WriteFlags}`; `headless::target::{Target,
ensure_supported, mongodb_unsupported, parse_url}`; `headless::{CliError, ErrorCode}`;
`cli::render::{query, describe, error}`; `mcp::{access::{plan, access}, reply::{query,
connections, err, MAX_RESULT_BYTES}, tools::{tools, instructions, parse, Call, Conn,
Policy}, sessions::Sessions::{new, with_read}, server::Server}`;
`result_text::document_json(columns: &[Column], row: &[Value]) -> String` e as privadas
`value_json`, `object_id`; `export::{ExportOptions, Exporter, to_string}`;
`ui::modal::ExportFormState::new`; `config::settings::{MongoSettings::from_toml,
Settings::warning}`; `mongo::uri::{parse, ParsedUri, UriError::message}`;
`paths::AppPaths::under`; `i18n::Msg::{IndexUnique, MongoOutputCut}`;
`lang::Language::{for_kind, MongoShell, Sql}`. Os números de linha citados são de `5c51c96`;
os nomes valem acima dos números.

## Global Constraints

- Os comandos do `CONTRIBUTING.md` limpos a cada task, com `CARGO_INCREMENTAL=0`:
  `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo +1.94 check --all-targets --locked`.
  `scripts/check-tls-deps.sh` quando `Cargo.toml`/`Cargo.lock` mudam (Task 4) e na Task 14;
  `shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh` quando um script muda
  (Task 13) e na Task 14. Cada commit compila e passa `cargo test` sozinho.
- `rust-version` continua `"1.94"`. Nenhuma crate nova no `Cargo.lock`; nenhum aws-lc nem
  OpenSSL; nenhuma dependência git; `deny.toml` não muda.
- **Nada da etapa 2c escreve no MongoDB.** Toda chamada Mongo do CLI e do MCP é
  `Plan::ReadOnly` e abre a sessão com `read_only = true` (`Policy::ReadOnly` da barreira),
  com `--write`, `--allow-production` ou a ferramenta `execute` ou não. A recusa é
  `ErrorCode::ReadOnly` (código de saída 3) com a dica fixa da decisão 2.
- Todo item público tem doc comment em inglês, frases completas, no estilo dos módulos
  vizinhos. Texto da TUI passa por `i18n` (en e pt-BR); mensagens do CLI e do MCP ficam em
  inglês (o CLI e o MCP chamam `i18n::init(Locale::En)`).
- Documentação pública (README, `docs/en`, `docs/pt-BR`, `CHANGELOG.md`, site) não cita outro
  cliente ou ferramenta de banco ("mongosh" pode); os dois idiomas têm os mesmos títulos
  (`tests/docs_links.rs`). Comandos e opções novos documentados nos dois idiomas na mesma
  task que os cria.
- Snapshots `insta`: mudam só os listados nas tasks (Task 3: o pt-BR
  `mongo_tree_flow__tree_fields_80x24`; Task 4: `tools_snapshot`, o único snapshot em JSON,
  só na ordem das chaves; Task 11: `tools_snapshot`). Toda mudança revisada com
  `cargo insta review`, conferindo que a diferença é a descrita.
- Testes que rodam o motor ou a sessão Mongo usam `#[tokio::test(flavor = "multi_thread")]`.
  O registro de falsos (`db::testing`) só existe no processo de teste: testes com `FakeDocs`
  ficam no próprio crate (`src/**`) ou em `tests/*.rs` que chamam a biblioteca; os testes que
  rodam o binário (`tests/cli_flow.rs`, `tests/mcp_flow.rs`) só cobrem o que acontece antes de
  conectar.
- `cargo test` aceita um filtro só antes de `--`; com vários filtros, depois
  (`cargo test --lib -- a b`).
- Integração com `DBTUI_IT=1 scripts/it.sh [--down] <serviços>` (`mongo60`, `mongo80`, `pg18`
  etc.); coleções com nome único por teste, apagadas no fim pelo `Scratch`.
- `CHANGELOG.md`, em `[Unreleased]`, muda na task que muda algo visível (dita em cada uma) ou
  na Task 14.
- Mensagens de commit em inglês, estilo convencional.

## Review Focus

1. **Um statement do meio que devolve cursor** (`db.a.find(); print("x"); db.b.find()`).
   Esperado: o cursor do meio é fechado depois de poucos lotes (a sessão vê o canal fechado;
   `FakeDocsServer::batches` conta os lotes lidos), o log tem `x`, o resultado é o de `db.b`.
   Task 8 (`mongo_an_earlier_cursor_is_dropped`).
2. **Escrita por qualquer caminho**: `insertOne` direto, dentro de `try/catch`, pela
   ferramenta `execute`, com `--write --allow-production`, numa conexão de produção.
   Esperado: recusada antes do servidor, nada enviado (nenhuma operação sobre a coleção em
   `FakeDocsServer::ops`); a recusa não é capturável (spec, decisão 31): com `try/catch` o
   `catch` não roda e a chamada termina em `read_only` com a dica `MONGO_WRITES_LATER`. Task 8
   (`mongo_writes_are_refused_by_every_route`) e Task 12 (`mongo_cli_write_is_refused`).
3. **Log enorme ou laço infinito.** Esperado: o log total de uma chamada para em 1 MiB com a
   linha `tr(Msg::MongoOutputCut)` ("… output cut at 1 MB" em inglês); no MCP o log da
   resposta sempre para em 16 KiB, antes de qualquer corte de linhas; `while(true){}` termina com `timeout` (código 4) e a sessão em cache do MCP é
   trocada. Task 8 (`mongo_script_log_is_capped`), Task 11
   (`mcp_mongo_infinite_loop_times_out_and_the_next_call_works`).
4. **Documentos com tipos difíceis**: ObjectId, data fora do intervalo ISO, Decimal128, UUID,
   binário, `NaN`, Int64 acima de 2^53, campo ausente em parte dos documentos, ordem das
   chaves. Esperado: `--format json`/`jsonl`, o MCP e a exportação JSON escrevem Extended JSON
   relaxado na ordem do documento, sem o campo ausente. Task 5
   (`json_export_of_documents_is_extended_json`) e Task 10
   (`query_json_of_documents_is_extended_json_in_document_order`).
5. **Coleção com ponto no nome e outro database** (`describe -c m a.b -d outro`; `describe_table`
   com `table: "a.b"` e `schema: "outro"`). Esperado: a coleção `a.b` do database `outro`,
   nunca a coleção `b` de um database `a`; coleção vazia descreve sem erro. Task 8
   (`mongo_describe_takes_the_collection_name_whole`).

## Decisões deste plano

As que mudam o texto do spec entram nele na Task 14 (nota "Emenda 2c" nas seções citadas).

1. **Ordem: pendências da 2b primeiro, depois as peças compartilhadas, depois as frentes.**
   Tasks 1–3 fecham o que a 2b deixou; 4–7 são peças independentes das frentes; 8 é o núcleo;
   9–11 as frentes; 12 integração; 13 GIF; 14 documentação. Motivo: os testes das frentes
   usam o falso estrito e a exportação nova; cada task fica revisável sozinha. Custo se errada:
   nenhum funcional; só a ordem de revisão.
2. **Mongo é somente leitura no CLI e no MCP, por construção.**
   `headless::access::decide_in(lang: Language, sql: &str, production: bool, flags:
   WriteFlags) -> Result<Plan, CliError>`: `Language::Sql(d)` chama `decide` como hoje;
   `Language::MongoShell` devolve `Ok(Plan::ReadOnly)` sempre (as flags não mudam nada), ou
   `Rejected` "Nothing to run: the script has no statement." quando `split_statements` não
   acha statement. A sessão abre com `read_only = true`, e a barreira (`Policy::ReadOnly`)
   recusa escrita, destrutiva e admin antes do I/O. `CliError::from_db` dá a
   `DbError::OpRefused` a dica `MONGO_WRITES_LATER` = "Writing to MongoDB from the command
   line and the MCP server arrives in a later version; nothing was sent." (a mensagem continua
   a da barreira, em inglês). `execute` numa conexão Mongo se comporta como `query`;
   `list_connections` diz `access: "read"` para Mongo em qualquer política. Motivo: §5 linha
   2c; uma regra só (a barreira) decide o que é escrita, com o mesmo texto da TUI. Custo se
   errada: a etapa 3 troca `decide_in` e a dica; os testes de recusa mudam junto.
3. **Um script, vários statements, o resultado do último.** `run_script` (privada de
   `headless::run`) divide com `mongo::split_statements` e chama `session.execute` para cada
   faixa, na mesma sessão, com um `cancel_handle` novo por statement (a geração muda a cada
   `execute`). Statements antes do último rodam com um canal de capacidade 1: o log é guardado
   e o receptor é largado no primeiro `Columns`/`Rows` (a sessão vê o canal fechado e larga o
   cursor; com capacidade 1, no máximo uns poucos lotes de 100 são lidos antes disso).
   O último roda como hoje (limite, `CancelThenDrain`). `elapsed` é o total; `summary` é o do
   último. Um erro num statement para o script e devolve o erro com o log até ali. O prazo e a
   interrupção valem para o script inteiro. Motivo: §7.10 ("scripts com vários statements; o
   resultado é o do último"); a sessão da TUI já fecha um cursor quando o canal fecha. Custo se
   errada: um script que espera ver resultados do meio só vê o do último (documentado).
4. **Contexto JavaScript novo a cada chamada.** `Session::reset_context(&mut self)`, padrão
   vazio (SQL), repassado por `Tunneled`. `MongoSession` troca o interruptor, larga o motor
   (`engine = None`), volta `database` para `home` e zera `context_lost` (sem o aviso de
   contexto perdido, que é da TUI). `run_script` chama no começo e no fim (sucesso ou erro).
   Motivo: §7.10 pede contexto novo por chamada; a sessão em cache do MCP (chave
   `(cfg.id, database)`) é reusada, e um `use outro` de uma chamada não pode mudar o
   `default_schema` do `describe_table` seguinte. Custo se errada: perde-se o reaproveitamento
   do motor (alguns ms por chamada).
5. **O campo `log`.** `QueryOutcome` ganha `log: Vec<String>` (vazio no SQL). No JSON do CLI e
   do MCP, `log` sempre existe para Mongo (array, talvez vazio) e nunca para SQL. Formato
   `table`: as linhas do log no stdout antes da grade (como a TUI mostra o log acima); `csv`,
   `tsv`, `markdown`, `html`, `sql`: no stderr, sem prefixo. `jsonl` de Mongo: uma primeira
   linha `{"log":[…]}` no stdout só quando o log não está vazio, depois os documentos (quem
   lê JSON Lines continua lendo só JSON). Teto:
   `LOG_LIMIT` (1 MiB) somado em todos os statements da chamada; o que passa vira uma linha
   `tr(Msg::MongoOutputCut)` ("… output cut at 1 MB" em inglês). No MCP, o log é **sempre**
   cortado a `MAX_LOG_BYTES` = 16 KiB (linhas inteiras do começo, mais a linha "… log cut at
   16 KB for this reply"), antes da conferência dos 64 KiB de `fit`, que hoje sai cedo quando a
   resposta cabe; só depois `fit` corta linhas. Motivo: §7.10 nomeia o campo; o teto do motor já é
   1 MiB por statement; a resposta MCP tem 64 KiB e as linhas valem mais que o log. Custo se
   errada: a forma do JSON muda depois (quebra quem já consome).
6. **Erros de script: posição e log.** `DbError::Query { position: Some(p) }` de um statement
   na faixa `r` vira a mensagem com " (line L, column C)" do script inteiro (1-based, coluna
   em caracteres), calculado de `r.start + p`. `CliError` ganha `log: Vec<String>` e
   `with_log(self, log) -> Self`; o JSON de erro (CLI `-f json`/`jsonl` e MCP) põe
   `"log": [...]` dentro de `error` só quando não está vazio; os formatos de texto imprimem o
   log no stderr antes de `databasetui: <mensagem>`. Motivo: o agente precisa saber onde o
   script falhou e o que ele já tinha impresso. Custo se errada: só texto de mensagem.
7. **`script` é sinônimo de `sql` em `query` e `execute`.** No esquema, `required` passa a ser
   só `["connection"]`; `parse` exige exatamente um dos dois: os dois → "give either 'sql' or
   'script', not both"; nenhum → "'sql' (or 'script') is required: the statement or script to
   run.". Sem `anyOf` no topo (clientes MCP lidam mal). Motivo: §7.10; um agente que lê
   "script" num conector Mongo não deve errar o nome. Custo se errada: o snapshot do esquema.
8. **`language` em `list_connections`.** Cada conexão ganha `"language": "sql"` ou
   `"mongodb-shell"`; o `databasetui connections` do CLI não muda (o `kind` já diz). Motivo:
   §7.10 nomeia o campo para o agente escolher a linguagem antes de escrever. Custo se errada:
   uma chave a mais.
9. **Nome de coleção inteiro; database por `-d`/`schema`.** `run::split_name(lang: Language,
   arg: &str) -> (Option<&str>, &str)`: SQL chama `split_table`; Mongo devolve
   `(None, arg)`. O database vem de `-d`/`database` (a sessão) ou de `schema`; sem eles,
   `default_schema` (que no Mongo cai em `current_database`, o `home`). `run::describe` não
   devolve "No table" quando `server_version().product == Product::Mongodb` (coleção vazia
   tem zero campos; coleção inexistente já é `MongoNoCollection`). Motivo: nomes de coleção
   com ponto são comuns (`a.b`, `logs.2026`); adivinhar o corte erra em silêncio. (As
   coleções `system.*` continuam fora das listagens da sessão, e `describe` delas dá
   `MongoNoCollection`; a documentação não as promete.)
   Custo se errada: `describe db.coll` não funciona como atalho (documentado: use `-d`).
10. **Coleções continuam `type: "table"`** (views `"view"`) no `tables` do CLI e no
    `list_tables` do MCP. Motivo: o contrato JSON existente; o `kind` da conexão já diz que é
    Mongo. Custo se errada: um campo a renomear depois.
11. **`[mongodb]` no CLI e no MCP.** `MongoSettings::load(path: &Path) -> (MongoSettings,
    Vec<String>)` lê o arquivo como `toml::Value` e passa só `[mongodb]` a `from_toml` (o resto
    do arquivo não importa, nem se for inválido para `Settings`); arquivo ausente: padrão, sem
    aviso; ilegível ou TOML inválido: padrão e um aviso `Settings::warning(msg)`.
    `headless::mongo_settings(config_dir: &Path, err: &mut dyn Write) -> MongoSettings`
    escreve cada aviso como `databasetui: warning: <aviso>`. O CLI chama só quando o alvo é
    Mongo; o MCP chama uma vez ao iniciar. O valor vai para `ConnectContext::mongo`. Motivo:
    pendência da 2b; tolerante como a TUI. Custo se errada: avisos a mais ou a menos.
12. **`--url mongodb://` e `mongodb+srv://`** por `mongo::uri::parse`: senha na URL recusada
    com o mesmo texto do SQL; mais de um host recusado ("invalid --url: N hosts; give one
    host, or a mongodb+srv:// address") em vez do aviso do formulário (num agente, conectar a
    um só nó em silêncio é pior); usuário vazio → `PasswordMode::None`, senão `Ask` (resolvido
    por `DATABASETUI_PASSWORD`/`--password-stdin` como no SQL); `tls` da URI ou `Prefer`;
    `tlsCAFile` → `tls_ca`; `MongoParams { srv, auth_source, replica_set, options }`; porta
    padrão 27017; database da URI ou `None` (a sessão cai em `test`); id `url:{host}/{db}`.
    Motivo: §11 pede o mesmo `--url` dos outros bancos; o parser já existe. Custo se errada:
    URIs raras (vários hosts) pedem uma conexão salva.
13. **A guarda sai inteira, por partes.** `run::connect` deixa de chamar `ensure_supported`
    na Task 8, `cli::exec::prepare` e o `match` do `Query` na Task 10, e
    `mcp::server::Server::{target, statement}` na Task 11, que apaga `ensure_supported`,
    `mongodb_unsupported` e o teste `mongodb_is_not_supported_yet`;
    `cli_refuses_mongodb_connections` e `mcp_query_on_mongodb_is_rejected` dão lugar aos
    testes das Tasks 10 e 11. Motivo: cada frente continua recusando Mongo até a task que a
    liga, e nenhum commit tem código morto. Custo: nenhum.
14. **Extended JSON: só resultados do Mongo, só os formatos JSON.** Cobertos: CLI
    `-f json`/`jsonl`, a resposta MCP, e na TUI a exportação para arquivo e o "copiar como"
    em `Json`/`JsonLines`. Ficam como estão: CSV, TSV, Markdown, HTML, texto, `table` e `sql`
    (valores da grade; `--format sql` no Mongo usa o dialeto genérico). Implementação: uma
    fonte só — `document_json`, `value_json` e `object_id` saem de `result_text` para
    `db::mongo::convert`, com a assinatura `pub fn document_json(names: &[String], row:
    &[Value]) -> String`; `ExportOptions` ganha `pub documents: bool`; o `Exporter` com
    `documents` escreve cada linha JSON/JSONL com `document_json`. Motivo: §7.6 e a decisão 22
    da 2a ("a exportação JSON em Extended JSON fica para a 2c, junto com a saída JSON do CLI");
    CSV com `{"$oid":…}` em cada célula seria pior que o texto da grade. Custo se errada:
    outro formato pede o mesmo depois (o flag já existe).
15. **`serde_json` com `preserve_order`.** Task própria. Todo `serde_json::Value` passa a
    guardar a ordem de inserção: os documentos saem na ordem do servidor no CLI e no MCP, e as
    linhas SQL na ordem das colunas (hoje saem em ordem alfabética). Nenhuma crate nova
    (`indexmap` e `foldhash` já estão no `Cargo.lock`); o `Cargo.lock` muda só na lista de
    dependências de `serde_json`. Contraria a decisão 32 do spec (que escolheu escrever o
    Extended JSON à mão por causa da ordem); a Task 14 registra a "Emenda 2c" nela. A igualdade de `Map` continua sem ordem; testes que comparam texto JSON
    podem mudar. Motivo: `_id` primeiro e a ordem do documento são o que o usuário espera;
    a alternativa (escrever o JSON à mão sem `Value`) espalharia código. Custo se errada:
    reverter a feature e os snapshots da Task 4.
16. **Marcas de índice.** O JSON do `describe` (CLI e MCP) ganha em todo índice, de todo
    banco, `"ttl_seconds": <n|null>` e `"partial": <bool>`; as linhas de texto/Markdown ficam
    `"{name} ({cols})"` + `" unique"` + `" TTL {n}s"` + `" partial"`, na ordem da árvore. Na
    TUI, `IndexUnique` em pt-BR passa de "unique" a "único". Motivo: pendências da 2b. Custo:
    snapshots.
17. **Servidor falso estrito.** `check_filter` também recusa valor regex e valor array; uma
    nova checagem recusa igualdade de um escalar contra um campo que é array em algum documento
    examinado ("fake: unsupported filter"). Motivo: o falso não implementa a semântica de
    array/regex do servidor; um teste que dependesse disso passaria errado. Custo: um teste
    antigo que use isso precisa de um filtro suportado.
18. **`class A extends class {} {}`.** `rewrite_class` conta, entre o nome e o corpo, cada
    `class` ou `function` no nível zero como um corpo pendente: o `{…}` seguinte a cada um
    pertence a ele; o corpo da classe declarada é o primeiro `{` no nível zero sem pendência.
    Motivo: pendência da 2b (o `;` era inserido no lugar errado). Custo: nenhum.
19. **`let static` e `let yield`.** `is_binding_name` ganha um parâmetro `for_let: bool`: com
    `let`/`const`, `static` e `yield` também contam (são identificadores fora de modo
    estrito); com `class`, não (`class static {}` é erro de sintaxe e fica como está).
    Motivo: pendência da 2b. Custo: nenhum.
20. **O GIF é gravado com o `scripts/demos.sh` de sempre, instalando as ferramentas no
    ambiente.** `demos/mongodb.tape` com `# needs: mongo`; `demos.sh` sobe `mongo60` e
    semeia `demos/seed/mongo.js` por `docker compose exec -T mongo60 mongosh`; a conexão `mongo`
    entra em `demos/home/config/connections.toml`. A task instala VHS 0.12.2 (`go install`),
    ttyd 1.7.7 (binário estático da release) e JetBrains Mono fora do repositório e roda
    `scripts/demos.sh mongodb`. Se a gravação local falhar (Chrome do VHS, fonte), a
    alternativa é o workflow `Demos` na branch publicada (`gh workflow run demos.yml -f
    names=mongodb`), baixar o artefato e commitar (precisa de permissão de Actions).
    O `demos.sh` passa a semear o Postgres só quando `pg18` está entre os serviços; a
    instalação usa `GOBIN=~/.local/bin` (o `vhs` no `PATH`) e a gravação, como root, roda com
    `VHS_NO_SANDBOX=true` (o Chrome do VHS não abre sem isso). A conexão `mongo` nova na casa
    das demos muda a árvore e as listas de conexões das outras demos (`connections`, `mcp`,
    `overview`) na próxima vez que forem gravadas; aceito: elas não são regravadas agora.
    **A Task 13 tem de produzir `docs/media/mongodb.gif` antes da Task 14**, porque
    `tests/docs_links.rs::relative_links_resolve` falha com um link de imagem para arquivo
    ausente. Se gravar for impossível (local e workflow falharem), a Task 14 não põe o GIF no
    guia nem no README, e o plano registra o GIF como adiado em "Deixado para as próximas
    etapas"; nenhum texto ou teste cita um arquivo que não existe.
    Motivo: um caminho só para todos os GIFs (mesmo tema, fonte e tamanho); nada novo no
    repositório além do tape e do seed. Custo se errada: o GIF fica para depois, e a Task 14
    segue o ramo sem GIF.
21. **Guia novo nos dois idiomas, com a mesma estrutura.** `docs/{en,pt-BR}/guides/mongodb.md`:
    conectar (URI, Atlas `mongodb+srv://`, SSH), o editor (métodos suportados, `use`,
    `print`), resultados e a visão de texto, segurança (a tabela de §7.8 e o papel `read`
    recomendado), CLI e MCP (somente leitura, `log`, `script`, Extended JSON),
    `[mongodb]`, limitações. A barra lateral do site e os textos que contam os bancos mudam na
    mesma task. Motivo: §11. Custo: nenhum.

## Pontos que o compilador não acusa

| Onde | O que é | Mongo na 2c | Task |
|---|---|---|---|
| `src/db/net.rs` `impl Session for Tunneled` | repassa cada método da `Session` | `reset_context` tem padrão vazio: sem repasse, uma conexão por SSH nunca limpa o contexto | 7 |
| `src/headless/run.rs` `take` (`SinkMsg::Log(_) => {}`) | ignora o log | passa a guardar | 8 |
| `src/headless/run.rs` `describe` (`detail.columns.is_empty()` → "No table") | erro de tabela inexistente | pulado no Mongo | 8 |
| `src/cli/exec.rs` braço `Describe`, `src/mcp/server.rs` braço `Call::Describe` (`run::split_table`) | corta `schema.tabela` | `run::split_name` | 10, 11 |
| `src/mcp/reply.rs` `connections` (`access(c.production, p)`) | `"write"`/`"read"` | sempre `"read"` no Mongo; `language` | 11 |
| `src/cli/render.rs` `error`, `src/mcp/reply.rs` `err` (montam o JSON à mão) | corpo do erro | `log` quando houver | 10, 11 |
| `src/cli/render.rs` `describe` (texto `" unique"`) | marcas do índice | `TTL`, `partial` | 3 |
| `src/mcp/sessions.rs` `with_read` (sessão em cache) | reusa a sessão | contexto limpo pelo `run_script` | 8 |
| `tests/net_cli.rs`, `tests/net_mcp.rs` `kind()` (`Mongodb => unreachable!()`) | nome do esquema da URL | `"mongodb"` | 12 |
| `site/astro.config.mjs` (lança erro se uma página de `docs/en` falta na barra lateral) | build do site | `guides/mongodb` | 14 |

## Mapa de arquivos

| Arquivo | Responsabilidade | Task |
|---|---|---|
| `src/db/testing.rs` | falso estrito: regex, array; `FakeDocsServer::batches` | 1 |
| `src/mongo/split.rs`, `src/db/mongo/engine/mod.rs` (teste) | `class extends class`, `let static/yield` | 2 |
| `src/i18n.rs`, `src/ui/db_tree.rs` (teste), `src/cli/render.rs`, snapshots | marcas de índice | 3 |
| `Cargo.toml`, `Cargo.lock`, snapshots de JSON | `preserve_order` | 4 |
| `src/db/mongo/convert.rs`, `src/result_text.rs`, `src/export/{mod,job}.rs`, `src/ui/modal.rs`, `src/app/results.rs`, `src/headless/run.rs` (teste), `src/cli/render.rs`, `tests/mongo_flow.rs` | Extended JSON na exportação | 5 |
| `src/config/settings.rs`, `src/headless/mod.rs` | `[mongodb]` sem a UI | 6 |
| `src/db/mod.rs`, `src/db/net.rs`, `src/db/mongo/session.rs` | `reset_context` | 7 |
| `src/headless/{run,access,error}.rs` | scripts Mongo no núcleo | 8 |
| `src/headless/target.rs` | `--url mongodb://` (9); a guarda apagada (11) | 9, 11 |
| `src/cli/{exec,render,help}.rs`, `src/mcp/{reply,server}.rs` (assinatura de `reply::query`), `tests/{cli_flow,cli}.rs`, `docs/*/guides/cli.md` | frente do CLI | 10 |
| `src/mcp/{mod,server,tools,reply,access}.rs`, `tests/mcp_flow.rs`, `docs/*/guides/mcp.md` | frente do MCP | 11 |
| `tests/common/{mod,mongo,net}.rs`, `tests/{net_mongo,net_cli,net_mcp}.rs` | integração | 12 |
| `demos/{mongodb.tape,seed/mongo.js,README.md,home/config/connections.toml}`, `scripts/demos.sh`, `docs/media/mongodb.{gif,png}`, `site/public/media/mongodb.{webm,mp4}` | GIF | 13 |
| `docs/{en,pt-BR}/guides/mongodb.md`, README (en, pt-BR), `docs/*/{overview,guides/connections,reference/limitations}.md`, `CONTRIBUTING.md`, `docs/ARCHITECTURE.md`, `CHANGELOG.md`, site, spec, progresso | documentação | 14 |

---

### Task 1: servidor de documentos falso estrito (regex e arrays) e lotes contados

**Files:**
- Modify: `src/db/testing.rs` (`check_filter`, `check_array_equality`, `FakeDocStream`,
  `FakeDocsServer::batches`, testes)

**Interfaces:**
- Produces: `fn check_filter(filter: &Document) -> Result<(), DbError>` recusa também
  `Bson::RegularExpression` e `Bson::Array` como valor; `fn check_array_equality(filter:
  &Document, docs: &[Document]) -> Result<(), DbError>` (privada) recusa quando, para alguma
  chave do filtro, algum documento examinado tem `Bson::Array` nesse campo. Os pontos que
  chamam `check_filter` (`run_find`, que serve find e `count_documents`; o `$match` de
  `run_pipeline`; `distinct`) chamam também `check_array_equality` sobre os documentos da
  coleção antes de filtrar. Erro: `fake_query("fake: unsupported filter")`.
- Produces: `impl FakeDocsServer { pub fn batches(&self, ns: &str) -> usize }` — quantas
  vezes `next_batch` de um cursor sobre `ns` (`"db.coll"`) devolveu ao menos um documento.
  Contador próprio no estado do servidor (um `HashMap<String, usize>`), **nunca** em `ops()`,
  cujas listas exatas outros testes conferem. A Task 8 usa.

- [ ] **Step 1: Escrever os testes que falham**

Em `fake_docs_refuses_what_it_cannot_answer`, a lista de filtros ganha
`doc! {"a": Bson::RegularExpression(Regex { pattern: "^x".try_into().unwrap(), options:
"".try_into().unwrap() })}` (no bson 3.1 os dois campos são `CString`, como em
`result_text.rs`) e `doc! {"a": [1, 2]}`. Testes novos:

```rust
#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_refuses_equality_on_an_array_field() {
    register_fake_docs(FakeDocs::new("fake://docs-array").collection(
        "loja",
        "p",
        vec![doc! {"_id": 1, "tags": ["x", "y"]}, doc! {"_id": 2, "tags": "x"}],
    ));
    let b = fake_docs_backend("fake://docs-array").unwrap();
    let err = b
        .count_documents("loja", "p", doc! {"tags": "x"}, None, None, "c")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("fake: unsupported filter"), "{err}");
    // A field that is never an array still filters.
    assert_eq!(
        b.count_documents("loja", "p", doc! {"_id": 2}, None, None, "c").await.unwrap(),
        1
    );
    let err = b.distinct("loja", "p", "_id", doc! {"tags": "x"}, "c").await.unwrap_err();
    assert!(err.to_string().contains("fake: unsupported filter"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_counts_batches_per_namespace() {
    let docs: Vec<Document> = (0..250).map(|i| doc! {"_id": i}).collect();
    let srv = register_fake_docs(FakeDocs::new("fake://docs-batches").collection("loja", "p", docs));
    let b = fake_docs_backend("fake://docs-batches").unwrap();
    let req = CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec: FindSpec::default() };
    let mut stream = b.open_cursor(&req, "c").await.unwrap();
    assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
    assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
    assert_eq!(srv.batches("loja.p"), 2);
    assert_eq!(srv.batches("loja.q"), 0);
    drop(stream);
    assert_eq!(srv.ops(), ["find loja.p", "close loja.p"]);
}
```

(A ordem dos argumentos de `distinct` é a da assinatura de `MongoBackend::distinct`; o
formato de `ops()` é o do doc de `FakeDocsServer::ops`.)

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- fake_docs_refuses fake_docs_counts_batches`
Expected: FAIL (o regex e o array passam; a contagem devolve 1; `batches` não existe).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS. Se um teste antigo filtrava por array ou regex no falso, ele dependia de uma
semântica que o falso não tem: trocar o filtro por igualdade num campo escalar.

- [ ] **Step 5: Commit**

```bash
git add src/db/testing.rs
git commit -m "test(mongo): strict fake filters and per-namespace batch counts"
```

### Task 2: declarações do nível zero (`class extends class`, `let static`)

**Files:**
- Modify: `src/mongo/split.rs` (`rewrite_class`, `is_binding_name`, testes),
  `src/db/mongo/engine/mod.rs` (teste `rerunning_a_class_works`)

**Interfaces:**
- Produces: `fn is_binding_name(stmt: &str, t: &Token, for_let: bool) -> bool` (privada):
  `Identifier`, ou palavra-chave `of`/`async`/`await`, ou, com `for_let`, `static`/`yield`.
  `rewrite_declarations` passa `true` para `let`/`const` e `false` para `class`.
  `rewrite_class` acha o corpo conforme a decisão 18.

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[test]
fn a_class_extending_a_class_or_function_expression_gets_its_own_body() {
    for (src, want) in [
        ("class A extends class {} {}", "var A = class A extends class {} {}"),
        (
            "class A extends function () {} {}",
            "var A = class A extends function () {} {}",
        ),
        (
            "class A extends class extends class {} {} {} A.x = 1",
            "var A = class A extends class extends class {} {} {}; A.x = 1",
        ),
        (
            "class A extends class {} { m() {} } A.x = 1",
            "var A = class A extends class {} { m() {} }; A.x = 1",
        ),
    ] {
        assert_eq!(rewrite_declarations(src).src, want, "{src}");
    }
}

#[test]
fn let_accepts_static_and_yield_but_class_does_not() {
    for name in ["static", "yield"] {
        assert_eq!(rewrite_declarations(&format!("let {name} = 1")).src, format!("var {name} = 1"));
        let class = format!("class {name} {{}}");
        assert_eq!(rewrite_declarations(&class).src, class);
    }
}
```

`rerunning_a_class_works` ganha, no fim (o teste já usa as gerações até 8):

```rust
assert!(e.eval("class C extends class {} {}", 9).await.result.is_ok());
assert!(e.eval("class C extends class {} {}", 10).await.result.is_ok());
assert!(e.eval("let static = 1", 11).await.result.is_ok());
assert!(e.eval("let static = 2", 12).await.result.is_ok());
assert_eq!(scalar(&e, "static", 13).await, Bson::Int32(2));
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- a_class_extending let_accepts rerunning_a_class_works`
Expected: FAIL (o `;` entra depois do `{}` de dentro; `let static` fica `let`).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (os testes de `original()` e de posição de erro da 2b continuam).

- [ ] **Step 5: Commit**

```bash
git add src/mongo/split.rs src/db/mongo/engine/mod.rs
git commit -m "fix(mongo): rerun classes extending class expressions and let static/yield"
```

### Task 3: marcas de índice no CLI e no MCP, "único" na árvore

**Files:**
- Modify: `src/i18n.rs` (`(Locale::PtBr, Msg::IndexUnique)`), `src/ui/db_tree.rs` (teste perto
  da linha 2548), `src/cli/render.rs` (`describe`), `CHANGELOG.md`
- Snapshots: só `tests/snapshots/mongo_tree_flow__tree_fields_80x24.snap` (o pt-BR: `_id_
  (_id) u…` vira `_id_ (_id) ú…`); o `_en` não muda. `describe_json` (apesar do nome, a
  saída de texto) não muda: o índice da fixture é só único.

**Interfaces:**
- Produces: JSON de cada índice `{"name", "columns", "unique", "ttl_seconds", "partial"}`
  (nessa ordem); linha de texto `"{name} ({cols})"` + `" unique"` se único + `" TTL {n}s"` se
  `ttl_seconds` + `" partial"` se parcial. `mcp::reply::describe` herda (usa
  `render::describe`).

- [ ] **Step 1: Escrever os testes que falham**

Em `src/cli/render.rs`:

```rust
#[test]
fn describe_marks_ttl_and_partial_indexes() {
    let d = Describe {
        detail: TableDetail {
            indexes: vec![IndexInfo {
                name: "at_1".into(),
                columns: vec!["at".into()],
                unique: true,
                ttl_seconds: Some(3600),
                partial: true,
            }],
            ..describe_fixture().detail
        },
        fks_to: vec![],
    };
    let mut out = Vec::new();
    describe(&mut out, OutFormat::Json, &d).unwrap();
    let v: Json = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["indexes"][0]["ttl_seconds"], 3600);
    assert_eq!(v["indexes"][0]["partial"], true);
    let mut out = Vec::new();
    describe(&mut out, OutFormat::Table, &d).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("at_1 (at) unique TTL 3600s partial"));
}
```

(`describe_fixture() -> Describe` é o helper que já existe no módulo de testes.) Em
`src/ui/db_tree.rs`, `mongo_tables_have_fields_and_indexes` (que chama
`i18n::init(Locale::PtBr)`) passa a esperar `("_id_ (_id) único", "")`.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- describe_marks_ttl mongo_tables_have_fields_and_indexes`
Expected: FAIL.

- [ ] **Step 3: Implementar**

`(Locale::PtBr, Msg::IndexUnique) => "único"`; `render::describe` escreve os dois campos e as
marcas.

- [ ] **Step 4: Rodar e revisar os snapshots**

Run: `cargo test`
Expected: FAIL só em `mongo_tree_flow__tree_fields_80x24` (pt-BR: `u…` vira `ú…`).
`cargo insta review`: aceitar só isso. Rodar `cargo test` de novo: PASS.

- [ ] **Step 5: CHANGELOG**

Em `[Unreleased]`: "- `describe` (CLI) and `describe_table` (MCP) report `ttl_seconds` and
`partial` for each index."

- [ ] **Step 6: Commit**

```bash
git add src/i18n.rs src/ui/db_tree.rs src/cli tests/snapshots CHANGELOG.md
git commit -m "feat(describe): TTL and partial index marks in the CLI and MCP"
```

### Task 4: JSON na ordem em que foi montado (`preserve_order`)

**Files:**
- Modify: `Cargo.toml` (`serde_json = { version = "1", features = ["preserve_order"] }`),
  `Cargo.lock`, `src/cli/render.rs` (teste)
- Snapshots: `src/mcp/snapshots/databasetui__mcp__tools__tests__tools_snapshot.snap`, o
  único snapshot em JSON (os `describe_json` e `connections_*` do CLI são texto e não mudam)

**Interfaces:**
- Produces: `serde_json::Map` preserva a ordem de inserção em todo o crate. O que as Tasks 5,
  10 e 11 assumem: as chaves de uma linha saem na ordem das colunas; o envelope sai na ordem
  do `json!`.

- [ ] **Step 1: Escrever o teste que falha**

```rust
#[test]
fn query_json_keeps_column_order() {
    let o = outcome_named(&["z", "a", "m"], vec![vec![Value::Int(1), Value::Int(2), Value::Int(3)]]);
    let mut out = Vec::new();
    query(&mut out, &mut io::sink(), OutFormat::Json, &o, None, Dialect::Postgres).unwrap();
    let text = String::from_utf8(out).unwrap();
    let (z, a, m) = (text.find("\"z\"").unwrap(), text.find("\"a\"").unwrap(), text.find("\"m\"").unwrap());
    assert!(z < a && a < m, "{text}");
    assert!(text.find("\"columns\"").unwrap() < text.find("\"rows\"").unwrap());
}
```

(`fn outcome_named(names: &[&str], rows: Vec<Vec<Value>>) -> QueryOutcome`: helper novo do
módulo de testes, ao lado do `outcome(rows, truncated)` que já existe; colunas `text`.)

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib query_json_keeps_column_order`
Expected: FAIL (`"a"` sai antes de `"z"`).

- [ ] **Step 3: Ligar a feature**

Trocar a linha do `Cargo.toml`; o primeiro `cargo build` atualiza o `Cargo.lock`, onde só a
lista de dependências de `serde_json` ganha `indexmap` (e `foldhash`, também já presente).
Conferir que `cargo tree -i indexmap`
mostra a mesma versão de antes e que nenhum pacote novo entrou (`git diff Cargo.lock`).

- [ ] **Step 4: Rodar e revisar**

Run: `cargo test`
Expected: FAIL só em `tools_snapshot` e em testes que comparam texto JSON; em cada um a
diferença é só a ordem das chaves. `cargo insta review` aceitando só isso; testes de texto
ajustados para a nova ordem. Depois: PASS.

Run: `scripts/check-tls-deps.sh` e `cargo +1.94 check --all-targets --locked`
Expected: limpos.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src tests
git commit -m "feat(json): keep the order of keys in JSON output"
```

### Task 5: Extended JSON na exportação e no copiar como JSON

**Files:**
- Modify: `src/db/mongo/convert.rs` (recebe `document_json`, `value_json`, `object_id` e seus
  testes), `src/result_text.rs` (usa `convert::document_json`), `src/export/mod.rs`
  (`ExportOptions::documents`, `Exporter`), os literais de `ExportOptions` (`src/ui/modal.rs`
  ~860 e ~2921, `src/app/results.rs` ~129 e ~749, `src/headless/run.rs` ~652,
  `src/export/job.rs` ~745, `src/cli/render.rs` ~52, e os testes de `src/export/mod.rs` ~825,
  ~1013, ~1077, ~1174, ~1213), `src/ui/modal.rs` (`ExportFormState::new` e o campo),
  `src/app/results.rs` (`copy_selection`, `open_export`), `CHANGELOG.md`
- Test: `src/export/mod.rs`, `tests/mongo_flow.rs`

**Interfaces:**
- Produces:
  - `pub fn document_json(names: &[String], row: &[Value]) -> String` em
    `db::mongo::convert` (compacto, `Missing` omitido, `Value::Other("ObjectId(\"…\")")` →
    `{"$oid":…}`, `Timestamp` → `{"$date":…}`, `Uuid` → `{"$uuid":…}`, `Bytes` → `$binary`,
    `Decimal` → `$numberDecimal`, `Json`/Extended JSON em `Other` embutidos). O corpo é o de
    hoje em `result_text`, só com `names` no lugar de `columns`.
  - `ExportOptions { headers, table, dialect, pub documents: bool }`: com `documents`, os
    formatos `Json` e `JsonLines` escrevem cada linha com `document_json(&self.keys, row)`;
    os outros formatos ignoram o campo.
  - `ExportFormState::new(format, stem, can_export_all, table, headers, dialect, documents:
    bool)`, guardado e passado ao `ExportOptions` de `request()`.
  - Na TUI, `documents = language == Language::MongoShell` em `copy_selection` e em
    `open_export`. No CLI, `render::export` passa `false` por enquanto (a Task 10 liga).

- [ ] **Step 1: Escrever o teste que falha**

Em `src/export/mod.rs`:

```rust
#[test]
fn json_export_of_documents_is_extended_json() {
    let cols = |names: &[&str]| names.iter().map(|n| Column { name: (*n).into(), type_name: String::new() }).collect::<Vec<_>>();
    let columns = cols(&["_id", "at", "n", "far", "d", "u", "big", "nan", "gone"]);
    let row = vec![
        Value::Other("ObjectId(\"65a1b2c3d4e5f60718293a4b\")".into()),
        Value::Timestamp("2026-12-12T10:00:00.000Z".into()),
        Value::Int(1),
        Value::Other(r#"{"$date":{"$numberLong":"253402300800000"}}"#.into()),
        Value::Decimal("1.10".into()),
        Value::Uuid("6f1c1e2a-1b2c-4d3e-8f40-5a6b7c8d9e0f".into()),
        Value::Int(9_007_199_254_740_993),
        Value::Float(f64::NAN),
        Value::Missing,
    ];
    let opts = ExportOptions { headers: true, table: "t".into(), dialect: Dialect::Generic, documents: true };
    let out = to_string(Format::JsonLines, &opts, &columns, &[row.clone()]);
    assert_eq!(
        out.trim_end(),
        concat!(
            r#"{"_id":{"$oid":"65a1b2c3d4e5f60718293a4b"},"at":{"$date":"2026-12-12T10:00:00.000Z"},"#,
            r#""n":1,"far":{"$date":{"$numberLong":"253402300800000"}},"d":{"$numberDecimal":"1.10"},"#,
            r#""u":{"$uuid":"6f1c1e2a-1b2c-4d3e-8f40-5a6b7c8d9e0f"},"big":9007199254740993,"#,
            r#""nan":{"$numberDouble":"NaN"}}"#
        )
    );
    // Without `documents` the grid's text stays.
    let plain = ExportOptions { documents: false, ..opts };
    let out = to_string(Format::JsonLines, &plain, &columns[..1], &[row[..1].to_vec()]);
    assert!(out.contains(r#""ObjectId(\"65a1b2c3d4e5f60718293a4b\")""#), "{out}");
}
```

Em `tests/mongo_flow.rs`, com os helpers do arquivo (`app_on`, `run`) e o padrão de
`copy_cell_and_range` de `tests/app_flow.rs` (uma célula só copia o `full_text`, por isso a
seleção tem duas linhas):

```rust
#[test]
fn mongo_copy_as_json_lines_is_extended_json() {
    use databasetui::clipboard::osc52_sequence;
    let a = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
    let b = ObjectId::parse_str("65a1b2c3d4e5f60718293a4c").unwrap();
    let mut t = app_on("mongo-copy-json", vec![doc! {"_id": a, "n": 1}, doc! {"_id": b, "n": 2}]);
    run(&mut t, "db.c.find()");
    t.key(KeyCode::Down, KeyModifiers::ALT); // the grid
    t.key(KeyCode::Down, KeyModifiers::SHIFT); // two rows
    t.key(KeyCode::Right, KeyModifiers::SHIFT); // both columns (Shift extends, app/nav.rs)
    t.key(KeyCode::Char('Y'), KeyModifiers::SHIFT);
    assert!(matches!(t.app.modal(), Some(Modal::CopyAs(_))));
    // TSV -> JSON -> JSON Lines (the order of `Format::ALL`).
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Enter);
    let out = t.app.take_terminal_output();
    let want = "{\"_id\":{\"$oid\":\"65a1b2c3d4e5f60718293a4b\"},\"n\":1}\n\
                {\"_id\":{\"$oid\":\"65a1b2c3d4e5f60718293a4c\"},\"n\":2}\n";
    assert!(out.contains(&osc52_sequence(want).unwrap()), "{out:?}");
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib json_export_of_documents` e
`cargo test --test mongo_flow mongo_copy_as_json_lines`
Expected: FAIL (o campo `documents` não existe).

- [ ] **Step 3: Mover e implementar**

Mover as três funções e seus testes de `result_text` para `convert`; `result_text` chama
`convert::document_json(&names, row)` com os nomes das colunas. Acrescentar `documents` a
todos os literais (o compilador aponta cada um).

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (os snapshots da visão de texto `mongo_flow__text_view*` não mudam).

- [ ] **Step 5: CHANGELOG e commit**

`[Unreleased]`: "- MongoDB results exported or copied as JSON or JSON Lines are written in
relaxed Extended JSON (`$oid`, `$date`, …), in the order of each document's keys."

```bash
git add src CHANGELOG.md
git commit -m "feat(export): MongoDB documents as Extended JSON in JSON exports"
```

### Task 6: `[mongodb]` lido sem a UI

**Files:**
- Modify: `src/config/settings.rs` (`MongoSettings::load`), `src/headless/mod.rs`
  (`mongo_settings`)

**Interfaces:**
- Produces:
  - `impl MongoSettings { pub fn load(path: &Path) -> (MongoSettings, Vec<String>) }`
    (decisão 11).
  - `pub fn mongo_settings(config_dir: &Path, err: &mut dyn Write) -> MongoSettings` em
    `headless`: lê `config_dir.join("config.toml")` e escreve cada aviso como
    `databasetui: warning: {aviso}\n`. As Tasks 10 e 11 chamam.

- [ ] **Step 1: Escrever os testes que falham**

Em `src/config/settings.rs`:

```rust
#[test]
fn mongo_settings_load_reads_only_the_mongodb_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[editor]\ntab_width = \"x\"\n[mongodb]\nsample_size = 5\nstack_limit_kb = 1\n").unwrap();
    let (m, warnings) = MongoSettings::load(&path);
    assert_eq!(m.sample_size, 5);
    assert_eq!(m.stack_limit_kb, MongoSettings::default().stack_limit_kb);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("stack_limit_kb"), "{warnings:?}");
}

#[test]
fn mongo_settings_load_missing_is_silent_and_bad_toml_warns() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(MongoSettings::load(&dir.path().join("none.toml")), (MongoSettings::default(), vec![]));
    let bad = dir.path().join("config.toml");
    std::fs::write(&bad, "[mongodb\n").unwrap();
    let (m, warnings) = MongoSettings::load(&bad);
    assert_eq!(m, MongoSettings::default());
    assert_eq!(warnings.len(), 1);
}
```

Em `src/headless/mod.rs`, `mongo_settings_prints_warnings_with_the_cli_prefix`: um
`config.toml` com `[mongodb]\nsample_size = 0\n` dá o padrão e escreve uma linha que começa
com `databasetui: warning: ` e contém `sample_size`.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- mongo_settings`
Expected: FAIL (funções inexistentes).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/config/settings.rs src/headless/mod.rs
git commit -m "feat(config): read [mongodb] without the TUI"
```

### Task 7: um contexto limpo por chamada (`Session::reset_context`)

**Files:**
- Modify: `src/db/mod.rs` (trait `Session`), `src/db/net.rs` (`Tunneled`),
  `src/db/mongo/session.rs`

**Interfaces:**
- Produces: `fn reset_context(&mut self) {}` no trait `Session`, com doc: "Forgets what
  earlier statements left behind (variables, `use`), so the next statement starts as on a new
  session. Only sessions with a script context (MongoDB) do anything." `Tunneled` repassa.
  `MongoSession::reset_context`: `*lock(&self.interrupter) = Interrupter::new()`,
  `self.engine = None`, `self.database = self.home.clone()`, `self.context_lost = false`.

- [ ] **Step 1: Escrever os testes que falham**

Em `src/db/mongo/session.rs`, com os helpers que o módulo de testes já tem:
`open(host, read_only) -> Box<dyn Session>` (sobre `config(host)`, cujo `database` é `None`:
o `home` é `DEFAULT_DATABASE`, `"test"`), `target(host) -> ConnectTarget` e
`run(&mut Box<dyn Session>, js) -> (Vec<SinkMsg>, Result<ExecSummary, DbError>)`:

```rust
#[tokio::test(flavor = "multi_thread")]
async fn reset_context_forgets_variables_and_use() {
    register_fake_docs(FakeDocs::new("fake://sess-reset"));
    let mut s = open("fake://sess-reset", true).await;
    assert!(run(&mut s, "var x = 1").await.1.is_ok());
    assert!(run(&mut s, "use outro").await.1.is_ok());
    assert_eq!(s.current_database(), Some("outro"));
    s.reset_context();
    assert_eq!(s.current_database(), Some(DEFAULT_DATABASE));
    let (_, res) = run(&mut s, "x").await;
    assert!(
        matches!(&res, Err(DbError::Query { message, .. }) if message.contains("x is not defined")),
        "{res:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_context_after_a_lost_engine_shows_no_notice() {
    register_fake_docs(FakeDocs::new("fake://sess-reset-lost"));
    let mut m = MongoSession::new(
        fake_docs_backend("fake://sess-reset-lost").unwrap(),
        &target("fake://sess-reset-lost"),
        "8.0.4".into(),
    );
    m.lose_engine(); // private: reachable only on the concrete type
    m.reset_context();
    let mut s: Box<dyn Session> = Box::new(m);
    let (msgs, res) = run(&mut s, "1").await;
    assert!(res.is_ok(), "{res:?}");
    assert!(!msgs.iter().any(|m| matches!(m, SinkMsg::Log(_))), "{msgs:?}");
}
```

Em `src/db/net.rs`, ao lado do teste que já monta `Tunneled::new(driver.connect(&target)
.await.unwrap(), crate::ssh::tunnel::paths_only_lease(Path::new("/nowhere"), 5432))`:

```rust
#[tokio::test(flavor = "multi_thread")]
async fn tunneled_forwards_reset_context() {
    register_fake_docs(FakeDocs::new("fake://net-reset"));
    // A MongoDB config at the fake host (the literal of `config` in the session tests).
    let target = ConnectTarget { config: mongo_config("fake://net-reset"), ..fake_target() };
    let driver = fake_driver(&target.config).unwrap();
    let lease = crate::ssh::tunnel::paths_only_lease(Path::new("/nowhere"), 27017);
    let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    assert!(s.execute("use outro", tx).await.is_ok());
    while rx.try_recv().is_ok() {}
    assert_eq!(s.current_database(), Some("outro"));
    s.reset_context();
    assert_eq!(s.current_database(), Some("test"));
}
```

(`mongo_config(host) -> ConnectionConfig` é um helper novo do módulo de testes, com o mesmo
literal de `config` dos testes de `session.rs`; `fake_target()` é o `ConnectTarget` que o
teste vizinho monta, extraído para um helper. Sem o repasse, o padrão vazio deixa
`current_database` em `"outro"`.)

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- reset_context`
Expected: FAIL (método inexistente).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db
git commit -m "feat(mongo): reset a session's script context"
```

### Task 8: scripts Mongo no núcleo sem UI

**Files:**
- Modify: `src/headless/run.rs` (`QueryOutcome::log`, `execute_on`, `run_script`, `take`,
  `describe`, `split_name`, `connect`), `src/headless/access.rs` (`decide_in`),
  `src/headless/error.rs` (`CliError::log`, `with_log`, `MONGO_WRITES_LATER`, `from_db`),
  os literais de `QueryOutcome` e `CliError` que o compilador apontar (em `src/cli`,
  `src/mcp` e testes)
- Test: `src/headless/run.rs`, `src/headless/access.rs`, `src/headless/error.rs`

**Interfaces:**
- Consumes: `Session::reset_context` (Task 7), `mongo::split_statements`.
- Produces:
  - `QueryOutcome { …, pub log: Vec<String> }`; `CliError { …, pub log: Vec<String> }` e
    `pub fn with_log(self, log: Vec<String>) -> Self`; `pub const MONGO_WRITES_LATER: &str`
    (decisão 2) em `headless::error`, dica de `from_db(DbError::OpRefused { .. })`.
  - `pub fn decide_in(lang: Language, sql: &str, production: bool, flags: WriteFlags) ->
    Result<Plan, CliError>` (decisão 2).
  - `pub fn split_name(lang: Language, arg: &str) -> (Option<&str>, &str)` (decisão 9).
  - `execute_on(session, kind, sql, plan, limit, deadline, interrupt)` com a mesma
    assinatura: para `Language::for_kind(kind) == MongoShell`, `Plan::Write` dá
    `CliError::new(ErrorCode::ReadOnly, "MongoDB runs read-only here.").with_hint(MONGO_WRITES_LATER)`
    sem tocar na sessão; `Plan::ReadOnly` vai para `run_script(session, script, limit,
    deadline, interrupt)` (decisões 3–6).
  - `connect` sem a chamada a `ensure_supported` (a função continua, usada pelo CLI até a
    Task 10 e pelo MCP até a Task 11, que a apaga); `run_query` igual.
  - `describe` não devolve "No table" quando o produto é `Product::Mongodb`.

- [ ] **Step 1: Escrever os testes que falham**

Helper do módulo de testes de `run.rs`: `fn mongo_target(host: &str) -> Target` (rede, porta
27017, usuário vazio, `database: Some("loja")`, `PasswordMode::None`, `TlsMode::Disable`,
`mongo: Some(MongoParams::default())`, `kind: DriverKind::Mongodb`) e
`async fn mongo_run(host: &str, script: &str, limit: Option<usize>) -> Result<QueryOutcome,
CliError>` (chama `run_query` com `Plan::ReadOnly`, prazo de 10 s, `std::future::pending()`).
Todos `#[tokio::test(flavor = "multi_thread")]`:

```rust
async fn mongo_script_returns_the_last_result_and_the_whole_log() {
    register_fake_docs(FakeDocs::new("fake://run-script").collection("loja", "c", vec![doc! {"_id": 1, "n": 2}]));
    let o = mongo_run("fake://run-script", "print('a'); var k = 1\nprint('b', k)\ndb.c.find()", None).await.unwrap();
    assert_eq!(o.log, ["a", "b 1"]);
    assert_eq!(o.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["_id", "n"]);
    assert_eq!(o.rows, [vec![Value::Int(1), Value::Int(2)]]);
}

async fn mongo_an_earlier_cursor_is_dropped() {
    let docs: Vec<Document> = (0..5000).map(|i| doc! {"_id": i}).collect();
    let srv = register_fake_docs(FakeDocs::new("fake://run-drop").collection("loja", "a", docs).collection("loja", "b", vec![doc! {"_id": "b"}]));
    let o = mongo_run("fake://run-drop", "db.a.find(); print('x'); db.b.find()", None).await.unwrap();
    assert_eq!(o.log, ["x"]);
    assert_eq!(o.rows, [vec![Value::Text("b".into())]]);
    // The cursor on `a` was dropped after a few batches: reading it all is 50 batches of 100.
    // (`close loja.a` alone proves nothing: the fake records it on every drop.)
    // A few: the engine may peek one document, and one batch may be in flight at the drop.
    assert!(srv.batches("loja.a") < 10, "{}", srv.batches("loja.a"));
}

async fn mongo_each_call_starts_a_fresh_context() {
    register_fake_docs(FakeDocs::new("fake://run-fresh"));
    // On one session (as the MCP's cache): `execute_on` twice.
    let mut s = connect(&mongo_target("fake://run-fresh"), None, &ctx(), Duration::from_secs(5), true).await.unwrap();
    execute_on(s.as_mut(), DriverKind::Mongodb, "var x = 1; use outro", Plan::ReadOnly, None, far(), pending()).await.unwrap();
    assert_eq!(s.current_database(), Some("loja"), "the end of a script resets too");
    let e = execute_on(s.as_mut(), DriverKind::Mongodb, "x", Plan::ReadOnly, None, far(), pending()).await.unwrap_err();
    assert!(e.message.contains("x is not defined"), "{e:?}");
}

async fn mongo_writes_are_refused_by_every_route() {
    let srv = register_fake_docs(FakeDocs::new("fake://run-writes").collection("loja", "c", vec![]));
    let e = mongo_run("fake://run-writes", "print('before'); db.c.insertOne({a: 1})", None).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ReadOnly);
    assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
    assert_eq!(e.log, ["before"]);
    // The barrier's refusal cannot be caught (spec decision 31): `catch` never runs.
    let e = mongo_run("fake://run-writes", "try { db.c.insertOne({}) } catch (err) { print('caught') }", None).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ReadOnly);
    assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
    assert!(e.log.is_empty(), "{:?}", e.log);
    // A write plan never reaches the session.
    let mut s = connect(&mongo_target("fake://run-writes"), None, &ctx(), Duration::from_secs(5), true).await.unwrap();
    let e = execute_on(s.as_mut(), DriverKind::Mongodb, "db.c.find()", Plan::Write { implicit_commit: false }, None, far(), pending()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ReadOnly);
    // Nothing on the collection reached the server.
    assert!(srv.ops().iter().all(|op| !op.contains("loja.c")), "{:?}", srv.ops());
}

async fn mongo_script_errors_say_line_and_column_and_keep_the_log() {
    register_fake_docs(FakeDocs::new("fake://run-error"));
    let e = mongo_run("fake://run-error", "print('ok')\n  nope()", None).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Database);
    assert!(e.message.ends_with("(line 2, column 3)"), "{}", e.message);
    assert_eq!(e.log, ["ok"]);
}

async fn mongo_script_log_is_capped() {
    register_fake_docs(FakeDocs::new("fake://run-log"));
    // Each statement stays under the engine's own cap; together they do not.
    let script = "print('x'.repeat(600000))\nprint('y'.repeat(600000))\nprint('z')\n1";
    let o = mongo_run("fake://run-log", script, None).await.unwrap();
    let bytes: usize = o.log.iter().map(String::len).sum();
    assert!(bytes <= LOG_LIMIT + 64, "{bytes}");
    // Translated text: the locale is process-wide in lib tests (another test may set pt-BR).
    assert_eq!(o.log.last().map(String::as_str), Some(tr(Msg::MongoOutputCut)));
    assert!(!o.log.iter().any(|l| l == "z"), "nothing after the cut");
}

async fn mongo_describe_takes_the_collection_name_whole() {
    register_fake_docs(FakeDocs::new("fake://run-describe")
        .collection("outro", "a.b", vec![doc! {"_id": 1, "x": "y"}])
        .collection("loja", "vazia", vec![]));
    let mut s = connect(&mongo_target("fake://run-describe"), Some("outro"), &ctx(), Duration::from_secs(5), true).await.unwrap();
    let (schema, name) = split_name(Language::MongoShell, "a.b");
    assert_eq!((schema, name), (None, "a.b"));
    let db = default_schema(s.as_mut()).await.unwrap();
    assert_eq!(db, "outro");
    let d = describe(s.as_mut(), &db, name).await.unwrap();
    assert_eq!(d.detail.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["_id", "x"]);
    // An empty collection is not "No table".
    assert!(describe(s.as_mut(), "loja", "vazia").await.unwrap().detail.columns.is_empty());
    assert_eq!(split_name(Language::Sql(Dialect::Postgres), "public.t"), (Some("public"), "t"));
}
```

(`far()` = `Instant::now() + Duration::from_secs(10)`; `pending()` =
`std::future::pending::<()>()`. `FakeDocs::collection` com `vec![]` cria uma coleção que
existe e está vazia.)

Em `src/headless/access.rs`:

```rust
#[test]
fn mongo_is_always_read_only_and_needs_a_statement() {
    let all = WriteFlags { write: true, allow_production: true };
    assert_eq!(decide_in(Language::MongoShell, "db.c.insertOne({})", true, all), Ok(Plan::ReadOnly));
    let e = decide_in(Language::MongoShell, "  // nada\n", false, all).unwrap_err();
    assert_eq!(e.code, ErrorCode::Rejected);
    assert_eq!(e.message, "Nothing to run: the script has no statement.");
    assert_eq!(
        decide_in(Language::Sql(Dialect::Postgres), "select 1", false, WriteFlags::default()),
        decide("select 1", Dialect::Postgres, false, WriteFlags::default())
    );
}
```

Em `src/headless/error.rs`:

```rust
#[test]
fn op_refused_gets_the_writes_later_hint() {
    let e = CliError::from_db(DbError::OpRefused {
        op: "db.c.insertOne".into(),
        class: crate::db::mongo::barrier::OpClass::Write,
        read_only: true,
    });
    assert_eq!(e.code, ErrorCode::ReadOnly);
    assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
    assert!(e.log.is_empty());
    // Other errors keep no hint.
    assert_eq!(CliError::from_db(DbError::Timeout).hint, None);
}
```

O teste `connect_refuses_mongodb_before_anything_else` é apagado.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- mongo_ op_refused_gets`
Expected: FAIL (`decide_in`, `split_name`, `log` inexistentes).

- [ ] **Step 3: Implementar**

`run_script`, nesta ordem:

```text
reset_context
para cada faixa r de split_statements(script), i = índice:
    último = (i == n-1)
    roda session.execute(&script[r]) com o laço de hoje (interrupção, prazo, rx, exec),
        um cancel_handle por statement
    não-último: canal de capacidade 1; guarda Log; no primeiro Columns/Rows larga rx (sem cancel)
    último: take() como hoje, com o limite e cancel_on_limit
    log total > LOG_LIMIT → corta e põe tr(Msg::MongoOutputCut) uma vez
    erro → posição (linha, coluna) se Query{position}, with_log(log), reset_context, devolve
reset_context
QueryOutcome { columns, rows, truncated, summary do último, elapsed total, implicit_commit: false, log }
```

O laço de um statement sai de `execute_on` para uma função privada reaproveitada pelo SQL e
pelo Mongo (`run_one(session, sql, limit, keep_rows: bool, cancel_on_limit, deadline,
interrupt, sink_state)`); a assinatura exata fica a critério de quem implementa, desde que o
caminho SQL não mude de comportamento.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS. O CLI e o MCP ainda recusam Mongo na própria guarda (`prepare`, `target`):
os testes `cli_refuses_mongodb_connections` e `mcp_query_on_mongodb_is_rejected` continuam
passando até as Tasks 10 e 11.

- [ ] **Step 5: Commit**

```bash
git add src tests
git commit -m "feat(headless): run read-only MongoDB scripts with their log"
```

### Task 9: `--url mongodb://`

**Files:**
- Modify: `src/headless/target.rs` (`parse_url`)

**Interfaces:**
- Produces: `parse_url` aceita `mongodb://` e `mongodb+srv://` (decisão 12). A mensagem de
  URL sem `://` (`target.rs` ~151) passa a "expected postgres://, postgresql://, mysql://,
  mariadb://, mongodb://, mongodb+srv:// or sqlite:<path>"; a de esquema desconhecido
  ("unknown scheme '…'") fica como está.
- Entre esta task e a 10, `tables`/`describe --url mongodb://` já funcionam pelo CLI com o
  `[mongodb]` padrão (a guarda de `prepare` só olha conexões salvas); é inofensivo, só leitura,
  e a Task 10 completa.

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[test]
fn parses_mongodb_urls() {
    let c = parse_url("mongodb://ana@db.local:27018/loja?authSource=admin&tls=true", false).unwrap();
    assert_eq!(c.kind, DriverKind::Mongodb);
    assert_eq!(c.id, "url:db.local/loja");
    let ConnectionParams::Network { host, port, user, database, password, tls, mongo, .. } = &c.params else { panic!() };
    assert_eq!((host.as_str(), *port, user.as_str()), ("db.local", 27018, "ana"));
    assert_eq!(database.as_deref(), Some("loja"));
    assert_eq!(*password, PasswordMode::Ask);
    assert_eq!(*tls, TlsMode::VerifyFull); // `uri::parse` maps tls=true to VerifyFull
    assert_eq!(mongo.as_ref().unwrap().auth_source.as_deref(), Some("admin"));

    let s = parse_url("mongodb+srv://cluster0.example.net/", false).unwrap();
    let ConnectionParams::Network { port, user, password, tls, mongo, .. } = &s.params else { panic!() };
    assert!(mongo.as_ref().unwrap().srv);
    assert_eq!((*port, user.as_str(), *password), (27017, "", PasswordMode::None));
    assert_eq!(*tls, TlsMode::Prefer);
}

#[test]
fn mongodb_urls_refuse_a_password_and_several_hosts() {
    let e = parse_url("mongodb://ana:segredo@h/db", false).unwrap_err();
    assert_eq!(e.code, ErrorCode::Usage);
    assert!(e.hint.unwrap().contains("DATABASETUI_PASSWORD"));
    let e = parse_url("mongodb://h1,h2,h3/db", false).unwrap_err();
    assert_eq!(e.message, "invalid --url: 3 hosts; give one host, or a mongodb+srv:// address");
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- mongodb_urls parses_mongodb_urls`
Expected: FAIL ("unknown scheme 'mongodb'").

- [ ] **Step 3: Implementar**

O ramo Mongo vem antes do `split_once("://")` do SQL e converte `ParsedUri` →
`ConnectionConfig`; um `UriError` vira `bad(&e.message())` (em inglês, porque o CLI fixa
`Locale::En`).

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/headless/target.rs
git commit -m "feat(cli): --url accepts mongodb:// and mongodb+srv://"
```

### Task 10: a frente do CLI

**Files:**
- Modify: `src/cli/exec.rs` (`dispatch`, `prepare`, `Work::open`), `src/cli/render.rs`
  (`query`, `error`, `export`, o teste `query_json_keeps_column_order` da Task 4),
  `src/cli/help.rs` (`COMMANDS`, `CONNECTION_OPTIONS`), `src/mcp/reply.rs` (`query(o, lang)`,
  `err` com `log`, e as cinco chamadas `query(…, Dialect::…)` dos seus testes),
  `src/mcp/server.rs` (a chamada `reply::query(o, …)` de `statement`), `tests/cli_flow.rs`,
  `tests/cli.rs`, `docs/en/guides/cli.md`, `docs/pt-BR/guides/cli.md`, `CHANGELOG.md`

**Interfaces:**
- Consumes: `decide_in`, `split_name`, `QueryOutcome::log`, `CliError::log` (Task 8);
  `headless::mongo_settings` (Task 6); `ExportOptions::documents` (Task 5).
- Produces:
  - `render::query(out, err, f, o, limit, lang: Language)` (troca `dialect: Dialect` por
    `lang`; o dialeto da exportação é `lang.sql_dialect().unwrap_or(Dialect::Generic)`, e
    `documents = lang == Language::MongoShell`). JSON de Mongo: o envelope de hoje mais
    `"log": [...]` depois de `elapsed_ms`; as linhas pelo `Exporter` com `documents`. Texto:
    decisão 5.
  - `render::error` escreve `error.log` (JSON) ou as linhas do log no stderr antes da
    mensagem (texto).
  - `prepare(paths: &AppPaths, store, peers, conn, err: &mut dyn Write)` e
    `Work::open(paths, store, peers, conn, err)`: quando `target.cfg.kind ==
    DriverKind::Mongodb`, `ctx.mongo = headless::mongo_settings(&paths.config_dir, err)`.
  - `dispatch`: `Query` usa `access::decide_in(Language::for_kind(kind), …)` no lugar do
    `match` que devolvia `mongodb_unsupported`; `prepare` não chama mais `ensure_supported`;
    `Describe` usa `run::split_name`. `cli_refuses_mongodb_connections` é apagado.
  - `mcp::reply::query` passa a receber `lang: Language` (a Task 11 usa).

- [ ] **Step 1: Escrever os testes que falham**

Em `src/cli/render.rs` (sem rede: `QueryOutcome` montado à mão):

```rust
#[test]
fn query_json_of_documents_is_extended_json_in_document_order() {
    let o = QueryOutcome {
        log: vec!["hi".into()],
        ..outcome_named(&["_id", "b", "a"], vec![
            vec![Value::Other("ObjectId(\"65a1b2c3d4e5f60718293a4b\")".into()), Value::Missing, Value::Int(1)],
        ])
    };
    let mut out = Vec::new();
    query(&mut out, &mut io::sink(), OutFormat::Json, &o, None, Language::MongoShell).unwrap();
    let v: Json = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["rows"][0], json!({"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "a": 1}));
    assert_eq!(v["log"], json!(["hi"]));
    let text = String::from_utf8(out).unwrap();
    assert!(text.find("\"$oid\"").unwrap() < text.find("\"a\": 1").unwrap());
    // SQL has no `log`.
    let mut out = Vec::new();
    query(&mut out, &mut io::sink(), OutFormat::Json, &outcome_named(&["x"], vec![]), None, Language::Sql(Dialect::Postgres)).unwrap();
    assert!(serde_json::from_slice::<Json>(&out).unwrap().get("log").is_none());
}

#[test]
fn mongo_log_goes_above_the_table_and_to_stderr_otherwise() {
    let o = QueryOutcome { log: vec!["hi".into()], ..outcome_named(&["n"], vec![vec![Value::Int(1)]]) };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    query(&mut out, &mut err, OutFormat::Table, &o, None, Language::MongoShell).unwrap();
    assert!(String::from_utf8(out).unwrap().starts_with("hi\n"));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    query(&mut out, &mut err, OutFormat::Csv, &o, None, Language::MongoShell).unwrap();
    assert_eq!(String::from_utf8(err).unwrap(), "hi\n");
    assert!(!String::from_utf8(out).unwrap().contains("hi"));
    let mut out = Vec::new();
    query(&mut out, &mut io::sink(), OutFormat::Jsonl, &o, None, Language::MongoShell).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().lines().next(), Some(r#"{"log":["hi"]}"#));
}

#[test]
fn errors_carry_the_log() {
    let e = CliError::new(ErrorCode::Database, "boom").with_log(vec!["a".into()]);
    let mut out = Vec::new();
    error(&mut out, &mut io::sink(), OutFormat::Json, &e).unwrap();
    assert_eq!(serde_json::from_slice::<Json>(&out).unwrap()["error"]["log"], json!(["a"]));
    let mut err = Vec::new();
    error(&mut io::sink(), &mut err, OutFormat::Table, &e).unwrap();
    assert_eq!(String::from_utf8(err).unwrap(), "a\ndatabasetui: boom\n");
}
```

Em `tests/cli_flow.rs` (binário; nada conecta), no lugar de `cli_refuses_mongodb_connections`:

```rust
#[test]
fn cli_takes_mongodb_scripts_up_to_the_connection() {
    let h = Home::new();
    let path = h.config_dir().join("connections.toml");
    let mut toml = std::fs::read_to_string(&path).unwrap();
    toml.push_str(MONGO_TOML);
    std::fs::write(&path, toml).unwrap();
    let o = h.run(&["query", "-c", "mongo", "// only a comment", "--format", "json"]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert_eq!(json(&o)["error"]["message"], "Nothing to run: the script has no statement.");
    let o = h.run(&["query", "--url", "mongodb://ana:pw@h/db", "db.c.find()", "--format", "json"]);
    assert_eq!(o.status.code(), Some(2));
    // A bad [mongodb] is a warning only for MongoDB connections.
    std::fs::write(h.config_dir().join("config.toml"), "[mongodb]\nsample_size = 0\n").unwrap();
    let o = h.run(&["query", "-c", "demo", "select 1 as one"]);
    assert!(!stderr(&o).contains("warning"), "{}", stderr(&o));
    // `--timeout` takes whole seconds (args.rs).
    let o = h.run(&["query", "-c", "mongo", "db.c.find()", "--timeout", "1"]);
    assert!(stderr(&o).contains("databasetui: warning: ") && stderr(&o).contains("sample_size"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("not supported"), "{}", stderr(&o));
}
```

Em `tests/cli.rs`, `command_help_explains_options` ganha
`assert!(text.contains("mongodb://"), "{text}")` sobre a saída de `query --help` (não há
snapshot do texto de ajuda).

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- query_json_of_documents mongo_log_goes errors_carry_the_log`
Expected: FAIL. (`tests/cli_flow.rs` e `tests/cli.rs` falham também até o Step 3.)

- [ ] **Step 3: Implementar e escrever a ajuda**

`help.rs`: `CONNECTION_OPTIONS` lista `mongodb://[user@]host[:port]/[db]` e
`mongodb+srv://`; `COMMANDS` diz que em MongoDB `query` recebe um script mongosh (vários
statements, só leitura, resultado do último), `describe` recebe o nome inteiro da coleção e
o database vem de `-d`.

- [ ] **Step 4: Documentar no guia do CLI (en e pt-BR, mesmos títulos)**

`docs/*/guides/cli.md`, sem seção nova: em "Commands", o parágrafo de MongoDB (`query` recebe
um script mongosh, vários statements, resultado do último; `describe` com o nome inteiro da
coleção e `-d`), com um exemplo de script de três linhas e sua saída JSON; em "Access
rules", uma linha na tabela ou um parágrafo logo abaixo: em MongoDB toda chamada só lê,
`--write` e `--allow-production` não mudam nada, e a escrita é recusada antes do servidor
(código 3); em "Connections and passwords", as URLs `mongodb://` e `mongodb+srv://`; em
"Output formats", Extended JSON nos formatos JSON e onde vai o log; em "Errors and exit
codes", o `log` no erro; no bloco de exemplo sob "Databases" (o texto para o arquivo de
instruções do agente), a frase "On MongoDB connections, `query` takes a mongosh-style script
and only reads." e a equivalente em pt-BR.

- [ ] **Step 5: Rodar tudo**

Run: `cargo test`
Expected: PASS (`tests/docs_links.rs` incluso).

- [ ] **Step 6: CHANGELOG e commit**

`[Unreleased]`: "- The command line opens MongoDB connections, read-only: `query` runs a
mongosh-style script (several statements; the last one's result; what `print` wrote in
`log`), `tables`, `schemas` and `describe` list databases, collections and their fields,
and `--url` accepts `mongodb://` and `mongodb+srv://`. `config.toml`'s `[mongodb]` applies."

```bash
git add src/cli src/mcp/reply.rs src/mcp/server.rs tests/cli_flow.rs tests/cli.rs docs/en/guides/cli.md docs/pt-BR/guides/cli.md CHANGELOG.md
git commit -m "feat(cli): read-only MongoDB scripts"
```

### Task 11: a frente do MCP

**Files:**
- Modify: `src/headless/target.rs` (apaga a guarda), `src/mcp/mod.rs` (`run`: `ctx.mongo`),
  `src/mcp/server.rs` (`target`, `statement`,
  braço `Describe`, testes), `src/mcp/tools.rs` (`tools`, `instructions`, `parse`, textos),
  `src/mcp/reply.rs` (`query`, `fit`, `connections`, `err`), `src/mcp/access.rs` (`plan`,
  `access`), `tests/mcp_flow.rs`, `docs/en/guides/mcp.md`, `docs/pt-BR/guides/mcp.md`,
  `CHANGELOG.md`
- Snapshots: `src/mcp/snapshots/databasetui__mcp__tools__tests__tools_snapshot.snap`

**Interfaces:**
- Consumes: Tasks 6, 8, 10.
- Produces:
  - `mcp::access::plan(sql: &str, lang: Language, production: bool, execute: bool, p:
    &Policy) -> Result<Plan, CliError>` (por `decide_in`; as mensagens SQL de hoje ficam);
    `mcp::access::access(kind: DriverKind, production: bool, p: &Policy) -> &'static str`
    (`"read"` para Mongo).
  - `reply::query(o: QueryOutcome, lang: Language) -> Json`; `pub const MAX_LOG_BYTES: usize
    = 16 * 1024`; `query` **sempre** corta o log a `MAX_LOG_BYTES` (decisão 5) antes de chamar
    `fit`, cuja saída cedo quando a resposta cabe em 64 KiB fica como está; só então `fit`
    corta linhas.
  - `reply::connections` acrescenta `"language"` (`"sql"`/`"mongodb-shell"`) e usa o
    `access` novo; `reply::err` escreve `log` quando houver.
  - `Server::statement` usa `plan(&sql, Language::for_kind(kind), …)`; para Mongo, sempre
    `with_read` (mesmo com `execute`); `Describe` usa `run::split_name`.
  - `tools::parse` aceita `script` (decisão 7); textos novos (abaixo).
  - `mcp::run` faz `ctx.mongo = headless::mongo_settings(&paths.config_dir, &mut
    io::stderr())` antes de `ConnectContext` ir para `Sessions::new`.
  - `Server::target` não chama mais `ensure_supported`; `headless::target::{ensure_supported,
    mongodb_unsupported}` e o teste `mongodb_is_not_supported_yet` são apagados (decisão 13),
    e `mcp_query_on_mongodb_is_rejected` dá lugar ao teste abaixo.

Textos exatos (`tools.rs`):
- `instructions`: "SQL and MongoDB databases, through the user's saved connections.
  Connections are organized in groups (usually a company or client): when the user names a
  group, pass it as group.{scope} Start with list_connections: each connection says its
  language, \"sql\" or \"mongodb-shell\". Explore with list_schemas, list_tables and
  describe_table before writing a statement. SQL: one statement per call, each in its own
  transaction. MongoDB: pass a mongosh-style script (in script or sql); it may have several
  statements, runs in a fresh context on every call, returns the last statement's result
  plus what print() wrote in log, and only reads. {access} Select only the columns you need
  and keep limit small (default {DEFAULT_LIMIT}). Errors come back as {\"error\": {\"code\",
  \"message\", \"hint\"}}: follow the hint."
- Propriedade `script` de `query` e `execute`: "A mongosh-style script for a MongoDB
  connection (several statements allowed; the last one's result is returned). A synonym of
  sql: give one of the two."
- Descrição de `sql` ganha no fim: " On MongoDB, a mongosh-style script (see script)."
- `TABLE` (de `describe_table`): "Table, or schema.table when schema is not given. On
  MongoDB, the whole collection name (dots included); the database goes in schema."
- `execute`: a descrição ganha " On MongoDB connections it only reads, like query."
- `query`: a descrição passa a "Run exactly one read-only SQL statement (SELECT, WITH, SHOW,
  EXPLAIN, ...), or on a MongoDB connection a mongosh-style JavaScript script, and return its
  columns and rows as JSON. The database itself enforces read-only: a statement that writes
  is refused before it runs. Select only the columns you need." (spec §7.10: o agente sabe
  pela ferramenta que Mongo recebe JavaScript do shell.)
- `list_connections`: a descrição ganha, depois de `"write"` (what this server allows on
  it)": ", and \"language\": \"sql\" or \"mongodb-shell\" (what query takes)".

- [ ] **Step 1: Escrever os testes que falham**

Em `src/mcp/tools.rs`:

```rust
#[test]
fn script_is_a_synonym_of_sql() {
    let p = policy(false, false);
    let args = |v: Json| v.as_object().cloned();
    let a = parse("query", args(json!({"connection": "m", "script": "db.c.find()"})).as_ref(), &p).unwrap();
    let b = parse("query", args(json!({"connection": "m", "sql": "db.c.find()"})).as_ref(), &p).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        parse("query", args(json!({"connection": "m", "sql": "1", "script": "1"})).as_ref(), &p).unwrap_err(),
        "give either 'sql' or 'script', not both"
    );
    assert_eq!(
        parse("query", args(json!({"connection": "m"})).as_ref(), &p).unwrap_err(),
        "'sql' (or 'script') is required: the statement or script to run."
    );
}
```

Em `src/mcp/reply.rs`:

```rust
#[test]
fn mongo_replies_carry_log_and_language_and_cut_the_log_first() {
    let o = QueryOutcome {
        log: vec!["x".repeat(1000); 40],
        ..outcome(vec![vec![Value::Int(1)], vec![Value::Int(2)], vec![Value::Int(3)]])
    };
    let v = query(o, Language::MongoShell);
    let log = v["log"].as_array().unwrap();
    assert_eq!(log.last().unwrap(), "… log cut at 16 KB for this reply");
    assert!(log.len() < 40);
    assert_eq!(v["row_count"], 3);
    // The literal of `connections_carry_access_and_no_password`, as MongoDB on production.
    let c = ConnectionConfig {
        id: "m1".into(),
        name: "mongo".into(),
        group: None,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        kind: DriverKind::Mongodb,
        production: true,
        params: ConnectionParams::Network {
            host: "db".into(),
            port: 27017,
            user: String::new(),
            database: Some("loja".into()),
            password: PasswordMode::None,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo: Some(MongoParams::default()),
        },
    };
    let l = connections(&[c], &Policy { write: true, allow_production: true, max_rows: 100 });
    assert_eq!(l["connections"][0]["language"], "mongodb-shell");
    assert_eq!(l["connections"][0]["access"], "read");
}
```

Em `src/mcp/server.rs`, módulo de testes novo, em processo (`#[tokio::test(flavor =
"multi_thread")]`): `fn server(host: &str, write: bool) -> (tempfile::TempDir, Server)` monta
`AppPaths::under(dir)`, escreve um `connections.toml` com a conexão `mongo` (`id = "m1"`, `kind =
"mongodb"`, `host = "<host>"`, `port = 27017` — `port` não tem padrão —, `user = ""`,
`password = "none"`, `database = "loja"`), e
`Server { policy, paths, only: vec![], groups: vec![], group_names: vec![], timeout:
Duration::from_secs(5), sessions: Arc::new(Sessions::new(ConnectContext::headless(…),
IDLE)) }`.

```rust
async fn mcp_mongo_script_on_the_cached_session_is_fresh_each_call() {
    let srv = register_fake_docs(FakeDocs::new("fake://mcp-fresh").collection("loja", "c", vec![doc! {"_id": 1}]));
    let (_d, s) = server("fake://mcp-fresh", false);
    let call = |script: &str| Call::Query { conn: conn("mongo"), sql: script.into(), limit: 10 };
    let v = s.dispatch(call("var x = 1; use outro; print(db.getName())"), CancellationToken::new()).await.unwrap();
    // `use` logs its own line; translated text, since the locale is process-wide in lib tests.
    assert_eq!(v["log"], json!([trf(Msg::MongoSwitchedDb, &[("name", &"outro")]), "outro"]));
    let e = s.dispatch(call("x"), CancellationToken::new()).await.unwrap_err();
    assert!(e.message.contains("x is not defined"));
    let v = s.dispatch(call("db.c.find()"), CancellationToken::new()).await.unwrap();
    assert_eq!(v["rows"], json!([{"_id": 1}]));
    assert_eq!(s.sessions.opened(), 1, "one cached session");
    let _ = srv;
}

async fn mcp_mongo_execute_only_reads() {
    let srv = register_fake_docs(FakeDocs::new("fake://mcp-exec").collection("loja", "c", vec![]));
    let (_d, s) = server("fake://mcp-exec", true);
    let e = s.dispatch(Call::Execute { conn: conn("mongo"), sql: "db.c.insertOne({a: 1})".into(), limit: 10 }, CancellationToken::new()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::ReadOnly);
    assert!(srv.ops().iter().all(|op| !op.contains("loja.c")), "{:?}", srv.ops());
}

async fn mcp_mongo_describe_takes_the_name_whole() {
    register_fake_docs(FakeDocs::new("fake://mcp-describe").collection("outro", "a.b", vec![doc! {"_id": 1, "k": 2}]));
    let (_d, s) = server("fake://mcp-describe", false);
    let v = s.dispatch(Call::Describe { conn: conn("mongo"), table: "a.b".into(), schema: Some("outro".into()) }, CancellationToken::new()).await.unwrap();
    assert_eq!(v["columns"].as_array().unwrap().len(), 2);
}

async fn mcp_mongo_infinite_loop_times_out_and_the_next_call_works() {
    register_fake_docs(FakeDocs::new("fake://mcp-loop"));
    let (_d, mut s) = server("fake://mcp-loop", false);
    s.timeout = Duration::from_secs(1);
    let call = |script: &str| Call::Query { conn: conn("mongo"), sql: script.into(), limit: 10 };
    let e = s.dispatch(call("while (true) {}"), CancellationToken::new()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Timeout);
    s.timeout = Duration::from_secs(5);
    assert!(s.dispatch(call("1"), CancellationToken::new()).await.is_ok());
}
```

(`conn(name) -> Conn` com `database: None, group: None`. O campo `log` vem na raiz da
resposta, como `rows`; `describe` devolve o JSON de `render::describe`, cuja lista de campos é
`columns`.)

Em `tests/mcp_flow.rs` (binário; nada conecta), no lugar de
`mcp_query_on_mongodb_is_rejected`:

```rust
#[test]
fn mcp_lists_mongodb_with_its_language_and_rejects_an_empty_script() {
    let h = Home::new();
    let path = h.home().join("config").join("connections.toml");
    let mut toml = std::fs::read_to_string(&path).unwrap();
    toml.push_str(MONGO_TOML);
    std::fs::write(&path, toml).unwrap();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let r = m.call("list_connections", json!({}));
    let list = ok(&r)["connections"].as_array().unwrap().clone();
    let mongo = list.iter().find(|c| c["name"] == "mongo").unwrap();
    assert_eq!(mongo["language"], "mongodb-shell");
    assert_eq!(mongo["access"], "read");
    let r = m.call("query", json!({"connection": "mongo", "script": "// nada"}));
    assert_eq!(tool_err(&r)["message"], "Nothing to run: the script has no statement.");
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- script_is_a_synonym mongo_replies mcp_mongo`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e revisar o snapshot**

Run: `cargo test`
Expected: FAIL só em `tools_snapshot` (`script` nas duas ferramentas, `required` só com
`connection`, textos novos). `cargo insta review`: aceitar só isso. Depois: PASS.

- [ ] **Step 5: Documentar no guia do MCP (en e pt-BR, mesmos títulos)**

`docs/*/guides/mcp.md`: em "Permissions", MongoDB é somente leitura com qualquer flag; em
"Tools", a tabela ganha `script` em `query`/`execute` e `language` em `list_connections`;
em "Keep in mind", contexto novo por chamada, `log` cortado em 16 KB na resposta, Extended
JSON, nome inteiro da coleção em `describe_table`.

- [ ] **Step 6: CHANGELOG e commit**

`[Unreleased]`: "- The MCP server opens MongoDB connections, read-only: `query` (and
`execute`, which only reads there) takes a mongosh-style script as `script` or `sql`, each
call in a fresh context, with what `print` wrote in `log`; `list_connections` says each
connection's `language`."

```bash
git add src/mcp src/headless/target.rs tests/mcp_flow.rs docs/en/guides/mcp.md docs/pt-BR/guides/mcp.md CHANGELOG.md
git commit -m "feat(mcp): read-only MongoDB scripts"
```

### Task 12: CLI e MCP contra o MongoDB 6.0 e 8.0

**Files:**
- Create: `tests/common/mongo.rs`
- Modify: `tests/common/mod.rs` (`pub mod mongo;` e a lista do doc), `tests/common/net.rs`
  (`MONGO_NO_AUTH` público), `tests/net_mongo.rs`
  (usa `common::mongo`), `tests/net_cli.rs`, `tests/net_mcp.rs`, `CONTRIBUTING.md`

**Interfaces:**
- Produces (`tests/common/mongo.rs`, movidos de `tests/net_mongo.rs` sem mudar o corpo):
  `pub const DB: &str = "dbtui"`, `pub fn client_options(t: &Target) -> ClientOptions`,
  `pub fn client(t: &Target) -> Client`, `pub struct Scratch` com `new` e `database`,
  `pub async fn seed(t: &Target, db: &str, name: &str, docs: Vec<Document>)` — ganha o
  parâmetro `db` (hoje fixa `DB`; as chamadas de `net_mongo` passam `DB`), para o teste do
  nome com ponto num database próprio. `net_cli` e `net_mcp` (testes `#[test]` síncronos que
  rodam o binário) semeiam e contam com `tokio::runtime::Runtime::new().unwrap().block_on(...)`.
- `kind()` de `net_cli` e `net_mcp`: `DriverKind::Mongodb => "mongodb"`.
- O TOML das conexões Mongo não serve no molde SQL de hoje (`saved()` em `net_cli`,
  `Mcp::start` em `net_mcp` escrevem `user = "dbtui"`, `password = "keyring"`, sem
  `[connection.mongo]`). `pub fn mongo_toml(id: &str, name: &str, t: &Target, production:
  bool) -> String` em `tests/common/mongo.rs`, no molde de `common::net::config(t)`: para
  `mongo60` (`common::net::MONGO_NO_AUTH`, que passa a `pub`), `user = ""` e `password = "none"`; para `mongo80`,
  `user = "dbtui"`, `password = "keyring"` (a senha por `DATABASETUI_PASSWORD`, como os alvos
  pg) e uma tabela `[connection.mongo]` com `auth_source = "admin"`; `database = "dbtui"`,
  `port = t.port`, `tls = "disable"`. `saved()` e `Mcp::start` chamam `mongo_toml` quando
  `t.kind == DriverKind::Mongodb`.

- [ ] **Step 1: Mover os helpers**

Run: `cargo test --test net_mongo` (sem `DBTUI_IT`: compila e pula)
Expected: PASS.

- [ ] **Step 2: Escrever os testes de integração**

Em `tests/net_cli.rs`, para cada alvo de `running(&MONGO)` (o `mongo80` com a senha por
`DATABASETUI_PASSWORD`, como os alvos pg):
- `mongo_cli_script_json_and_log`: semeia `{_id: ObjectId, at: Date(2026-12-12T10:00Z), n:
  NumberLong("9007199254740993"), d: Decimal128("1.10")}`; `query -c m -d <db> --format
  json "print('hi'); db.<c>.find()"` → exit 0, `log == ["hi"]`, `rows[0]["_id"]["$oid"]`
  igual ao hex, `rows[0]["at"] == {"$date": "2026-12-12T10:00:00.000Z"}`,
  `rows[0]["n"] == 9007199254740993`, chaves na ordem `_id, at, n, d`.
- `mongo_cli_write_is_refused`: `query --write --allow-production -c prod-m
  "db.<c>.insertOne({x: 1})"` → exit 3, `error.code == "read_only"`, `error.hint ==
  MONGO_WRITES_LATER`; depois, pelo `client`, `count_documents({}) == 0`.
- `mongo_cli_url_tables_and_dotted_describe`: `--url mongodb://localhost:27060/<db>` (só
  `mongo60`, sem autenticação), com `<db>` um database próprio do teste (`seed(t, &db, "a.b",
  …)`, apagado no fim pelo `Scratch`): `tables` lista `a.b`; `describe a.b` lista `_id` e o
  campo semeado.

Em `tests/net_mcp.rs`, para cada alvo:
- `mongo_mcp_fresh_context_and_read_only` (servidor `Mcp::start(t, &["--write"])`, para a
  ferramenta `execute` existir): `query {script: "var x = 1"}`, depois
  `query {script: "typeof x"}` → a única linha tem `"undefined"`; `execute {script:
  "db.<c>.deleteMany({})"}` → `read_only`, e a coleção continua com os documentos.

- [ ] **Step 3: Rodar contra os servidores**

Run: `DBTUI_IT=1 scripts/it.sh mongo60 mongo80`
Expected: PASS. Run: `cargo test` (sem `DBTUI_IT`): PASS (pulam).

- [ ] **Step 4: CONTRIBUTING**

Na seção de integração, uma linha: `net_cli` e `net_mcp` também rodam contra `mongo60` e
`mongo80` (`scripts/it.sh mongo60 mongo80`).

- [ ] **Step 5: Commit**

```bash
git add tests CONTRIBUTING.md
git commit -m "test: CLI and MCP against MongoDB 6.0 and 8.0"
```

### Task 13: o GIF do MongoDB

**Files:**
- Create: `demos/mongodb.tape`, `demos/seed/mongo.js`
- Modify: `scripts/demos.sh`, `demos/home/config/connections.toml`, `demos/README.md`
- Generated: `docs/media/mongodb.gif`, `docs/media/mongodb.png`,
  `site/public/media/mongodb.webm`, `site/public/media/mongodb.mp4`

**Interfaces:**
- `demos.sh`: `grep -q '^# needs: mongo' "${tapes[@]}" && services+=(mongo60)`; o seed do
  Postgres (`psql_dbtui <demos/seed/postgres.sql`, hoje rodado sempre que há serviço) passa a
  rodar só quando `pg18` está em `services`; depois do `up --wait`, se `mongo60` está em
  `services`, `docker compose exec -T mongo60 mongosh --quiet shop <demos/seed/mongo.js`. O comentário do topo ganha a linha de `# needs: mongo`.
  A limpeza não apaga o database (o `mongo60` que o script subiu desce inteiro; um que já
  rodava fica com `shop`, como o `pg18` fica com o seed).
- `demos/seed/mongo.js`: `db.dropDatabase()` e então `customers` (6 documentos: `_id`
  ObjectId, `name`, `email`, `city`, `since` Date) e `orders` (20 documentos: `_id`
  ObjectId, `customer_id`, `total` Decimal128, `status` em `"paid"/"shipped"/"open"`, `items`
  array de `{sku, qty}`, `at` Date), índices `{email: 1}` único e `{at: 1}` com
  `expireAfterSeconds: 31536000`.
- `connections.toml`: conexão `mongo` (`kind = "mongodb"`, `host = "localhost"`, `port =
  27060`, `user = ""`, `database = "shop"`, `password = "none"`, `tls = "disable"`), com uma
  linha no comentário do topo.
- `demos/mongodb.tape` (`# needs: mongo`), cabeçalho igual ao de `demos/cli.tape` (saídas
  `docs/media/mongodb.gif`, `site/public/media/mongodb.webm`, `.mp4`; tema, fonte, 1280x720).
  Roteiro: abre `databasetui`, escolhe `mongo` na árvore, expande `shop` → `orders` → campos
  e índices; numa aba nova digita `db.or`, aceita o autocomplete, completa
  `.find({status: "paid"}).sort({at: -1})`, F5 (por `demos/keys.py`), a grade; `t` para a
  visão de texto; sai; no shell, `databasetui query -c mongo "db.orders.countDocuments({status:
  'open'})"`; `Screenshot docs/media/mongodb.png` no fim. Cerca de 25 s.
- `demos/README.md`: linha `mongodb` na tabela, Needs = `mongo60`.

- [ ] **Step 1: Instalar as ferramentas no ambiente (fora do repositório)**

```bash
mkdir -p ~/.local/bin && export PATH="$HOME/.local/bin:$PATH"
GOBIN="$HOME/.local/bin" go install github.com/charmbracelet/vhs@v0.12.2
curl -fsSL -o ~/.local/bin/ttyd https://github.com/tsl0922/ttyd/releases/download/1.7.7/ttyd.x86_64 && chmod +x ~/.local/bin/ttyd
# JetBrains Mono, Chrome, ffmpeg, Docker e a imagem mongo:6.0 já estão neste ambiente
# (conferir com `fc-list | grep -i jetbrains` e `google-chrome --version`).
```

Expected: `vhs --version` e `ttyd --version` respondem.

- [ ] **Step 2: Escrever o seed, a conexão, o tape e a mudança do script**

Run: `shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh`
Expected: limpo.

- [ ] **Step 3: Gravar**

Run: `VHS_NO_SANDBOX=true scripts/demos.sh mongodb` (como root, o Chrome do VHS só abre sem
sandbox)
Expected: os quatro arquivos gerados; o GIF mostra cada passo do roteiro sem tela de erro
(conferir quadro a quadro com `ffmpeg -i docs/media/mongodb.gif -vf fps=1 <tmp>/f%02d.png`,
num diretório temporário). Se a gravação local falhar, rodar `gh workflow run demos.yml
--ref <branch> -f names=mongodb` depois do push (precisa de permissão de Actions), baixar o
artefato (`gh run download`) e copiar os quatro arquivos. **Se os dois caminhos falharem**,
a task termina sem os arquivos gerados: commita o tape, o seed, a conexão e o `demos.sh`
(com a linha de `demos/README.md`), e registra "GIF do MongoDB adiado" para a Task 14 (que
segue o ramo sem GIF, decisão 20).

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add demos scripts/demos.sh docs/media/mongodb.gif docs/media/mongodb.png site/public/media/mongodb.webm site/public/media/mongodb.mp4
git commit -m "docs(demos): MongoDB recording"
# sem GIF: o mesmo add sem os quatro arquivos gerados, e a mensagem
# "docs(demos): MongoDB tape and seed (recording deferred)"
```

### Task 14: documentação e verificação final

**Files:**
- Create: `docs/en/guides/mongodb.md`, `docs/pt-BR/guides/mongodb.md`
- Modify: `README.md`, `docs/README.pt-BR.md`, `docs/{en,pt-BR}/overview.md`,
  `docs/{en,pt-BR}/guides/connections.md`, `docs/{en,pt-BR}/reference/limitations.md`,
  `docs/ARCHITECTURE.md`, `CHANGELOG.md`, `site/astro.config.mjs` (barra lateral e
  `description`), `site/src/i18n.ts` (33, 46), `site/src/i18n/landing.ts` (33, 44, 102, 123,
  130, 185), `site/src/data/features.ts` (370; as linhas 489 e 495 ficam: falam do `EXPLAIN`,
  que o MongoDB não tem nesta versão),
  `docs/superpowers/specs/2026-12-12-mongodb-design.md`,
  `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`

Conteúdo:
- **Guia** (`guides/mongodb.md`, frontmatter com `title` e `description`; mesmos títulos nos
  dois idiomas): `## Connect` (URI colada no formulário, Atlas `mongodb+srv://`, SSH e Docker
  como nas outras conexões, TLS), `## The editor` (statements, `use`, `print`, os métodos
  suportados com link para a referência, autocomplete), `## Results` (grade, campos ausentes,
  a visão de texto `t`, exportação em Extended JSON), `## Safety` (a tabela de §7.8: leitura,
  escrita, destrutiva, admin; nesta versão tudo além de leitura é recusado antes do
  servidor; recomendar um usuário com o papel `read`), `## Command line and MCP` (somente
  leitura, script e `log`, `script` como sinônimo, contexto novo por chamada, Extended JSON,
  `describe` com `-d`), `## Settings` (`[mongodb]`: `sample_size`, `memory_limit_mb`,
  `stack_limit_kb`, link para a referência de configuração), `## Limitations` (link para
  `reference/limitations.md#mongodb`). O GIF no topo, **só se a Task 13 gerou
  `docs/media/mongodb.gif`** (`tests/docs_links.rs::relative_links_resolve` falha com link
  para imagem ausente).
- **README** (en e pt-BR): a linha 12 inclui MongoDB entre os bancos; parágrafo curto numa
  seção `## MongoDB` depois da seção do MCP, com o GIF `docs/media/mongodb.gif` só se ele
  existe; o guia na lista de "Documentation/Guides".
- **Sem GIF** (a Task 13 registrou "adiado"): o guia e o README não têm imagem; "Deixado para
  as próximas etapas" deste plano e o progresso ganham "GIF do MongoDB: gravar com
  `scripts/demos.sh mongodb` (o tape e o seed já estão) e pôr no guia e no README"; nenhum
  texto cita `docs/media/mongodb.gif`.
- `overview.md`: MongoDB entre os bancos. `guides/connections.md` linha 21: troca "preview:
  reads only; its guide comes in a future version" por "reads only for now; see the MongoDB
  guide" (e o equivalente pt-BR) com link. `reference/limitations.md`, seção `## MongoDB`:
  troca "the command line and MCP modes do not open MongoDB connections yet" por "the command
  line and MCP modes only read" e acrescenta: um script devolve só o último resultado; nome de
  coleção com ponto em `describe` é inteiro; as coleções `system.*` não aparecem nas
  listagens nem no `describe`; o log da resposta MCP para em 16 KB.
- **Site**: `guides/mongodb` na barra lateral (depois de `guides/connections`), a
  `description` e os textos que contam os bancos passam a cinco (`'4'` → `'5'` em
  `landing.ts:102` e `landing.ts:185`, com a lista ao lado incluindo MongoDB); em
  `features.ts:370` o título da funcionalidade de conexões inclui MongoDB.
- `docs/ARCHITECTURE.md`: seção "MongoDB (stage 2c)" depois da da 2b: o caminho
  `decide_in` → `execute_on` → `run_script` (divisão, um `execute` por statement, cursores do
  meio largados, log somado e cortado, `reset_context` no começo e no fim), por que a sessão em
  cache do MCP continua segura, `[mongodb]` por `MongoSettings::load`, o Extended JSON por
  `ExportOptions::documents` e `convert::document_json`, `preserve_order`. A linha `headless`
  da tabela de módulos ganha "MongoDB scripts".
- `CHANGELOG.md` `[Unreleased]`: o item de MongoDB da 2a/2b ganha "A guide in English and
  Portuguese."; conferir que os itens das Tasks 3, 5, 10 e 11 estão lá.
- Spec: "Status" ganha "etapa 2c implementada (data)"; notas "Emenda 2c, 2026-12-20" em §7.10
  (decisões 3, 4, 5, 6, 7, 9 deste plano), em §7.6 (decisão 14: só os formatos JSON) e na
  decisão 32 de §12 (o `serde_json` passa a ter `preserve_order`, decisão 15 deste plano; o
  escritor de Extended JSON do app continua, e a ordem deixa de depender dele); §13 ganha
  "Resolvido no plano da etapa 2c".
- Progresso: seção "Etapa 2c" com o que foi feito e o que fica (abaixo).

- [ ] **Step 1: Escrever a documentação**

- [ ] **Step 2: Rodar a verificação completa**

```bash
export CARGO_INCREMENTAL=0
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features demo -- -D warnings
cargo test
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo +1.94 check --all-targets --locked
scripts/check-tls-deps.sh
shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh
DBTUI_IT=1 scripts/it.sh --down mongo60 mongo80 pg18
```

Expected: tudo limpo (`tests/docs_links.rs` confere títulos, frontmatter e nenhuma outra
ferramenta citada).

- [ ] **Step 3: Commit**

```bash
git add README.md docs site CHANGELOG.md
git commit -m "docs(mongo): MongoDB guide, README and stage 2c notes"
```

## Deixado para as próximas etapas

- 3: escrita no Mongo pelo CLI e pelo MCP (`--write`, `execute`, produção, destrutivas com
  confirmação na TUI), transações e o modo `atomic` do spec; `decide_in` passa a ler o script
  e a dica `MONGO_WRITES_LATER` some; `access` do Mongo segue a política.
- 4: IA sobre conexões Mongo (o agente usa o mesmo `run_script`).
- Sem etapa: resultados intermediários de um script (hoje só o último); chave de documento com
  ponto (`"a.b"`) continua uma limitação documentada; `describe` de coleções `system.*`.
- Condicional: se a Task 13 não conseguir gravar, o GIF do MongoDB (decisão 20) fica aqui,
  com o tape e o seed prontos.

## Revisão do plano

- **Cobertura do spec (§5 linha 2c, §7.6, §7.10, §11):** CLI somente leitura (Tasks 8, 9,
  10), MCP somente leitura (8, 11), scripts com vários statements e resultado do último (8),
  `log` (8, 10, 11), contexto novo por chamada (7, 8, 11), `language` (11), `script` como
  sinônimo (11), Extended JSON na exportação e na saída JSON (5, 10), guia en/pt-BR, README,
  CONTRIBUTING, CHANGELOG (12, 14), GIF (13). Pendências da 2b: falso estrito (1), `[mongodb]`
  no CLI e MCP (6, 10, 11), `class extends class` (2), "único" (3), `let static/yield` (2),
  `ttl_seconds`/`partial` (3), Extended JSON (5, decisão 14).
- **Nomes conferidos em `5c51c96`:** `run::{connect, run_query, execute_on(session, kind, sql,
  plan, limit, deadline, interrupt), describe(s, schema, table), default_schema, split_table,
  take}`, `QueryOutcome { columns, rows, truncated, summary, elapsed, implicit_commit }`,
  `CliError { code, message, hint }`, `access::decide(sql, dialect, production, flags)`,
  `mcp::access::plan(sql, dialect, production, execute, p)`, `access(production, p)`,
  `reply::query(o, dialect)`, `render::query(out, err, f, o, limit, dialect)`,
  `Server { policy, paths, only, groups, group_names, timeout, sessions }` e
  `Server::dispatch(call, ct)` (privada), `Call::{Query, Execute} { conn, sql, limit }`,
  `Call::Describe { conn, table, schema }`, `Conn { connection, database, group }`,
  `Sessions::{new(ctx, idle), opened, with_read}`, `MongoSettings::from_toml`,
  `Settings::warning`, `AppPaths { config_dir, .. }` e `AppPaths::under`,
  `ParsedUri { srv, host, port, other_hosts, user, password, database, auth_source,
  replica_set, tls, tls_ca, options }`, `MongoParams { srv, auth_source, replica_set, options }`,
  `ConnectionParams::Network { .., tls_ca, ssh, docker, mongo }`, `IndexInfo { name, columns,
  unique, ttl_seconds: Option<i64>, partial }`, `DbError::Query { message, position }`,
  `SinkMsg::{Columns, Rows, MoreColumns, Log}`, `Product::Mongodb`, `LOG_LIMIT = 1 << 20`,
  `Msg::MongoOutputCut` ("… output cut at 1 MB"), `result_text::document_json(columns, row)`,
  `ExportOptions { headers, table, dialect }`, `FakeDocsServer::{ops, cursor_requests}`.
- **Consistência entre tasks:** `ExportOptions::documents` (5 → 10), `MongoSettings::load` e
  `headless::mongo_settings` (6 → 10, 11), `Session::reset_context` (7 → 8),
  `decide_in`/`split_name`/`QueryOutcome::log`/`CliError::log`/`MONGO_WRITES_LATER` (8 → 10,
  11, 12), `render::query(.., lang)` e `reply::query(o, lang)` (10 → 11),
  `FakeDocsServer::batches` (1 → 8), `common::mongo::{seed(t, db, name, docs), mongo_toml}`
  (12).
- **Review Focus:** cada linha tem teste na task dona (8; 8 e 12; 8 e 11; 5 e 10; 8).
- **Proporção:** os blocos de código são testes; as implementações ficam em assinaturas e
  regras, com o algoritmo de `run_script` em texto (o único que a assinatura não decide).

## Revisão independente do plano

Uma revisão independente do plano (commit `aba5d65`) deu "pronto, com correções": 1 crítico,
13 importantes, 12 menores. Cada achado foi conferido contra o código em `5c51c96` antes da
mudança; todos se confirmaram. Onde a revisão deixava escolha, valeu a decisão do controlador
(anotada abaixo).

Crítico:

1. **A recusa da barreira não é capturável** (spec, decisão 31; `engine/mod.rs` doc do módulo
   e o teste que confere que o `catch` nunca roda). O plano esperava que
   `try { insertOne } catch { print('caught') }` terminasse bem. Corrigido: em
   `mongo_writes_are_refused_by_every_route` essa chamada termina em `read_only`, com a dica
   `MONGO_WRITES_LATER`, log vazio e nenhuma operação sobre `loja.c`; Review Focus 2 reescrito.

Importantes:

1. **`use outro` também escreve no log** (`Msg::MongoSwitchedDb`): o log esperado do teste do
   MCP é `[trf(MongoSwitchedDb, outro), "outro"]`.
2. **Texto traduzido comparado como literal inglês** é instável nos testes da biblioteca (o
   locale é do processo, e `mongo_tables_have_fields_and_indexes` chama
   `i18n::init(PtBr)`): `mongo_script_log_is_capped` compara com `tr(Msg::MongoOutputCut)` e o
   teste do MCP com `trf(Msg::MongoSwitchedDb, …)`.
3. **`fake://run-fresh` nunca era registrado:** o teste registra o `FakeDocs`.
4. **`close loja.a` não prova nada** (o falso grava `close` em todo drop, lido ou não). A
   Task 1 ganha `FakeDocsServer::batches(ns)`, contador à parte, nunca em `ops()` (decisão do
   controlador); a decisão 3 fixa capacidade 1 no canal dos statements antes do último; o
   teste exige menos de 10 lotes (ler tudo são 50). Não "no máximo um": o motor pode espiar um
   documento e um lote pode estar em voo quando o receptor some.
5. **Task 7 usava helpers inexistentes:** os testes usam os reais (`open`, `target`, `run` que
   devolve `(Vec<SinkMsg>, Result<…>)`), o `home` de `config(host)` é `"test"`, `lose_engine`
   é chamado no `MongoSession` concreto antes de virar `Box<dyn Session>`, e o teste do
   `Tunneled` usa uma sessão Mongo falsa com `paths_only_lease`.
6. **`--timeout 1s` é inválido** (o argumento é um inteiro de segundos): `--timeout 1`.
7. **`fit` sai cedo quando a resposta cabe em 64 KiB**, então o log de 40 KB não seria cortado.
   Decisão 5 e Task 11: o log é sempre cortado a `MAX_LOG_BYTES` antes da conferência dos
   64 KiB (decisão do controlador).
8. **`port` não tem padrão** no `connections.toml`: o servidor de teste do MCP escreve
   `port = 27017`.
9. **Spec §7.10 pede que a ferramenta diga que Mongo recebe JavaScript do shell:** textos
   novos para `query` e `list_connections` (`language`), no `tools_snapshot`.
10. **O TOML das conexões de integração era o do SQL:** `mongo_toml` em `tests/common/mongo.rs`
    (`mongo60` sem usuário; `mongo80` com `auth_source = "admin"`), `Mcp::start(t,
    &["--write"])` para `execute`, e `seed` ganha o parâmetro `db`.
11. **Gravação do GIF:** o seed do Postgres só com `pg18`, `GOBIN=~/.local/bin` para o `vhs`
    ficar no `PATH`, `VHS_NO_SANDBOX=true` como root (as três, decisão do controlador).
12. **"A Task 14 não depende do GIF" era falso** (`relative_links_resolve` confere imagens). A
    Task 13 precisa gerar o GIF antes da 14; se local e workflow falharem, a 14 deixa o GIF fora
    do guia e do README e o plano o registra como adiado (decisão 20, Tasks 13 e 14, "Deixado").
13. **`Regex` do bson 3.1 tem campos `CString`:** `.try_into().unwrap()`, como em
    `result_text.rs`.

Menores:

1. `describe_json` é a saída de texto e não muda; o helper é `describe_fixture()`; o filtro de
   teste é `mongo_tables_have_fields_and_indexes`; só o snapshot pt-BR da árvore muda.
2. O único snapshot em JSON é `tools_snapshot`; o `Cargo.lock` também lista `foldhash` (já
   presente) em `serde_json`.
3. `distinct` também chama `check_filter`: entra na Task 1 e no teste.
4. As gerações novas de `rerunning_a_class_works` vão de 9 a 13.
5. A mensagem que muda na Task 9 é a da URL sem `://`, não a de esquema desconhecido.
6. Coleções `system.*` ficam fora das listagens: o exemplo `system.profile` saiu da decisão 9 e
   a limitação entrou na documentação.
7. "Emenda 2c" na decisão 32 do spec (Task 14, decisão 15); `features.ts:489/495` não mudam
   (falam de `EXPLAIN`, que o Mongo não tem); `landing.ts:185` também passa a cinco.
8. A conexão `mongo` da casa das demos muda as outras demos na próxima gravação: aceito e
   anotado na decisão 20 (decisão do controlador).
9. Literais de `ExportOptions` nos testes de `export/mod.rs` listados; o teste de cópia seleciona
   duas linhas e duas colunas (uma célula só copia o `full_text`) e virou
   `mongo_copy_as_json_lines_is_extended_json` em `tests/mongo_flow.rs`, com as teclas e o
   texto exatos.
10. A Task 10 lista `src/mcp/{reply,server}.rs` e as cinco chamadas de `query` dos testes de
    `reply.rs`.
11. Entre as Tasks 9 e 10, `tables`/`describe --url mongodb://` já rodam sem a guarda e com o
    `[mongodb]` padrão: inofensivo, só leitura; anotado na Task 9.
12. O texto do MongoDB no `cli.md` entra em "Access rules" e no bloco "Databases", não numa
    seção nova (decisão do controlador).

Testes que estavam em prosa e ficaram concretos: os da Task 7 (item 5), o
`op_refused_gets_the_writes_later_hint` de `error.rs`, a cópia em JSON Lines (menor 9), os
blocos de `cli_flow`/`mcp_flow` que diziam "como hoje", e o `TlsMode` da Task 9
(`VerifyFull`, o que `uri::parse` dá para `tls=true`).
