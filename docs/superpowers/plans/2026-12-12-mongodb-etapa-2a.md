# MongoDB, etapa 2a (conectar e consultar) — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Conectar a um MongoDB 6.0+ (host e porta, URI colada, TLS com as raízes do
sistema, túnel SSH com TLS de ponta a ponta, Docker) e rodar JavaScript no estilo do mongosh
num motor embutido, com as leituras indo para a grade e uma visão de texto do resultado;
toda operação que não é leitura é recusada antes de sair do processo.

**Architecture:** Módulos puros primeiro: `src/mongo/` (lexer de JS, divisão de
statements, comandos do shell, URI) e, em `src/db/mongo/`, a conversão BSON→`Value` e a
classificação da barreira. Depois o núcleo: um trait `MongoBackend` (o driver oficial em
produção, um servidor de documentos falso em `db::testing` nos testes), um motor QuickJS
numa thread de sistema por sessão (prelúdio JS sobre funções Rust que checam a barreira
antes de qualquer I/O) e o `MongoSession`, que transforma o valor final de cada statement
em `Columns`/`Rows`/`MoreColumns`/`Log`. Por fim a interface: `Language::MongoShell`,
formulário, Docker, guardas nos caminhos que ainda não falam Mongo, visão de texto,
testes de integração e documentação.

**Tech Stack:** Rust 2021 (rust-version 1.94), tokio, ratatui, insta; dependências novas:
`mongodb` 3.10.x (rustls + ring), `bson` 3.1, `rquickjs` 0.15 (QuickJS-ng).

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§5 linha 2a; §7.1–7.6,
§7.8 na parte de leitura e classes, §7.9, §9, §10, §11; as decisões 2 e 22–29 de §12 foram
revistas por este plano).

**Pré-requisito:** a etapa 1 (`docs/superpowers/plans/2026-12-12-mongodb-etapa-1.md`)
está mesclada. Antes da Task 1, conferir que existem com estes nomes (decisões do
controlador da etapa 1): `lang::{Language, LexState, language_for}` com
`Language::for_kind(DriverKind)` (não `DriverKind::language()`), `App::language_of`,
`App::sql_dialect_of`, `db::Caps` com **só** `database_level`, `file_based`,
`default_port`, `Value::Missing`, `SinkMsg::MoreColumns`, `SessionEvent::MoreColumns`,
`ResultSet::extend_columns` e `FakeExec::RowsThenColumns`. Os números de linha citados
abaixo são de `76f5ca7` e podem ter mudado; os nomes de função valem.

## Global Constraints

- Os comandos do `CONTRIBUTING.md` limpos a cada task: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo +1.94 check --all-targets --locked`.
  Cada commit compila e passa `cargo test` sozinho.
- `rust-version` continua `"1.94"`. Toda dependência nova tem `rust-version` ≤ 1.94
  (conferido: `mongodb` 3.10.2 → 1.88, `mongodb-internal-macros` 3.10.2 → 1.88, `bson`
  3.1.0 → 1.81, `rquickjs` 0.15.0 → 1.87, `hickory-resolver` 0.26 → 1.88, `icu_*` → 1.88;
  nenhuma acima de 1.94 com o pin de `mongodb-internal-macros` da Task 13).
- Nenhum aws-lc nem OpenSSL na árvore (`scripts/check-tls-deps.sh`, Task 13). Nenhuma
  dependência git. `deny.toml` não muda (as licenças novas — Apache-2.0, MIT, ISC,
  Unicode-3.0, CDLA-Permissive-2.0 do `webpki-roots` — já estão na lista).
- Todo item público tem doc comment em inglês, frases completas, no estilo dos módulos
  vizinhos. Todo texto visível passa por `i18n` com `en` e `pt-BR` (o texto exato está nas
  tasks). Mensagens do CLI e do MCP ficam em inglês, como as de hoje.
- Os testes `tests/docs_*.rs` continuam verdes (atalhos e nomes configuráveis documentados
  nos dois idiomas na mesma task que cria a tecla).
- Snapshots `insta`: só mudam nas Tasks 14 e 17, e só os listados lá; toda mudança é
  revisada com `cargo insta review` conferindo que a diferença é a descrita. Nenhuma outra
  task altera snapshot.
- Nenhum caminho da etapa 2a escreve no MongoDB: toda operação de classe `Write`,
  `Destructive` ou `Admin` é recusada na função Rust antes de qualquer I/O (Task 10).
- Testes que rodam o motor usam `#[tokio::test(flavor = "multi_thread")]`: a thread do motor
  faz `Handle::block_on`, que num runtime `current_thread` não move o I/O nem o relógio.

## Review Focus

1. **Rodar de novo um statement com `const`/`let`.** O contexto JS vive com a aba; sem
   tratamento, a segunda execução de `const ids = …` falha com "redeclaration of 'ids'"
   (conferido no QuickJS). Esperado: roda de novo e redefine. Task 2
   (`top_level_declarations_become_var_of_the_same_length`) e Task 9
   (`rerunning_a_declaration_works`).
2. **Uma escrita recusada dentro de `try/catch`, de um loop ou chamada por `call`/`apply`.**
   Esperado: o statement termina com a recusa, mesmo que o JS tenha capturado a exceção, e
   nada chega ao backend. Task 10 (`refusal_survives_catch_and_indirection`).
3. **Colar uma URI do Atlas com senha (com `%40` e afins).** Esperado: campos preenchidos,
   senha decodificada indo para o campo de senha (keyring ou perguntar), nunca para o
   `connections.toml`. Task 14 (`pasted_password_never_reaches_the_toml`).
4. **Coleção grande e heterogênea**: mais de uma página, chaves novas depois do primeiro
   lote, rolagem da grade e da visão de texto. Esperado: `MoreColumns`, `Missing` nas
   linhas antigas e páginas pedidas sob demanda nas duas visões. Task 11
   (`find_streams_columns_rows_and_more_columns`) e Task 17
   (`text_view_scroll_fetches_more`).
5. **Cancelar uma operação parada no servidor e um loop infinito sem I/O.** Esperado: a aba
   volta na hora, `killOp` é pedido pelo comentário da geração e o contexto continua
   usável. Task 11 (`cancel_runs_kill_ops_with_the_comment`, `cancel_before_execute_counts`)
   e Task 9 (`infinite_loop_is_interrupted`).

## Decisões deste plano

As que mudam o spec também estão em §12 do spec (23–29) e no texto das seções citadas.

1. **`mongodb = "~3.10.2"`, sem fork** (D1 do levantamento, revisão do spec §4.3/§7.3,
   decisões 2 e 22). A 3.10.2 já usa `ring` na `rustls-tls`; só a 3.11 fixou o aws-lc (e
   declara Rust 1.94.1). Raízes do sistema: um PEM com as raízes de `rustls-native-certs`
   mais o `tls_ca`, gravado `0600` no diretório privado dos sockets SSH
   (`ssh::tunnel::socket_root`) com nome `mongo-ca-<16 hex do SHA-256>.pem`, passado como
   `tlsCAFile`. Motivo: sem dependência git, `cargo publish` possível, `rust-version`
   intacto; o PR upstream é o caminho para a 3.11+.
2. **`mongodb-internal-macros = "~3.10.2"`** no `Cargo.toml`. Motivo: a 3.10.2 pede
   `^3.10.2`, que resolve para a 3.11.0 (rust-version 1.94.1 > 1.94); conferido com
   `cargo update` num crate de teste. Um pin no `Cargo.lock` sumiria no próximo
   `cargo update`.
3. **`rquickjs` com `features = ["std"]`, sem `macro`.** A API do shell é um prelúdio JS
   (`src/db/mongo/engine/prelude.js`, `include_str!`) sobre um objeto host congelado
   `__dbtui` com funções Rust simples; os tipos BSON são objetos JS com uma marca interna
   `__bson` não enumerável. Motivo: menos proc-macros, API mais fácil de manter, e a
   fronteira de confiança fica nas funções Rust (o JS pode adulterar o prelúdio; não pode
   pular a barreira). `rust-alloc`/`allocator` nunca: desligam o limite de memória.
4. **`bson = { version = "3.1", features = ["serde_json-1"] }`** para
   `Bson::into_relaxed_extjson`.
5. **Escritas na 2a:** os métodos de escrita existem no prelúdio (`insertOne`, `drop`,
   `runCommand` de admin, `aggregate` com `$out`…), passam pela classificação e são sempre
   recusados. Política `Policy::ReadsOnly` na TUI (mensagem "a escrita chega numa versão
   futura") e `Policy::ReadOnly` em sessão somente leitura (mensagem de somente leitura).
   Motivo: a barreira completa já é exercitada e testada, e nada pela metade entra.
6. **`DbError::OpRefused { op: String, class: OpClass, read_only: bool }`**, variante nova.
   Motivo: `Unsupported(&'static str)` não carrega o nome da operação.
7. **A recusa aborta o script mesmo se o JS capturar.** A função Rust guarda o erro na
   avaliação, liga a flag de interrupção (o interrupt do QuickJS não é capturável) e
   lança; ao fim do `eval`, um erro guardado vence o valor do JS. Motivo: §7.8 diz
   "aborta o script naquele ponto".
8. **`const`/`let` no começo de um statement viram `var` do mesmo tamanho**
   (`const` → `var  `, `let` → `var`) antes do `eval`. Motivo: o contexto é persistente e
   o QuickJS recusa redeclarar `const`; manter o tamanho preserva as posições de erro.
9. **Divisão de statements**: `;` no nível zero, ou quebra de linha no nível zero
   (parênteses, colchetes e chaves fechados) quando o último token significativo não é
   operador, `.` ou `,` e a próxima linha não começa com `.`, `?.`, operador, `,`, `)`,
   `]`, `}`, `else`, `catch` ou `finally`. Segmentos só com comentários caem. Limitação
   aceita: `if (x)\n  f()` sem chaves vira dois statements.
10. **Nenhum `TokenKind` novo**: regex literal e o texto de template literal saem como
    `String`; `${` e `}` do template como `Punct`. `use`/`show` são `Identifier`.
11. **`TokenCache` com `MongoShell`:** o realce continua incremental por linha;
    `statement_at` e `segments_around` usam as funções do texto inteiro
    (`lang::statement_at`, `0..len`). Motivo: as regras de corte por `;`/linha em branco
    do cache são do SQL; F5 não roda a cada tecla.
12. **Visão de texto:** ação `ResultText`, tecla `t` no painel Result,
    `[keys.result] text = "t"`; botão "Texto"/"Text" com o ícone `Icon::PlanRaw`
    (o mesmo "árvore/texto" do plano), marcado ativo no modo texto. Montada por linha
    visível a partir das linhas carregadas (só um índice de linhas por documento fica em
    memória); Mongo em Extended JSON relaxado, SQL com o escritor de objeto JSON da
    exportação; realce pelo lexer do Mongo (JSON é JS). Um resultado sem colunas e com
    `log` abre já em texto.
13. **`Log`:** juntado pelo motor durante o statement e enviado (`SinkMsg::Log`, uma
    entrada por chamada de `print`/`printjson`) antes de `Columns`; teto de 1 MiB por
    statement, depois uma linha "… saída cortada em 1 MB". `ResultTabs` mantém a aba de um
    statement sem linhas quando há `log`, e uma falha mantém o `log` já recebido.
14. **Limites do motor constantes na 2a** (memória 256 MiB, pilha QuickJS 1 MiB, pilha da
    thread 8 MiB); `[mongodb]` no `config.toml` vem na 2b com `sample_size`. Motivo: levar
    `Settings` até o `connect` só para dois números que ninguém pediu.
15. **Cancelamento:** `killOp` pelo pool do próprio `mongodb::Client` da sessão (outra
    conexão do pool), não um cliente novo. Comentário `dbtui:<tag>:<geração>`, com `<tag>`
    16 hex aleatórios por sessão (`ring::rand`). Sem permissão de `killOp`:
    `DbError::CancelFailed` com a mensagem de que a operação termina sozinha.
16. **Receptor da sink descartado:** a sessão para de ler e solta o cursor (o driver manda
    `killCursors`) em vez de drenar; no Mongo não há estado de protocolo a drenar. O doc do
    `Session::execute` registra a exceção.
17. **A thread do motor nasce no primeiro `execute`**: sessões de metadados não abrem uma.
18. **Árvore mínima na 2a:** `list_schemas` = databases (`listDatabases` com
    `nameOnly` e `authorizedDatabases`; sem permissão, o database da conexão),
    `list_tables` = coleções e views (`system.*` fora), `describe_table`,
    `schema_columns`, `foreign_keys` vazios até a 2b. Motivo: são as chamadas de
    `show dbs`/`show collections`.
19. **TLS do Mongo:** padrão do MongoDB (`Prefer`), `disable`, `require`
    (`tlsInsecure`), `verify-full`. Sem `verify-ca` (o driver sem OpenSSL não pula a
    checagem do nome); `verify-ca` no TOML conecta como `verify-full`. Na URI,
    `tlsAllowInvalidHostnames=true` vira `require`.
20. **URI com vários hosts:** fica o primeiro, com aviso (o driver descobre os outros
    membros a partir dele). `authMechanismProperties`, `tlsCertificateKeyFilePassword`,
    `tlsCertificateKeyFile`, `password` e `proxyPassword` são recusadas; `authMechanism`
    só `SCRAM-SHA-1`/`SCRAM-SHA-256`. Opções `proxy*` com túnel SSH são recusadas.
21. **Usuário vazio = sem autenticação** (o formulário do Mongo aceita, e grava
    `password = "none"`).
22. **Grade:** `Uuid` mostra o UUID puro, como nos outros bancos; a visão de texto mostra
    `{"$uuid": "…"}`. A exportação JSON em Extended JSON fica para a 2c, junto com a saída
    JSON do CLI.
23. **Valor final → resultado:** cursor → grade paginada; array só de documentos →
    grade; array com algum não-documento → coluna `result`, uma linha por elemento;
    documento → uma linha; outro valor (inclusive `null`) → coluna `result`, uma linha;
    `undefined` → sem colunas; `Promise` → a fila de jobs roda até ela assentar e vale o
    valor dela (rejeitada = erro). Cursor vazio → coluna `_id` e zero linhas.
24. **Tipos BSON no JS:** Int32 e Double → `number`; Int64 → `NumberLong` (volta Int64);
    Decimal128, ObjectId, binData (UUID no subtipo 4), Timestamp, MinKey, MaxKey → objetos
    marcados; data → `Date`; regex → `RegExp`. JS → BSON: inteiro que cabe em 32 bits →
    Int32, outro número → Double, `BigInt` → Int64, objetos na ordem das chaves.
25. **Erro de método inexistente:** `db`, coleções e cursores são `Proxy`; chamar um nome
    que não é método lança `TypeError` com
    `'{name}' is not a method of {kind}. Available: {list}` /
    `'{name}' não é um método de {kind}. Disponíveis: {list}` (lista em ordem alfabética).
    `db.c.sub` continua sendo a coleção `c.sub`, como no mongosh. `pretty()` existe e não
    faz nada; `console.log` é `print`.
26. **Posição de erro:** linha e coluna do primeiro `eval_script:L:C` do `stack` da exceção
    (formato do QuickJS-ng, conferido), convertidas para byte do statement.
27. **Comandos do shell:** `use x` → `StatementKind::Other`, log "switched to db x" /
    "banco atual: x", `current_database()` muda (o worker emite `DatabaseChanged`);
    `show dbs|databases` → colunas `name`, `sizeOnDisk`, `empty`;
    `show collections|tables` → coluna `name`, em ordem; `it` → log explicando que a grade
    pagina sozinha.
28. **Guardas da 2a** (o que ainda não fala Mongo responde limpo): TUI — explain e
    explain analyze, formatar, transações (modo, commit, rollback), agente de IA →
    mensagem; completar, snippets, parâmetros e confirmação destrutiva de SQL → não rodam
    numa aba Mongo, sem mensagem. CLI e MCP → `headless::target::ensure_supported`
    depois de resolver a conexão (`cli/exec.rs`, `mcp/server.rs`) e de novo em
    `headless::run::connect`, com `ErrorCode::Rejected`.
29. **Formulário:** `FORM_WIDTH` 70 → 76, para `🍃 mongodb` caber na linha Tipo; campo
    Transações escondido no Mongo; `Colar URI` aplica ao colar e ao sair do campo.
30. **Docker:** imagem cujo último segmento contém `mongo` (`mongo`,
    `mongodb/mongodb-community-server`, `bitnami/mongodb`) ou porta exposta 27017;
    `MONGO_INITDB_ROOT_USERNAME`/`_PASSWORD` → usuário e senha com `auth_source = "admin"`;
    sem essas variáveis, sem autenticação.
31. **Integração:** `mongo60` sem autenticação e sem TLS; `mongo80` com SCRAM e
    `--tlsMode preferTLS` com a CA de teste; `mongo80-rs` fica para a etapa 3 (é das
    transações de escrita do CLI/MCP). Dados de teste semeados pelo crate `mongodb` direto
    no teste (a TUI não escreve na 2a).
32. **Certificados de teste:** `tests/fixtures/tls/{ca.pem,server.pem,generate.sh}`
    versionados, EC P-256, 100 anos, SAN `localhost`, `127.0.0.1`, `mongo60`, `mongo80`;
    só a CA e o par do servidor (a chave da CA não é guardada). Motivo: PostgreSQL e MySQL
    usam o certificado da própria imagem e só testam `require`; o Mongo precisa testar
    `verify-full` com e sem a CA e o nome conferido pelo túnel, o que pede uma CA fixa,
    versionada como as chaves de `tests/fixtures/ssh`.
33. **Frente SOCKS5** em `src/ssh/tunnel/socks.rs`, encaminhando para o socket Unix do
    lease (`TunnelLease::endpoint`), sem tocar em `serve.rs`; dona de um clone do lease e
    abortada no `Drop`.
34. **Ícone e cor:** emoji `🍃`, Nerd Font `\u{e7a4}` (nf-dev-mongodb), cor
    `Rgb(0x4f, 0xaa, 0x41)`.
35. **`writes_done_before_rows()` = `true`** no `MongoSession`: as linhas só saem depois
    que o JavaScript do statement terminou (spec §7.5).

## Mapa de arquivos

| Arquivo | Responsabilidade | Task |
|---|---|---|
| `src/mongo/{mod,lexer,split,shell,uri}.rs` | lexer de JS, statements, comandos do shell, URI (puros) | 1, 2, 4 |
| `src/lang/mod.rs`, `src/editor/tokens.rs` | `Language::MongoShell` e o cache de tokens | 3 |
| `src/db/types.rs`, `src/db/caps.rs`, `src/config/connections.rs` | `DriverKind::Mongodb`, `Product::Mongodb`, `MongoParams` | 3 |
| `src/db/mongo/convert.rs` | BSON → `Value`, colunas | 5 |
| `src/db/mongo/barrier.rs` | classes de operação, política | 6 |
| `src/db/types.rs`, `src/db/worker.rs`, `src/result.rs` | `SinkMsg::Log`, `SessionEvent::Log`, `ResultSet::log` | 7 |
| `src/db/mongo/backend.rs`, `src/db/testing.rs` | trait de backend, servidor de documentos falso | 8 |
| `src/db/mongo/engine/{mod,convert,prelude.js}` | motor QuickJS, prelúdio, JS↔BSON | 9, 10 |
| `src/db/mongo/{mod,session}.rs` | `MongoDriver`, `MongoSession` | 11 |
| `src/ssh/tunnel/socks.rs` | frente SOCKS5 | 12 |
| `src/db/mongo/{client,connect}.rs`, `scripts/check-tls-deps.sh` | driver oficial, opções, PEM, CI | 13 |
| `src/ui/modal/connection_form.rs` | formulário do Mongo | 14 |
| `src/docker/detect.rs`, `src/app/dbpanel.rs` | Docker, troca de database pela árvore | 15 |
| `src/app/*`, `src/headless/*`, `src/ui/ai_panel.rs` | guardas | 16 |
| `src/result_text.rs`, `src/ui/result_panel.rs`, `src/app/{keys,buttons,results}.rs` | visão de texto | 17 |
| `tests/fixtures/tls/` | certificados de teste e `generate.sh` | 13 |
| `compose.yaml`, `tests/net_mongo.rs`, `tests/common/net.rs` | integração | 18 |
| `docs/ARCHITECTURE.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `docs/*/guides/results.md` | documentação | 19 |

---

### Task 1: lexer de JavaScript

**Files:**
- Create: `src/mongo/mod.rs`, `src/mongo/lexer.rs`
- Modify: `src/lib.rs` (`pub mod mongo;`)
- Test: `src/mongo/lexer.rs`

**Interfaces:**
- Consumes: `crate::lang::{Token, TokenKind}` (etapa 1).
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq, Default)] pub struct LexState { /* privado */ }`
    com `pub fn is_normal(&self) -> bool` (verdadeiro só no código de nível zero, sem
    comentário, string, template ou `${` aberto). O estado guarda o que atravessa linhas:
    comentário de bloco, string com `\` no fim da linha, template (com a pilha de
    profundidade de chaves de cada `${}` aberto) e se o próximo `/` abre regex.
  - `pub fn tokenize(src: &str) -> Vec<Token>` e
    `pub fn tokenize_from(src: &str, state: LexState) -> (Vec<Token>, LexState)`,
    reexportados em `crate::mongo`. Nunca falham; os tokens cobrem a entrada sem buraco.

Regras: palavras reservadas do JS mais `true false null undefined NaN Infinity of async
await` → `Keyword`; identificadores com `$`, `_` e letras Unicode; números decimais,
`0x`/`0o`/`0b`, expoente, `_`, sufixo `n`, `.5`; `;` → `Semicolon`; `( ) [ ] { } , . :`
→ `Punct`; operadores pelo casamento mais longo (`>>>=`, `===`, `**=`, `??=`, `?.`, `=>`,
`...`); `/` abre regex quando o token significativo anterior não existe ou é operador,
`Punct` que não seja `)`, `]` ou `}`, `Semicolon` ou palavra reservada que não seja
`this`, `super`, `true`, `false`, `null`, `undefined`; caso contrário é divisão. String sem
fechar termina no fim da linha (a não ser com `\` antes da quebra).

- [ ] **Step 1: Escrever os testes que falham**

```rust
use crate::lang::TokenKind::{self, *};

fn kinds(src: &str) -> Vec<(TokenKind, &str)> {
    tokenize(src)
        .into_iter()
        .filter(|t| t.kind != Whitespace)
        .map(|t| (t.kind, &src[t.start..t.end]))
        .collect()
}

/// Lexes `src` line by line carrying the state, then merges tokens of the same kind
/// that meet at a line start (what one token spanning lines looks like split).
fn relex_by_lines(src: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let (mut state, mut base) = (LexState::default(), 0);
    for line in src.split_inclusive('\n') {
        let (toks, next) = tokenize_from(line, state);
        for t in toks {
            let t = Token { start: t.start + base, end: t.end + base, ..t };
            match out.last_mut() {
                Some(p) if p.kind == t.kind && p.end == t.start && t.start == base
                    && matches!(t.kind, Whitespace | String | Comment) => p.end = t.end,
                _ => out.push(t),
            }
        }
        state = next;
        base += line.len();
    }
    out
}

#[test]
fn tokens_cover_the_input() {
    for src in ["db.c.find({a: 1})", "x = `a${b}c`", "/* open", "'open\nnext", "a / b", "é = 1", ""] {
        let toks = tokenize(src);
        assert_eq!(toks.first().map_or(0, |t| t.start), 0, "{src:?}");
        assert_eq!(toks.last().map_or(0, |t| t.end), src.len(), "{src:?}");
        assert!(toks.windows(2).all(|w| w[0].end == w[1].start), "{src:?}");
    }
}

#[test]
fn regex_or_division_by_the_previous_token() {
    assert_eq!(kinds("a / b / c"), [(Identifier, "a"), (Operator, "/"), (Identifier, "b"), (Operator, "/"), (Identifier, "c")]);
    assert_eq!(kinds("x = /a\\/b[/]c/gi.test(s)")[2], (String, "/a\\/b[/]c/gi"));
    assert_eq!(kinds("f(/x/)")[2], (String, "/x/"));
    assert_eq!(kinds("return /x/")[1], (String, "/x/"));
    assert_eq!(kinds("(a) / 2")[3], (Operator, "/"));
    assert_eq!(kinds("a[0] / 2")[4], (Operator, "/"));
    assert_eq!(kinds("this / 2")[1], (Operator, "/"));
}

#[test]
fn template_literal_with_nested_substitution() {
    assert_eq!(kinds("`a ${ `b ${c}` } d`"), [
        (String, "`a "), (Punct, "${"), (String, "`b "), (Punct, "${"), (Identifier, "c"),
        (Punct, "}"), (String, "`"), (Punct, "}"), (String, " d`"),
    ]);
    assert_eq!(kinds("`${ {a: 1}.a }`")[2..5], [(Punct, "{"), (Identifier, "a"), (Punct, ":")]);
}

#[test]
fn words_numbers_strings_comments() {
    assert_eq!(kinds("const x = 0x1F + 1_000n + .5e-3 // c"), [
        (Keyword, "const"), (Identifier, "x"), (Operator, "="), (Number, "0x1F"),
        (Operator, "+"), (Number, "1_000n"), (Operator, "+"), (Number, ".5e-3"), (Comment, "// c"),
    ]);
    assert_eq!(kinds("a?.b ?? 'x\\'y'; $c"), [
        (Identifier, "a"), (Operator, "?."), (Identifier, "b"), (Operator, "??"),
        (String, "'x\\'y'"), (Semicolon, ";"), (Identifier, "$c"),
    ]);
    assert_eq!(kinds("/* a */ null"), [(Comment, "/* a */"), (Keyword, "null")]);
}

#[test]
fn state_carries_across_lines() {
    for src in ["a /* x\ny */ b", "`one\ntwo ${x\n} three`", "s = 'a\\\nb'", "x = 1\n/2", "f(\n  /x/\n)", "db.c\n  .find({\n a: `x`\n })"] {
        assert_eq!(relex_by_lines(src), tokenize(src), "{src:?}");
    }
    assert!(!tokenize_from("/* open", LexState::default()).1.is_normal());
    assert!(!tokenize_from("`a ${", LexState::default()).1.is_normal());
    assert!(tokenize_from("a = `x${y}z`", LexState::default()).1.is_normal());
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib mongo::lexer`
Expected: FAIL (módulo não existe).

- [ ] **Step 3: Implementar `src/mongo/lexer.rs`**

Um scanner de bytes no molde de `src/sql/lexer.rs` (mesma forma de `Token`, mesma
garantia de cobertura). O doc de `src/mongo/mod.rs` diz que o módulo é puro (sem I/O) e
reúne o que o editor e o worker precisam saber do texto de um script do shell.

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib mongo::lexer && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/mongo src/lib.rs
git commit -m "feat(mongo): JavaScript lexer for mongosh-style scripts"
```

### Task 2: statements e comandos do shell

**Files:**
- Create: `src/mongo/split.rs`, `src/mongo/shell.rs`
- Modify: `src/mongo/mod.rs` (reexports)
- Test: os dois arquivos novos

**Interfaces:**
- Consumes: Task 1 (`tokenize`).
- Produces (reexportados em `crate::mongo`):
  - `pub fn split_statements(src: &str) -> Vec<Range<usize>>` — mesmas convenções de
    `sql::split_statements` (sem espaço em volta, sem o `;`, segmentos só com comentário
    caem), com a regra da decisão 9.
  - `pub fn statement_at(src: &str, offset: usize) -> Option<Range<usize>>` — mesma regra
    de `sql::statement_at` (entre statements, o anterior; sem anterior, o seguinte).
  - `pub fn classify(stmt: &str) -> StatementKind` — `Other` para `use …`, `Select` para o
    resto (dica de paginação, spec §7.5).
  - `pub fn rewrite_declarations(stmt: &str) -> String` — decisão 8.
  - `shell::{ShellCommand, parse}`:
    `#[derive(Debug, Clone, PartialEq, Eq)] pub enum ShellCommand { Use(String), ShowDatabases, ShowCollections, It }`
    e `pub fn parse(stmt: &str) -> Option<ShellCommand>` (comentários e `;` final
    ignorados; o nome do `use` é o resto do statement sem espaços em volta, com aspas
    simples ou duplas tiradas; um nome com espaço fora de aspas não é comando).

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/mongo/split.rs
fn texts(src: &str) -> Vec<&str> {
    split_statements(src).into_iter().map(|r| &src[r]).collect()
}

#[test]
fn a_newline_ends_a_balanced_statement() {
    assert_eq!(texts("db.a.find()\ndb.b.find()"), ["db.a.find()", "db.b.find()"]);
    assert_eq!(texts("x = 1; y = 2\n\nz"), ["x = 1", "y = 2", "z"]);
}

#[test]
fn chains_operators_and_open_brackets_continue() {
    let chain = "db.pedidos\n  .find({ status: \"pago\" })\n  .sort({ criado_em: -1 })";
    assert_eq!(texts(chain), [chain]);
    let obj = "db.c.find({\n  a: 1,\n  b: [\n 2 ]\n})";
    assert_eq!(texts(obj), [obj]);
    assert_eq!(texts("const x =\n  db.c.countDocuments()\nx"), ["const x =\n  db.c.countDocuments()", "x"]);
    assert_eq!(texts("a\n  + b"), ["a\n  + b"]);
    assert_eq!(texts("a?.\nb"), ["a?.\nb"]);
    assert_eq!(texts("x = c\n  ? 1\n  : 2"), ["x = c\n  ? 1\n  : 2"]);
    let ifelse = "if (a) {\n  b()\n}\nelse {\n  c()\n}";
    assert_eq!(texts(ifelse), [ifelse]);
    let tc = "try {\n f()\n}\ncatch (e) {\n}\nfinally {\n}";
    assert_eq!(texts(tc), [tc]);
}

#[test]
fn separators_inside_strings_comments_templates_and_regex_do_not_split() {
    assert_eq!(texts("print('a;b')\n// c; d\nprint(`x\n;y`)"), ["print('a;b')", "print(`x\n;y`)"]);
    assert_eq!(texts("/a;b/.test(s)"), ["/a;b/.test(s)"]);
    assert_eq!(texts("/* x;\n y */ f()"), ["/* x;\n y */ f()"]);
}

#[test]
fn statement_at_prefers_the_previous_one() {
    let src = "a()\n\nb()";
    let at = |o| statement_at(src, o).map(|r| &src[r]);
    assert_eq!(at(0), Some("a()"));
    assert_eq!(at(4), Some("a()"));
    assert_eq!(at(src.len()), Some("b()"));
    assert_eq!(statement_at("  // only\n", 3), None);
}

#[test]
fn classify_is_a_paging_hint() {
    assert_eq!(classify("db.c.deleteMany({})"), StatementKind::Select);
    assert_eq!(classify("use loja"), StatementKind::Other);
}

#[test]
fn top_level_declarations_become_var_of_the_same_length() {
    for (src, want) in [
        ("const x = 1", "var   x = 1"),
        ("let {a, b} = o", "var {a, b} = o"),
        ("// c\nconst y = 2", "// c\nvar   y = 2"),
        ("for (const x of y) {}", "for (const x of y) {}"),
        ("constant = 1", "constant = 1"),
        ("x.let = 1", "x.let = 1"),
    ] {
        assert_eq!(rewrite_declarations(src), want, "{src}");
        assert_eq!(rewrite_declarations(src).len(), src.len());
    }
}

// src/mongo/shell.rs
#[test]
fn shell_commands() {
    use ShellCommand::*;
    assert_eq!(parse("use loja"), Some(Use("loja".into())));
    assert_eq!(parse("  use my-db ; "), Some(Use("my-db".into())));
    assert_eq!(parse("use \"a b\""), Some(Use("a b".into())));
    assert_eq!(parse("show dbs"), Some(ShowDatabases));
    assert_eq!(parse("show databases // all"), Some(ShowDatabases));
    assert_eq!(parse("show collections"), Some(ShowCollections));
    assert_eq!(parse("show tables"), Some(ShowCollections));
    assert_eq!(parse("it"), Some(It));
    for js in ["use", "use(x)", "use = 1", "use a b", "show", "show users", "db.use", "it = 3", "// use x"] {
        assert_eq!(parse(js), None, "{js}");
    }
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib mongo::`
Expected: FAIL (funções não existem).

- [ ] **Step 3: Implementar**

`split_statements` anda pelos tokens de `tokenize` com um contador de profundidade
(`(`/`[`/`{`/`${` sobem, `)`/`]`/`}` descem). `rewrite_declarations` troca só o primeiro
token significativo, quando é a `Keyword` `const` ou `let`.

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib mongo:: && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/mongo
git commit -m "feat(mongo): statement split and shell commands"
```

### Task 3: `DriverKind::Mongodb`, `[connection.mongo]` e `Language::MongoShell`

**Files:**
- Modify: `src/db/types.rs` (`DriverKind::Mongodb`, `Product::Mongodb`, `product()`),
  `src/db/caps.rs`, `src/lang/mod.rs`, `src/sql/mod.rs` (`Dialect::for_kind(Mongodb)` →
  `Generic`, doc: "MongoDB has no SQL dialect; `Language::for_kind` gives it the shell"),
  `src/db/worker.rs` (`language_of(Product::Mongodb)` → `MongoShell`),
  `src/db/mod.rs` (`driver_for(Mongodb)` → `Err(DbError::Unsupported("the MongoDB driver"))`
  até a Task 11), `src/config/connections.rs` (`MongoParams`, campo `mongo` em `Network`,
  `DockerLink::port_in` → 27017), `src/config/settings.rs` (`formats_for(Mongodb)` → lista
  vazia), `src/docker/detect.rs` (`default_port` → 27017, `creds` → nenhuma credencial por
  enquanto), `src/db/tx.rs`, `src/db/testing.rs` (versão padrão "8.0.4"),
  `src/ui/icons.rs`, `src/ui/theme.rs`, `src/cli/render.rs` (`"mongodb"`),
  `src/editor/tokens.rs`, e todo literal `ConnectionParams::Network { … }` sem `..`
  (cerca de 43, em `src/` e `tests/`) ganha `mongo: None`
- Test: `src/lang/mod.rs`, `src/db/caps.rs`, `src/db/types.rs`,
  `src/config/connections.rs`, `src/editor/tokens.rs`

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces:
  - `DriverKind::Mongodb` (serde `"mongodb"`); `Product::Mongodb` com `name()` =
    `"MongoDB"` e `minimum()` = `Some((6, 0, 0))`.
  - `Caps` de `Mongodb`: `{ database_level: false, file_based: false, default_port: Some(27017) }`.
  - `Language::MongoShell`; `Language::for_kind(Mongodb)` = `MongoShell`;
    `sql_dialect()` = `None`; `LexState::Mongo(crate::mongo::LexState)`; as portas
    `tokenize`, `tokenize_from`, `split_statements`, `statement_at`, `classify` despacham
    para `crate::mongo`.
  - Em `src/config/connections.rs`:

```rust
/// MongoDB options of a network connection: the `[connection.mongo]` table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MongoParams {
    /// `mongodb+srv://`: hosts come from DNS SRV/TXT records and the port is ignored.
    #[serde(default, skip_serializing_if = "is_false")]
    pub srv: bool,
    /// The database the user is defined in (`authSource`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_source: Option<String>,
    /// The replica set name (`replicaSet`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_set: Option<String>,
    /// The rest of the URI's query string, without credentials.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub options: String,
}
```

    e em `ConnectionParams::Network`:
    `#[serde(default, skip_serializing_if = "Option::is_none")] mongo: Option<MongoParams>`
    (doc: "MongoDB options (`[connection.mongo]`); `None` for the SQL engines.").

Os `match` exaustivos que quebram com a variante nova (levantamento:
`types.rs`, `db/mod.rs`, `sql/mod.rs`, `worker.rs`, `db/tx.rs`, `testing.rs`,
`connections.rs`, `settings.rs`, `docker/detect.rs`, `connection_form.rs::default_port`,
`ui/icons.rs` nos dois conjuntos, `ui/theme.rs::engine_color`, `cli/render.rs`) ganham o
braço do Mongo com os valores da decisão 34 e acima. `connection_form.rs::KINDS` **não**
muda nesta task (o formulário oferece o Mongo na Task 14). Os `match` de comportamento
(`app/exec.rs` versão mínima, `app/dbpanel.rs`, `app/completion/meta.rs`,
`app/plan.rs`, `metadata.rs`, `app/connect.rs`, `headless/target.rs`) só mudam se não
compilarem; as Tasks 15 e 16 tratam o comportamento.

`TokenCache` (decisão 11): `statement_at` e `segments_around` verificam a língua do
último `sync`; com `MongoShell`, `statement_at` = `lang::statement_at(&texto, offset, lang)`
com o texto inteiro do buffer e `segments_around` = `0..buf.len_bytes()`. O doc do tipo diz
que os cortes incrementais são os do SQL.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/lang/mod.rs
#[test]
fn mongodb_speaks_the_shell() {
    let l = Language::for_kind(DriverKind::Mongodb);
    assert_eq!(l, Language::MongoShell);
    assert_eq!(l.sql_dialect(), None);
    let src = "db.a\n  .find()\ndb.b.find()";
    assert_eq!(split_statements(src, l), crate::mongo::split_statements(src));
    assert_eq!(statement_at(src, 3, l), crate::mongo::statement_at(src, 3));
    assert_eq!(tokenize(src, l), crate::mongo::tokenize(src));
    assert_eq!(classify("use x", l), StatementKind::Other);
    assert!(LexState::initial(l).is_normal());
    let (_, s) = tokenize_from("/* a", l, LexState::initial(l));
    assert!(!s.is_normal());
}

// src/db/caps.rs (o teste da etapa 1 ganha a linha)
assert_eq!(Mongodb.caps(), Caps { database_level: false, file_based: false, default_port: Some(27017) });

// src/db/types.rs
#[test]
fn mongodb_product() {
    assert_eq!(DriverKind::Mongodb.product(), Product::Mongodb);
    assert_eq!(Product::Mongodb.name(), "MongoDB");
    assert_eq!(Product::Mongodb.minimum(), Some((6, 0, 0)));
    assert_eq!(serde_json::to_string(&DriverKind::Mongodb).unwrap(), "\"mongodb\"");
}

// src/config/connections.rs
#[test]
fn mongo_subtable_round_trips() {
    let toml = r#"
[[connection]]
id = "c1"
name = "Atlas produção"
kind = "mongodb"
host = "cluster0.abcde.mongodb.net"
port = 27017
user = "app"
database = "loja"
password = "keyring"
tls = "verify-full"

[connection.mongo]
srv = true
auth_source = "admin"
replica_set = "atlas-xyz"
options = "retryWrites=true&w=majority"
"#;
    let store: ConnectionStore = toml::from_str(toml).unwrap();
    let c = &store.connections[0];
    assert_eq!(c.kind, DriverKind::Mongodb);
    let ConnectionParams::Network { mongo: Some(m), .. } = &c.params else { panic!("{c:?}") };
    assert_eq!(m, &MongoParams {
        srv: true,
        auth_source: Some("admin".into()),
        replica_set: Some("atlas-xyz".into()),
        options: "retryWrites=true&w=majority".into(),
    });
    let back = toml::to_string(&store).unwrap();
    assert!(back.contains("[connection.mongo]") && back.contains("srv = true"), "{back}");
    assert_eq!(toml::from_str::<ConnectionStore>(&back).unwrap(), store);
}

#[test]
fn sql_connections_have_no_mongo_table() {
    let store: ConnectionStore = toml::from_str("[[connection]]\nid = \"p\"\nname = \"pg\"\nkind = \"postgres\"\nhost = \"h\"\nport = 5432\nuser = \"u\"\npassword = \"none\"\n").unwrap();
    let ConnectionParams::Network { mongo, .. } = &store.connections[0].params else { panic!() };
    assert_eq!(mongo, &None);
    assert!(!toml::to_string(&store).unwrap().contains("mongo"));
}

// src/editor/tokens.rs
#[test]
fn mongo_statement_at_uses_the_shell_rules() {
    let buf = Buffer::from_str("db.a\n  .find()\ndb.b.find()");
    let mut cache = TokenCache::new();
    cache.sync(&buf, Language::MongoShell);
    let text = buf.to_string();
    assert_eq!(cache.statement_at(&buf, 5).map(|r| &text[r]), Some("db.a\n  .find()"));
    assert_eq!(cache.segments_around(&buf, 3..4), 0..text.len());
}
```

O teste existente `random_edits_match_full_tokenize` de `src/editor/tokens.rs` passa a
rodar também com `Language::MongoShell` (mesmas edições aleatórias, comparando com
`crate::mongo::tokenize`). Os construtores de `Buffer` e de `ConnectionStore` são os que os
testes vizinhos usam; o implementador ajusta os nomes.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib mongodb_ mongo_ 2>&1 | tail -5`
Expected: FAIL de compilação (`DriverKind::Mongodb` não existe).

- [ ] **Step 3: Implementar, compilando com `cargo check --all-targets` a cada arquivo**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src tests
git commit -m "feat(db): MongoDB kind, [connection.mongo] and the shell language"
```

### Task 4: URI do MongoDB

**Files:**
- Create: `src/mongo/uri.rs`
- Modify: `src/mongo/mod.rs` (`pub mod uri;`), `src/i18n.rs`
- Test: `src/mongo/uri.rs`

**Interfaces:**
- Consumes: `config::connections::{MongoParams, TlsMode}`, `secrets::Secret`.
- Produces (`crate::mongo::uri`):

```rust
/// A pasted `mongodb://` or `mongodb+srv://` URI, split into the form's fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUri {
    pub srv: bool,
    pub host: String,
    pub port: Option<u16>,
    /// Hosts after the first one, dropped (the driver discovers them from the first).
    pub other_hosts: usize,
    /// Percent-decoded; empty without credentials.
    pub user: String,
    /// Percent-decoded; never written to `connections.toml`.
    pub password: Option<Secret>,
    pub database: Option<String>,
    pub auth_source: Option<String>,
    pub replica_set: Option<String>,
    /// `None` when the URI says nothing about TLS.
    pub tls: Option<TlsMode>,
    pub tls_ca: Option<String>,
    /// The other options, in their order, as `k=v&k=v`.
    pub options: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UriError { NotMongo, NoHost, BadPort, BadEncoding, Secret(String), Mechanism(String) }
impl UriError { pub fn message(&self) -> String } // localizada

pub fn parse(uri: &str) -> Result<ParsedUri, UriError>;
/// Checks a typed `options` value with the rules of `parse`.
pub fn check_options(options: &str) -> Result<(), UriError>;
/// Whether `options` sets a proxy (`proxyHost`, `proxyPort`, `proxyUsername`).
pub fn has_proxy(options: &str) -> bool;
/// The connection string the driver parses: no user, no password, ever.
pub fn connection_string(host: &str, port: u16, p: &MongoParams, database: Option<&str>) -> String;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsChoice { Off, Insecure, Full }
/// What a TLS mode means on MongoDB (decision 19 of the plan, spec §7.1).
pub fn effective_tls(mode: TlsMode, p: &MongoParams) -> TlsChoice;
```

Opções que `parse` tira de `options` e põe nos campos: `authSource`, `replicaSet`, `tls`,
`ssl`, `tlsInsecure`, `tlsAllowInvalidCertificates`, `tlsAllowInvalidHostnames`,
`tlsCAFile` (nomes sem diferença de maiúsculas, como o driver). `authMechanism`
SCRAM fica em `options`. `connection_string` não leva `authSource` nem `replicaSet` (a Task
13 põe nos `ClientOptions`).

Mensagens novas (`Msg`, en / pt-BR):
- `FormUriInvalid`: "Not a MongoDB URI (mongodb:// or mongodb+srv://)." / "Não é uma URI do MongoDB (mongodb:// ou mongodb+srv://)."
- `FormUriNoHost`: "The URI has no host." / "A URI não tem host."
- `FormUriBadPort`: "The URI's port is not a number from 1 to 65535." / "A porta da URI não é um número de 1 a 65535."
- `FormUriEncoding`: "The URI has an invalid % escape." / "A URI tem um escape % inválido."
- `FormUriSecret`: "The URI option {name} holds a secret and is not saved; remove it." / "A opção {name} da URI guarda um segredo e não é gravada; tire-a."
- `FormUriMechanism`: "Authentication {name} is not supported yet (SCRAM only)." / "A autenticação {name} ainda não é suportada (só SCRAM)."

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[test]
fn atlas_srv_uri() {
    let p = parse("mongodb+srv://app:s%40cret@cluster0.abcde.mongodb.net/loja?retryWrites=true&w=majority&authSource=admin&replicaSet=atlas-xyz").unwrap();
    assert!(p.srv);
    assert_eq!((p.host.as_str(), p.port, p.other_hosts), ("cluster0.abcde.mongodb.net", None, 0));
    assert_eq!(p.user, "app");
    assert_eq!(p.password.as_ref().map(|s| s.expose()), Some("s@cret"));
    assert_eq!(p.database.as_deref(), Some("loja"));
    assert_eq!(p.auth_source.as_deref(), Some("admin"));
    assert_eq!(p.replica_set.as_deref(), Some("atlas-xyz"));
    assert_eq!((p.tls, p.options.as_str()), (None, "retryWrites=true&w=majority"));
}

#[test]
fn several_hosts_keep_the_first() {
    let p = parse("mongodb://h1:27018,h2:27019,[::1]/?tls=true&tlsCAFile=%2Fetc%2Fca.pem").unwrap();
    assert_eq!((p.host.as_str(), p.port, p.other_hosts), ("h1", Some(27018), 2));
    assert_eq!((p.tls, p.tls_ca.as_deref()), (Some(TlsMode::VerifyFull), Some("/etc/ca.pem")));
    assert_eq!((p.user.as_str(), p.password.is_none(), p.options.as_str()), ("", true, ""));
    assert_eq!(parse("mongodb://[::1]:27017").unwrap().host, "::1");
}

#[test]
fn tls_options_map_to_modes() {
    let tls = |q: &str| parse(&format!("mongodb://h/?{q}")).unwrap().tls;
    assert_eq!(tls("tls=false"), Some(TlsMode::Disable));
    assert_eq!(tls("ssl=true"), Some(TlsMode::VerifyFull));
    assert_eq!(tls("TLS=true&tlsInsecure=true"), Some(TlsMode::Require));
    assert_eq!(tls("tls=true&tlsAllowInvalidCertificates=true"), Some(TlsMode::Require));
    assert_eq!(tls("tls=true&tlsAllowInvalidHostnames=true"), Some(TlsMode::Require));
    assert_eq!(tls("w=1"), None);
}

#[test]
fn secrets_and_other_mechanisms_are_refused() {
    for opt in ["authMechanismProperties=AWS_SESSION_TOKEN:x", "tlsCertificateKeyFilePassword=x", "tlsCertificateKeyFile=/k.pem", "password=x", "proxyPassword=x"] {
        let name = opt.split('=').next().unwrap();
        assert_eq!(parse(&format!("mongodb://h/?{opt}")), Err(UriError::Secret(name.into())));
        assert_eq!(check_options(opt), Err(UriError::Secret(name.into())));
    }
    assert_eq!(parse("mongodb://h/?authMechanism=MONGODB-X509"), Err(UriError::Mechanism("MONGODB-X509".into())));
    assert_eq!(parse("mongodb://h/?authMechanism=SCRAM-SHA-256").unwrap().options, "authMechanism=SCRAM-SHA-256");
    assert!(has_proxy("w=1&proxyHost=p") && !has_proxy("w=1"));
}

#[test]
fn malformed_uris() {
    assert_eq!(parse("postgres://h"), Err(UriError::NotMongo));
    assert_eq!(parse("mongodb://"), Err(UriError::NoHost));
    assert_eq!(parse("mongodb://h:99999"), Err(UriError::BadPort));
    assert_eq!(parse("mongodb://a%ZZ@h"), Err(UriError::BadEncoding));
}

#[test]
fn connection_string_never_holds_credentials() {
    let p = MongoParams { options: "w=majority".into(), ..Default::default() };
    assert_eq!(connection_string("db", 27017, &p, Some("loja")), "mongodb://db:27017/loja?w=majority");
    let srv = MongoParams { srv: true, ..Default::default() };
    assert_eq!(connection_string("cluster0.x.net", 27017, &srv, None), "mongodb+srv://cluster0.x.net/");
    assert_eq!(connection_string("::1", 27017, &MongoParams::default(), Some("a/b")), "mongodb://[::1]:27017/a%2Fb");
    let all = MongoParams { auth_source: Some("admin".into()), replica_set: Some("rs".into()), ..p };
    assert!(!connection_string("db", 1, &all, None).contains('@'));
}

#[test]
fn mongodb_default_tls() {
    let srv = MongoParams { srv: true, ..Default::default() };
    let plain = MongoParams::default();
    let opt = |o: &str| MongoParams { options: o.into(), ..Default::default() };
    assert_eq!(effective_tls(TlsMode::Prefer, &srv), TlsChoice::Full);
    assert_eq!(effective_tls(TlsMode::Prefer, &plain), TlsChoice::Off);
    assert_eq!(effective_tls(TlsMode::Prefer, &opt("tls=true")), TlsChoice::Full);
    assert_eq!(effective_tls(TlsMode::Prefer, &opt("ssl=true")), TlsChoice::Full);
    assert_eq!(effective_tls(TlsMode::Disable, &srv), TlsChoice::Off);
    assert_eq!(effective_tls(TlsMode::Require, &plain), TlsChoice::Insecure);
    assert_eq!(effective_tls(TlsMode::VerifyCa, &plain), TlsChoice::Full);
    assert_eq!(effective_tls(TlsMode::VerifyFull, &plain), TlsChoice::Full);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib mongo::uri`
Expected: FAIL.

- [ ] **Step 3: Implementar** (percent-decoding à mão, sem crate novo; `UriError::message`
  com `trf`).

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib mongo::uri && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/mongo src/i18n.rs
git commit -m "feat(mongo): parse pasted MongoDB URIs without keeping secrets"
```

### Task 5: BSON → `Value` e colunas

**Files:**
- Create: `src/db/mongo/mod.rs` (só `pub mod convert;` por enquanto; o doc do módulo
  descreve as peças que as Tasks 6–13 acrescentam), `src/db/mongo/convert.rs`
- Modify: `src/db/mod.rs` (`pub mod mongo;`), `Cargo.toml`, `Cargo.lock`
- Test: `src/db/mongo/convert.rs`

`Cargo.toml` (bloco novo depois de `rustls-native-certs`):

```toml
# MongoDB values and Extended JSON (`serde_json-1` gives `Bson::into_relaxed_extjson`).
bson = { version = "3.1", features = ["serde_json-1"] }
```

**Interfaces:**
- Consumes: `Value::Missing` (etapa 1), `Column`.
- Produces (`crate::db::mongo::convert`):
  - `pub fn bson_type_name(b: &Bson) -> &'static str` — os nomes do `$type` do MongoDB:
    `double string object array binData undefined objectId bool date null regex
    javascript symbol int timestamp long decimal minKey maxKey dbPointer`.
  - `pub fn to_value(b: &Bson) -> Value` — tabela do spec §7.6 com a decisão 22.
  - `pub fn relaxed_json(b: &Bson) -> String` — Extended JSON relaxado compacto.
  - `pub struct Shape` com `pub fn from_first_batch(docs: &[Document]) -> Shape`,
    `pub fn columns(&self) -> &[Column]`, `pub fn admit(&mut self, doc: &Document) -> Vec<Column>`
    (colunas novas do documento, já acrescentadas) e
    `pub fn row(&self, doc: &Document) -> Vec<Value>` (ausente → `Missing`).
    Colunas na ordem em que as chaves aparecem, `_id` sempre primeiro; `type_name` é o
    tipo visto no primeiro lote, `mixed` com mais de um, sem contar `null` (só `null` →
    `null`); colunas de `admit` têm o tipo do documento que as trouxe.
  - `pub fn scalar_rows(values: &[Bson]) -> (Vec<Column>, Vec<Vec<Value>>)` — uma coluna
    `result` (tipo pela mesma regra), uma linha por valor.

- [ ] **Step 1: Escrever os testes que falham**

```rust
use bson::{doc, oid::ObjectId, spec::BinarySubtype, Binary, Bson, DateTime, Regex, Timestamp};

#[test]
fn values_follow_the_spec_table() {
    let oid = ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
    let uuid = Binary { subtype: BinarySubtype::Uuid, bytes: vec![0x12; 16] };
    let cases: Vec<(Bson, Value, &str)> = vec![
        (Bson::Null, Value::Null, "null"),
        (Bson::Boolean(true), Value::Bool(true), "bool"),
        (Bson::Int32(42), Value::Int(42), "int"),
        (Bson::Int64(1 << 40), Value::Int(1 << 40), "long"),
        (Bson::Double(3.14), Value::Float(3.14), "double"),
        (Bson::Decimal128("10.50".parse().unwrap()), Value::Decimal("10.50".into()), "decimal"),
        (Bson::String("é".into()), Value::Text("é".into()), "string"),
        (Bson::DateTime(DateTime::from_millis(1_797_069_600_000)), Value::Timestamp("2026-12-12T10:00:00.000Z".into()), "date"),
        (Bson::ObjectId(oid), Value::Other("ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")".into()), "objectId"),
        (Bson::Binary(uuid), Value::Uuid("12121212-1212-1212-1212-121212121212".into()), "binData"),
        (Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: vec![1, 2] }), Value::Bytes(vec![1, 2]), "binData"),
        (Bson::Binary(Binary { subtype: BinarySubtype::UserDefined(0x80), bytes: vec![1, 2] }),
         Value::Json(r#"{"$binary":{"base64":"AQI=","subType":"80"}}"#.into()), "binData"),
        (Bson::Document(doc! {"b": 1, "a": {"$oid_like": "x"}}), Value::Json(r#"{"b":1,"a":{"$oid_like":"x"}}"#.into()), "object"),
        (Bson::Array(vec![Bson::Int32(1), Bson::String("x".into())]), Value::Json(r#"[1,"x"]"#.into()), "array"),
        (Bson::Timestamp(Timestamp { time: 1, increment: 2 }), Value::Other(r#"{"$timestamp":{"t":1,"i":2}}"#.into()), "timestamp"),
        (Bson::RegularExpression(Regex::new("a", "i")), Value::Other(r#"{"$regularExpression":{"pattern":"a","options":"i"}}"#.into()), "regex"),
        (Bson::MinKey, Value::Other(r#"{"$minKey":1}"#.into()), "minKey"),
        (Bson::MaxKey, Value::Other(r#"{"$maxKey":1}"#.into()), "maxKey"),
    ];
    for (b, v, t) in cases {
        assert_eq!(to_value(&b), v, "{b:?}");
        assert_eq!(bson_type_name(&b), t, "{b:?}");
    }
}

fn names(cols: &[Column]) -> Vec<&str> { cols.iter().map(|c| c.name.as_str()).collect() }

#[test]
fn columns_from_the_first_batch_with_id_first() {
    let docs = vec![doc! {"n": 1, "_id": 1}, doc! {"n": "x", "extra": true, "z": null}];
    let shape = Shape::from_first_batch(&docs);
    assert_eq!(names(shape.columns()), ["_id", "n", "extra", "z"]);
    let types: Vec<&str> = shape.columns().iter().map(|c| c.type_name.as_str()).collect();
    assert_eq!(types, ["int", "mixed", "bool", "null"]);
    assert_eq!(shape.row(&docs[1]), vec![Value::Missing, Value::Text("x".into()), Value::Bool(true), Value::Null]);
}

#[test]
fn later_keys_become_more_columns() {
    let mut shape = Shape::from_first_batch(&[doc! {"_id": 1, "a": null}, doc! {"_id": 2, "a": 5}]);
    assert_eq!(shape.columns()[1].type_name, "int");
    assert_eq!(names(&shape.admit(&doc! {"_id": 3, "late": 1, "later": "x"})), ["late", "later"]);
    assert!(shape.admit(&doc! {"late": 3}).is_empty());
    assert_eq!(shape.row(&doc! {"later": "y"}), vec![Value::Missing, Value::Missing, Value::Missing, Value::Text("y".into())]);
}

#[test]
fn scalars_go_in_a_result_column() {
    let (cols, rows) = scalar_rows(&[Bson::Int32(1), Bson::Null, Bson::Int32(2)]);
    assert_eq!((names(&cols), cols[0].type_name.as_str()), (vec!["result"], "int"));
    assert_eq!(rows, vec![vec![Value::Int(1)], vec![Value::Null], vec![Value::Int(2)]]);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::convert`
Expected: FAIL.

- [ ] **Step 3: Implementar** (data com `jiff`, já dependência; data fora do intervalo de
  `jiff` → `Other` com o Extended JSON; `Float` não finito como `Value::Float`).

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib db::mongo::convert && cargo test && cargo +1.94 check --all-targets --locked`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/db/mod.rs src/db/mongo
git commit -m "feat(mongo): BSON values and document columns for the grid"
```

### Task 6: a barreira (classes de operação)

**Files:**
- Create: `src/db/mongo/barrier.rs`
- Modify: `src/db/mongo/mod.rs`, `src/db/mod.rs` (`DbError::OpRefused` e `localized`),
  `src/headless/error.rs` (`OpRefused` → `ErrorCode::ReadOnly`), `src/i18n.rs`, e os
  `match` exaustivos sobre `DbError` que quebrarem
- Test: `src/db/mongo/barrier.rs`

**Interfaces:**
- Consumes: `bson::{Bson, Document}`.
- Produces (`crate::db::mongo::barrier`):

```rust
/// What an operation does to the server (spec §7.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpClass { Read, Write, Destructive, Admin }

/// One call of the shell API that reaches the server, with what classifying it needs.
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    Find, FindOne, Count, EstimatedCount, Distinct, ListIndexes, CollStats, DbStats,
    ListCollections, ListDatabases,
    Aggregate(&'a [Document]),
    RunCommand(&'a Document),
    InsertOne, InsertMany, ReplaceOne, FindOneAndUpdate, FindOneAndReplace, FindOneAndDelete,
    UpdateOne, DeleteOne,
    UpdateMany(&'a Document), DeleteMany(&'a Document),
    BulkWrite(&'a [Document]),
    CreateIndex, CreateCollection, CreateView,
    DropIndex, Drop, RenameCollection, DropDatabase,
}

pub fn class_of(op: Op<'_>) -> OpClass;
/// `runCommand`: Read only for the closed list of spec §7.8 (names compared without case,
/// `isMaster`/`ismaster` as `hello`; `explain` by what it explains); anything else Admin.
pub fn command_class(cmd: &Document) -> OpClass;
/// Whether a pipeline has a top-level `$out` or `$merge` stage.
pub fn pipeline_writes(pipeline: &[Document]) -> bool;

/// What a session lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// CLI, MCP and the AI's read mode: reads only, refusals say "read-only".
    ReadOnly,
    /// The TUI in stage 2a: reads only, refusals say writes come later.
    ReadsOnly,
}
impl Policy {
    /// `Ok` when `class` may run; else the refusal for operation `op` (e.g. `db.c.insertOne`).
    pub fn check(self, op: &str, class: OpClass) -> Result<(), DbError>;
}
```

- `DbError::OpRefused { op: String, class: OpClass, read_only: bool }`, `#[error("refused: {op}")]`.
  `localized()`: `trf(if read_only { MongoReadOnlyRefused } else { MongoWriteLater }, &[("op", op), ("class", classe)])`.
- Mensagens (en / pt-BR):
  - `MongoWriteLater`: "{op} changes the database ({class}); writing to MongoDB arrives in a later version of DatabaseTUI. Nothing was sent." / "{op} altera o banco ({class}); a escrita no MongoDB chega numa versão futura do DatabaseTUI. Nada foi enviado."
  - `MongoReadOnlyRefused`: "Read-only session: {op} ({class}) was refused before reaching the server." / "Sessão somente leitura: {op} ({class}) foi recusado antes de chegar ao servidor."
  - `MongoClassWrite` "write" / "escrita"; `MongoClassDestructive` "destructive" / "destrutiva"; `MongoClassAdmin` "administrative" / "administrativa".

Regras de `class_of`: leituras → `Read`; `Aggregate` com `pipeline_writes` → `Write`;
`UpdateMany`/`DeleteMany` com filtro sem chaves → `Destructive`, senão `Write`;
`BulkWrite` → `Destructive` se algum item é `deleteMany` ou `updateMany` com `filter`
ausente ou vazio, senão `Write`; `Drop`, `DropIndex`, `DropDatabase`,
`RenameCollection` → `Destructive`; o resto da escrita → `Write`; `RunCommand` →
`command_class`. Lista de leitura de `command_class`: `ping`, `buildInfo`, `hello`,
`isMaster`, `serverStatus`, `dbStats`, `collStats`, `listCollections`, `listIndexes`,
`listDatabases`, `count`, `distinct`, `find`, `aggregate` sem escrita no pipeline,
`explain` cujo documento interno é de leitura.

- [ ] **Step 1: Escrever os testes que falham**

```rust
use bson::doc;

#[test]
fn every_method_has_its_class() {
    use Op::*;
    let read = [doc! {"$match": {}}, doc! {"$group": {"_id": 1}}];
    let out = [doc! {"$match": {}}, doc! {"$out": "x"}];
    let merge = [doc! {"$merge": {"into": "x"}}];
    let (empty, some) = (doc! {}, doc! {"a": 1});
    let table: Vec<(Op, OpClass)> = vec![
        (Find, OpClass::Read), (FindOne, OpClass::Read), (Count, OpClass::Read),
        (EstimatedCount, OpClass::Read), (Distinct, OpClass::Read), (ListIndexes, OpClass::Read),
        (CollStats, OpClass::Read), (DbStats, OpClass::Read), (ListCollections, OpClass::Read),
        (ListDatabases, OpClass::Read), (Aggregate(&read), OpClass::Read),
        (Aggregate(&out), OpClass::Write), (Aggregate(&merge), OpClass::Write),
        (InsertOne, OpClass::Write), (InsertMany, OpClass::Write), (ReplaceOne, OpClass::Write),
        (UpdateOne, OpClass::Write), (DeleteOne, OpClass::Write),
        (UpdateMany(&some), OpClass::Write), (UpdateMany(&empty), OpClass::Destructive),
        (DeleteMany(&some), OpClass::Write), (DeleteMany(&empty), OpClass::Destructive),
        (FindOneAndUpdate, OpClass::Write), (FindOneAndReplace, OpClass::Write),
        (FindOneAndDelete, OpClass::Write), (CreateIndex, OpClass::Write),
        (CreateCollection, OpClass::Write), (CreateView, OpClass::Write),
        (DropIndex, OpClass::Destructive), (Drop, OpClass::Destructive),
        (RenameCollection, OpClass::Destructive), (DropDatabase, OpClass::Destructive),
    ];
    for (op, want) in table {
        assert_eq!(class_of(op), want, "{op:?}");
    }
}

#[test]
fn bulk_write_takes_its_strongest_item() {
    let w = [doc! {"insertOne": {"document": {}}}, doc! {"deleteMany": {"filter": {"a": 1}}}];
    let d1 = [doc! {"insertOne": {"document": {}}}, doc! {"deleteMany": {"filter": {}}}];
    let d2 = [doc! {"updateMany": {"update": {"$set": {"a": 1}}}}];
    assert_eq!(class_of(Op::BulkWrite(&w)), OpClass::Write);
    assert_eq!(class_of(Op::BulkWrite(&d1)), OpClass::Destructive);
    assert_eq!(class_of(Op::BulkWrite(&d2)), OpClass::Destructive);
}

#[test]
fn run_command_reads_only_from_the_closed_list() {
    for cmd in [
        doc! {"ping": 1}, doc! {"buildInfo": 1}, doc! {"buildinfo": 1}, doc! {"hello": 1},
        doc! {"isMaster": 1}, doc! {"serverStatus": 1}, doc! {"dbStats": 1}, doc! {"collStats": "c"},
        doc! {"listCollections": 1}, doc! {"listIndexes": "c"}, doc! {"listDatabases": 1},
        doc! {"count": "c"}, doc! {"distinct": "c", "key": "a"}, doc! {"find": "c"},
        doc! {"aggregate": "c", "pipeline": [{"$match": {}}], "cursor": {}},
        doc! {"explain": {"find": "c"}},
    ] {
        assert_eq!(command_class(&cmd), OpClass::Read, "{cmd}");
    }
    for cmd in [
        doc! {"aggregate": "c", "pipeline": [{"$out": "x"}], "cursor": {}},
        doc! {"explain": {"aggregate": "c", "pipeline": [{"$merge": {"into": "x"}}]}},
        doc! {"explain": {"delete": "c", "deletes": []}},
        doc! {"insert": "c", "documents": []}, doc! {"dropDatabase": 1}, doc! {"killOp": 1, "op": 3},
        doc! {"createUser": "u"}, doc! {"setParameter": 1}, doc! {"shutdown": 1}, doc! {"eval": "1"},
        doc! {}, doc! {"getMore": 1},
    ] {
        assert_eq!(command_class(&cmd), OpClass::Admin, "{cmd}");
    }
}

#[test]
fn policies_refuse_everything_but_reads() {
    for policy in [Policy::ReadOnly, Policy::ReadsOnly] {
        assert_eq!(policy.check("db.c.find", OpClass::Read), Ok(()));
        for class in [OpClass::Write, OpClass::Destructive, OpClass::Admin] {
            assert_eq!(
                policy.check("db.c.insertOne", class),
                Err(DbError::OpRefused { op: "db.c.insertOne".into(), class, read_only: policy == Policy::ReadOnly })
            );
        }
    }
    let msg = Policy::ReadsOnly.check("db.c.drop", OpClass::Destructive).unwrap_err().localized();
    assert!(msg.contains("db.c.drop"), "{msg}");
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::barrier`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib db::mongo::barrier && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add -u src && git add src/db/mongo/barrier.rs
git commit -m "feat(mongo): classify every shell operation for the read-only barrier"
```

### Task 7: saída de texto do statement (`Log`)

**Files:**
- Modify: `src/db/types.rs` (`SinkMsg::Log`), `src/db/worker.rs` (`SessionEvent::Log`,
  `Statement::accept`), `src/result.rs` (`ResultSet::log`, `ResultTabs`), `src/app/exec.rs`
  (evento `Log`; `Columns` preserva o `log`), `src/app/ai/session.rs`,
  `src/headless/run.rs`, `src/export/job.rs` (ignoram `Log` nesta etapa),
  `src/db/testing.rs` (`FakeExec::LogThen`), `src/db/mod.rs` (doc de `Session::execute`)
- Test: `src/result.rs`, `src/db/worker.rs`

**Interfaces:**
- Consumes: etapa 1 (`MoreColumns` mostra onde cada caminho trata mensagens novas).
- Produces:
  - `SinkMsg::Log(String)` — doc: "Text the statement printed (MongoDB `print`, a write's
    reply); sent before `Columns`. SQL sessions never send it."
  - `SessionEvent::Log { run_id: u64, text: String }`, emitido na hora (não entra em
    `carry`), como `Columns`.
  - `ResultSet::log: Vec<String>` (campo público, doc: "What the statement printed, in
    order (MongoDB); empty for SQL.").
  - `ResultTabs::finish_without_rows` não remove uma aba com `log` não vazio;
    `ResultTabs::fail` mantém o `log` da aba que falhou.
  - `FakeExec::LogThen { lines: Vec<String>, then: Box<FakeExec> }`: manda cada linha
    como `Log` e continua como `then`.
  - Doc de `Session::execute`: acrescentar o parágrafo "A MongoDB session sends `Log`
    before `Columns`, and when the receiver is dropped it stops reading and drops its
    cursor instead of draining it: the protocol keeps no state to drain (plan 2a,
    decision 16)."

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/result.rs
#[test]
fn a_tab_with_log_survives_and_keeps_it() {
    let mut tabs = ResultTabs::default();
    tabs.start(0, "print(1)".into());
    tabs.current_mut().unwrap().rs.log.push("1".into());
    tabs.start(1, "x".into());
    tabs.finish_without_rows(0, false);
    assert_eq!(tabs.len(), 2);
    tabs.current_mut().unwrap().rs.log.push("before".into());
    tabs.fail(1, "x", "boom".into(), None);
    let t = tabs.current().unwrap();
    assert_eq!((t.rs.error.as_deref(), t.rs.log.clone()), (Some("boom"), vec!["before".to_string()]));
}

// src/db/worker.rs
#[tokio::test]
async fn log_is_forwarded_before_columns() {
    // FakeExec::LogThen { lines: ["a", "b"], then: Rows { columns: ["x"], rows: [[1]] } }
    // Eventos do statement: Started, Log("a"), Log("b"), Columns([x]), Rows([[1]]), Done.
}
```

O teste do worker segue o molde de `more_columns_are_forwarded_in_order` (etapa 1); o do
app (`Columns` depois de `Log` não apaga o `log`) vai em `tests/app_flow.rs` com
`register_fake` e `FakeExec::LogThen`, conferindo `tab.results.current().rs.log`.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib a_tab_with_log log_is_forwarded`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src tests
git commit -m "feat(result): text a statement prints travels with its result"
```

### Task 8: backend do Mongo e o servidor de documentos falso

**Files:**
- Create: `src/db/mongo/backend.rs`
- Modify: `src/db/mongo/mod.rs`, `src/db/testing.rs`
- Test: `src/db/testing.rs` (módulo de testes próprio do falso de documentos)

**Interfaces:**
- Consumes: Task 5 (`bson`).
- Produces (`crate::db::mongo::backend`):

```rust
/// What `find` sends; the cursor methods of the shell fill it before it opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FindSpec {
    pub filter: Document,
    pub projection: Option<Document>,
    pub sort: Option<Document>,
    pub skip: Option<u64>,
    pub limit: Option<i64>,
    pub hint: Option<Bson>,
    pub max_time_ms: Option<u64>,
    pub batch_size: Option<u32>,
}

/// A cursor to open on the server.
#[derive(Debug, Clone, PartialEq)]
pub enum CursorRequest {
    Find { db: String, coll: String, spec: FindSpec },
    /// `coll: None` is a database-level aggregate (`db.aggregate`).
    Aggregate { db: String, coll: Option<String>, pipeline: Vec<Document>, batch_size: Option<u32>, max_time_ms: Option<u64>, hint: Option<Bson> },
}

/// One entry of `listDatabases`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseEntry { pub name: String, pub size_on_disk: u64, pub empty: bool }

/// The server operations the shell API needs. Every call carries `comment`, which the
/// cancel looks for in `$currentOp`. No method writes: writes arrive in stage 3.
#[async_trait]
pub trait MongoBackend: Send + Sync {
    async fn server_version(&self) -> Result<String, DbError>;
    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError>;
    /// The raw `listCollections` documents (`name`, `type`, `options`).
    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError>;
    async fn open_cursor(&self, req: &CursorRequest, comment: &str) -> Result<Box<dyn DocStream>, DbError>;
    async fn count_documents(&self, db: &str, coll: &str, filter: Document, skip: Option<u64>, limit: Option<u64>, comment: &str) -> Result<u64, DbError>;
    async fn estimated_count(&self, db: &str, coll: &str, comment: &str) -> Result<u64, DbError>;
    async fn distinct(&self, db: &str, coll: &str, key: &str, filter: Document, comment: &str) -> Result<Vec<Bson>, DbError>;
    async fn list_indexes(&self, db: &str, coll: &str, comment: &str) -> Result<Vec<Document>, DbError>;
    /// `cmd` already holds `comment` (the caller adds it when absent).
    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError>;
    /// Kills the server operations whose comment is `comment`; how many there were.
    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError>;
}

/// An open cursor. Dropping it closes it on the server.
#[async_trait]
pub trait DocStream: Send {
    /// Up to `max` documents; empty once the cursor is exhausted.
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError>;
}
```

- Em `db::testing` (o "modo documento" do spec §10):
  - `pub struct FakeDocs` (builder): `FakeDocs::new(host: &str)`,
    `.version(&str)` (padrão `"8.0.4"`), `.collection(db: &str, name: &str, docs: Vec<Document>)`,
    `.view(db, name)`, `.hold_reads()` (todo `next_batch`, `count_documents` e
    `distinct` ficam pendentes para sempre), `.deny_list_databases()` (`listDatabases`
    responde erro de permissão).
  - `pub fn register_fake_docs(docs: FakeDocs) -> FakeDocsServer` (chave: o host
    `fake://…`, como `register_fake`).
  - `#[derive(Clone)] pub struct FakeDocsServer` com `ops(&self) -> Vec<String>`
    (ex.: `"find loja.pedidos"`, `"aggregate loja.pedidos"`, `"count loja.pedidos"`,
    `"distinct loja.pedidos"`, `"command loja ping"`, `"listCollections loja"`,
    `"listDatabases"`, `"close loja.pedidos"` quando um cursor é solto),
    `comments(&self) -> Vec<String>` (o comentário de cada operação) e
    `killed(&self) -> Vec<String>` (comentários pedidos em `kill_ops`).
  - `pub(crate) fn fake_docs_backend(host: &str) -> Option<Arc<dyn MongoBackend>>`, usado
    pela Task 11.
  - O falso entende: filtro vazio ou de igualdade em campos de primeiro nível; `sort` por
    uma chave (inteiros e strings, `1`/`-1`); `skip`; `limit`; projeção de inclusão de
    primeiro nível (com `_id`); pipeline com `$match` (igualdade) e `$limit`; outro
    estágio → `DbError::Query` "fake: unsupported stage". `run_command`: `ping`,
    `buildInfo` (`version`), `hello`, `dbStats`, `collStats`; outro →
    `DbError::Query`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_find_filters_sorts_and_pages() {
    let server = register_fake_docs(FakeDocs::new("fake://docs-find").collection("loja", "p",
        (1..=5).map(|n| doc! {"_id": n, "par": n % 2 == 0}).collect()));
    let b = fake_docs_backend("fake://docs-find").unwrap();
    let spec = FindSpec { filter: doc! {"par": false}, sort: Some(doc! {"_id": -1}), skip: Some(1), limit: Some(5), ..Default::default() };
    let mut cur = b.open_cursor(&CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec }, "dbtui:t:1").await.unwrap();
    assert_eq!(cur.next_batch(1).await.unwrap(), vec![doc! {"_id": 3, "par": false}]);
    assert_eq!(cur.next_batch(10).await.unwrap(), vec![doc! {"_id": 1, "par": false}]);
    assert!(cur.next_batch(10).await.unwrap().is_empty());
    drop(cur);
    assert_eq!(server.ops(), ["find loja.p", "close loja.p"]);
    assert_eq!(server.comments(), ["dbtui:t:1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_counts_lists_and_kills() {
    let server = register_fake_docs(FakeDocs::new("fake://docs-misc")
        .collection("loja", "a", vec![doc! {"k": 1}, doc! {"k": 1}, doc! {"k": 2}])
        .view("loja", "v"));
    let b = fake_docs_backend("fake://docs-misc").unwrap();
    assert_eq!(b.count_documents("loja", "a", doc! {"k": 1}, None, None, "c").await.unwrap(), 2);
    assert_eq!(b.distinct("loja", "a", "k", doc! {}, "c").await.unwrap(), vec![Bson::Int32(1), Bson::Int32(2)]);
    let names: Vec<_> = b.list_collections("loja", "c").await.unwrap().iter().map(|d| d.get_str("name").unwrap().to_string()).collect();
    assert_eq!(names, ["a", "v"]);
    assert_eq!(b.list_databases("c").await.unwrap()[0].name, "loja");
    assert_eq!(b.kill_ops("dbtui:t:9").await.unwrap(), 0);
    assert_eq!(server.killed(), ["dbtui:t:9"]);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib fake_docs_`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib fake_docs_ && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db/mongo src/db/testing.rs
git commit -m "feat(mongo): backend trait and a fake document server for tests"
```

### Task 9: o motor JavaScript (thread, caixa de areia, tipos BSON)

**Files:**
- Create: `src/db/mongo/engine/mod.rs`, `src/db/mongo/engine/convert.rs`,
  `src/db/mongo/engine/prelude.js`
- Modify: `src/db/mongo/mod.rs`, `Cargo.toml`, `Cargo.lock`, `src/i18n.rs`
- Test: `src/db/mongo/engine/mod.rs`

`Cargo.toml`:

```toml
# The embedded JavaScript engine of MongoDB connections (QuickJS-ng). No `macro`: the
# shell API is a JS prelude over plain host functions. Never `rust-alloc` or
# `allocator`: they turn the memory limit off.
rquickjs = { version = "0.15", default-features = false, features = ["std"] }
```

**Interfaces:**
- Consumes: Task 2 (`rewrite_declarations`), Task 5 (`relaxed_json`), Task 6 (`Policy`),
  Task 8 (`MongoBackend`, `CursorRequest`, `DocStream`).
- Produces (`crate::db::mongo::engine`):

```rust
pub const MEMORY_LIMIT: usize = 256 << 20;
pub const STACK_LIMIT: usize = 1 << 20;
pub const LOG_LIMIT: usize = 1 << 20;

pub struct EngineConfig {
    pub backend: Arc<dyn MongoBackend>,
    pub policy: Policy,
    /// The database `db` starts on.
    pub database: String,
    /// The session's random tag in operation comments.
    pub tag: String,
    /// The runtime the backend futures run on (`Handle::block_on` from the engine thread).
    pub runtime: tokio::runtime::Handle,
}

/// The statement's final value (plan decision 23).
pub enum Final {
    Nothing,
    Cursor(PendingCursor),
    Docs(Vec<Document>),
    Values(Vec<Bson>),
    Scalar(Bson),
}
/// A cursor the statement ended with: what JS already read and did not consume, then the rest.
pub struct PendingCursor { pub buffered: Vec<Document>, pub source: CursorSource }
pub enum CursorSource { Unopened(CursorRequest), Open(Box<dyn DocStream>), Exhausted }

pub struct Evaluated { pub log: Vec<String>, pub result: Result<Final, DbError> }

/// The operation comment of generation `generation` (`dbtui:<tag>:<generation>`).
pub fn op_comment(tag: &str, generation: u64) -> String;

pub struct Engine { /* canal para a thread, JoinHandle, flag */ }
impl Engine {
    /// Starts the engine thread (8 MiB stack) with a fresh runtime and context.
    pub fn start(cfg: EngineConfig) -> Result<Engine, DbError>;
    /// Runs one statement of the script (already split) in the persistent context.
    pub async fn eval(&self, stmt: &str, generation: u64) -> Evaluated;
    /// Makes `db` point at another database (`use`).
    pub fn set_database(&self, db: &str);
    /// A handle that interrupts generation `generation` (and every later call until
    /// the next `eval` of a newer generation): the QuickJS interrupt handler and the
    /// `select!` around backend calls both watch it.
    pub fn interrupter(&self) -> Interrupter;
}
#[derive(Clone)]
pub struct Interrupter { /* Arc com a geração cancelada */ }
impl Interrupter { pub fn interrupt(&self, generation: u64); }
```

O `Drop` do `Engine` fecha o canal e junta a thread (o motor larga o `Runtime` dentro
dela).

Nesta task o prelúdio define o global e os tipos, sem `db` (Task 10):
`print(...args)`, `printjson(v)`, `console.log = print`, `ObjectId(hex?)`,
`ISODate(str?)`, `NumberInt(n)`, `NumberLong(n|str)`, `NumberDecimal(str)`,
`UUID(str?)`, `BinData(subtype, base64)`, `Timestamp(t, i)`, `MinKey()`, `MaxKey()`.
Os objetos de tipo BSON levam a marca não enumerável `__bson` (`"oid"`, `"long"`,
`"decimal"`, `"binary"`, `"timestamp"`, `"minKey"`, `"maxKey"`, `"other"`) e o conteúdo;
`toString`/`toJSON` mostram o Extended JSON. `engine/convert.rs` faz JS→BSON e BSON→JS pela
decisão 24. O objeto host `__dbtui` é definido com `Object.defineProperty`
(não gravável, não configurável) e congelado.

Avaliação de um statement (decisões 7, 8, 13, 23, 26): zera o erro guardado; roda
`ctx.eval(rewrite_declarations(stmt))`; se o valor é `Promise`, roda os jobs pendentes até
assentar; um erro guardado (recusa da barreira, cancelamento) vence; `print` acumula em
`log` até `LOG_LIMIT` bytes e depois uma única linha `MongoOutputCut`. `print` junta os
argumentos com espaço: string como está, `undefined` como `undefined`, o resto em Extended
JSON relaxado compacto; `printjson` indenta com 2 espaços. Exceção "out of memory" →
`DbError::Query` com `MongoOutOfMemory`; interrupção → `DbError::Cancelled`; outra exceção
→ `DbError::Query { message, position }` com a posição tirada do `stack`.

Mensagens (en / pt-BR):
- `MongoOutputCut`: "… output cut at 1 MB" / "… saída cortada em 1 MB"
- `MongoOutOfMemory`: "The script used more than {mb} MB of memory and was stopped." / "O script usou mais de {mb} MB de memória e foi parado."

- [ ] **Step 1: Escrever os testes que falham**

```rust
use crate::db::testing::{fake_docs_backend, register_fake_docs, FakeDocs};

fn engine(host: &str, policy: Policy) -> Engine {
    register_fake_docs(FakeDocs::new(host));
    Engine::start(EngineConfig {
        backend: fake_docs_backend(host).unwrap(),
        policy,
        database: "test".into(),
        tag: "t".into(),
        runtime: tokio::runtime::Handle::current(),
    })
    .unwrap()
}

async fn scalar(e: &Engine, js: &str, generation: u64) -> Bson {
    match e.eval(js, generation).await.result {
        Ok(Final::Scalar(b)) => b,
        Ok(_) => panic!("{js}: not a scalar"),
        Err(err) => panic!("{js}: {err}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn values_and_the_persistent_context() {
    let e = engine("fake://engine-ctx", Policy::ReadsOnly);
    assert_eq!(scalar(&e, "1 + 1", 1).await, Bson::Int32(2));
    assert!(matches!(e.eval("const x = 40", 2).await.result, Ok(Final::Nothing)));
    assert_eq!(scalar(&e, "x + 2", 3).await, Bson::Int32(42));
    assert_eq!(scalar(&e, "2 ** 31", 4).await, Bson::Double(2147483648.0));
    assert_eq!(scalar(&e, "'é'", 5).await, Bson::String("é".into()));
    assert_eq!(scalar(&e, "null", 6).await, Bson::Null);
    assert_eq!(scalar(&e, "(async () => 7)()", 7).await, Bson::Int32(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn rerunning_a_declaration_works() {
    let e = engine("fake://engine-redecl", Policy::ReadsOnly);
    for n in 1..=2 {
        assert!(e.eval("const ids = [1, 2]", n).await.result.is_ok());
        assert!(e.eval("let k = 1", n).await.result.is_ok());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bson_types_round_trip() {
    let e = engine("fake://engine-bson", Policy::ReadsOnly);
    let oid = bson::oid::ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
    for (js, want) in [
        ("NumberLong('9007199254740993')", Bson::Int64(9007199254740993)),
        ("NumberInt(5)", Bson::Int32(5)),
        ("NumberDecimal('10.50')", Bson::Decimal128("10.50".parse().unwrap())),
        ("ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')", Bson::ObjectId(oid)),
        ("ISODate('2026-12-12T10:00:00Z')", Bson::DateTime(bson::DateTime::from_millis(1_797_069_600_000))),
        ("Timestamp(1, 2)", Bson::Timestamp(bson::Timestamp { time: 1, increment: 2 })),
        ("MinKey()", Bson::MinKey),
        ("/ab/i", Bson::RegularExpression(bson::Regex::new("ab", "i"))),
        ("10n", Bson::Int64(10)),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
    }
    match e.eval("({b: 1, a: {d: NumberLong(2), c: [1, 'x']}})", 9).await.result {
        Ok(Final::Docs(d)) => assert_eq!(d, vec![doc! {"b": 1, "a": {"d": 2i64, "c": [1, "x"]}}]),
        _ => panic!(),
    }
    match e.eval("[1, {a: 1}]", 10).await.result {
        Ok(Final::Values(v)) => assert_eq!(v, vec![Bson::Int32(1), Bson::Document(doc! {"a": 1})]),
        _ => panic!(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn print_and_printjson_go_to_the_log() {
    let e = engine("fake://engine-print", Policy::ReadsOnly);
    let out = e.eval("print('a', 1, {b: NumberLong(2)}); printjson({c: ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')}); console.log(undefined)", 1).await;
    assert_eq!(out.log, vec![
        "a 1 {\"b\":2}".to_string(),
        "{\n  \"c\": {\n    \"$oid\": \"65f0a1b2c3d4e5f6a7b8c9d0\"\n  }\n}".to_string(),
        "undefined".to_string(),
    ]);
    let big = e.eval("for (let i = 0; i < 3000; i++) print('x'.repeat(1000))", 2).await;
    assert!(big.log.iter().map(String::len).sum::<usize>() <= LOG_LIMIT + 100);
    assert_eq!(big.log.last().unwrap(), crate::i18n::tr(crate::i18n::Msg::MongoOutputCut));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sandbox_has_no_host_access() {
    let e = engine("fake://engine-sandbox", Policy::ReadsOnly);
    for name in ["require", "std", "os", "process", "fetch", "XMLHttpRequest", "Deno", "scriptArgs"] {
        assert_eq!(scalar(&e, &format!("typeof {name}"), 1).await, Bson::String("undefined".into()), "{name}");
    }
    assert_eq!(scalar(&e, "__dbtui = 1; typeof __dbtui", 2).await, Bson::String("object".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn infinite_loop_is_interrupted() {
    let e = engine("fake://engine-loop", Policy::ReadsOnly);
    let stop = e.interrupter();
    tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(100)).await; stop.interrupt(1) });
    let out = tokio::time::timeout(Duration::from_secs(5), e.eval("try { while (true) {} } catch (e) {}", 1)).await.unwrap();
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    assert_eq!(scalar(&e, "1", 2).await, Bson::Int32(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_limit_is_an_error_of_the_statement() {
    let e = engine("fake://engine-oom", Policy::ReadsOnly);
    let err = e.eval("let a = []; while (true) a.push('x'.repeat(1e6))", 1).await.result.err().unwrap();
    assert!(matches!(&err, DbError::Query { message, .. } if message.contains("256")), "{err:?}");
    assert_eq!(scalar(&e, "'still here'", 2).await, Bson::String("still here".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_carry_their_position() {
    let e = engine("fake://engine-pos", Policy::ReadsOnly);
    let src = "db_x.find(\n  {a: }";
    match e.eval(src, 1).await.result {
        Err(DbError::Query { position: Some(p), .. }) => assert!(p >= src.find('\n').unwrap(), "{p}"),
        other => panic!("{:?}", other.err()),
    }
}
```

O `FakeDocs` registrado sem coleções basta: nenhum desses testes chega ao backend. A
geração interrompida não afeta a seguinte (`infinite_loop_is_interrupted` roda a geração 2
depois de interromper a 1).

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::engine`
Expected: FAIL.

- [ ] **Step 3: Implementar**

`Runtime::set_memory_limit(MEMORY_LIMIT)`, `set_max_stack_size(STACK_LIMIT)`,
`set_interrupt_handler` lendo a geração interrompida contra a geração em curso;
`Context::full` (sem `quickjs-libc`, não há `std`/`os`). O doc do módulo descreve a thread,
a caixa de areia e por que o JS pode mexer no prelúdio sem pular a barreira.

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib db::mongo::engine && cargo test && cargo +1.94 check --all-targets --locked`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/db/mongo src/i18n.rs
git commit -m "feat(mongo): sandboxed QuickJS engine thread with shell value types"
```

### Task 10: a API do shell (leituras) e a barreira no motor

**Files:**
- Modify: `src/db/mongo/engine/mod.rs`, `src/db/mongo/engine/prelude.js`,
  `src/db/mongo/engine/convert.rs`, `src/i18n.rs`
- Test: `src/db/mongo/engine/mod.rs` (módulo `shell_tests`)

**Interfaces:**
- Consumes: Tasks 6, 8, 9.
- Produces: o global `db` e as funções host `__dbtui.call(op, db, coll, args)` e
  `__dbtui.cursor(id, method, args)`; nada novo em Rust fora do motor.

API exposta (spec §7.4, decisão 25):
- `db`: `getName`, `getSiblingDB(name)`, `getCollection(name)`, `getCollectionNames`,
  `getCollectionInfos(filter?)`, `runCommand(doc)`, `adminCommand(doc)` (no `admin`),
  `aggregate(pipeline)`, `stats()`; e, só para a barreira, `createCollection`,
  `createView`, `dropDatabase`. `db.<nome>` e `db["nome"]` são coleções.
- coleção: `find(filter?, projection?)`, `findOne(filter?, projection?)`,
  `aggregate(pipeline)`, `countDocuments(filter?, opts?)`, `count(filter?)`,
  `estimatedDocumentCount()`, `distinct(key, filter?)`, `getIndexes()`, `stats()`,
  `getName()`, `getFullName()`; e, só para a barreira, `insertOne`, `insertMany`,
  `updateOne`, `updateMany`, `replaceOne`, `deleteOne`, `deleteMany`, `findOneAndUpdate`,
  `findOneAndReplace`, `findOneAndDelete`, `bulkWrite`, `createIndex`, `createIndexes`,
  `dropIndex`, `dropIndexes`, `drop`, `renameCollection`. `coll.sub` é a coleção
  `coll.sub`.
- cursor (de `find` e de `aggregate`): `sort`, `limit`, `skip`, `project`/`projection`,
  `hint`, `maxTimeMS`, `batchSize`, `pretty` (não faz nada), `toArray`, `forEach(fn)`,
  `map(fn)` (devolve array), `hasNext`, `next`, `count` (via `countDocuments`, com filtro,
  `skip` e `limit` do cursor). Modificar um cursor já aberto → erro `MongoCursorUsed`.
- Toda chamada que chega ao servidor passa por `__dbtui.call`, que converte os
  argumentos para BSON, monta o `barrier::Op`, chama `Policy::check` com o nome
  `db.<coll>.<método>` (ou `db.<método>`) **antes** de qualquer I/O, guarda a recusa
  (decisão 7) e só então chama o backend dentro de `Handle::block_on(select!(op, interrupção))`.
  Toda operação leva o comentário `op_comment(tag, generation)`; `runCommand` ganha
  `comment` quando não tem. `find`/`aggregate` só classificam e devolvem um cursor
  `Unopened`; o I/O acontece na primeira leitura.

Mensagens (en / pt-BR):
- `MongoNoMethod`: "'{name}' is not a method of {kind}. Available: {list}" / "'{name}' não é um método de {kind}. Disponíveis: {list}"
- `MongoKindDatabase` "a database" / "um database"; `MongoKindCollection` "a collection" / "uma coleção"; `MongoKindCursor` "a cursor" / "um cursor"
- `MongoCursorUsed`: "This cursor was already read; run the query again to change it." / "Este cursor já foi lido; rode a consulta de novo para mudá-lo."

- [ ] **Step 1: Escrever os testes que falham**

```rust
fn pedidos(host: &str) -> FakeDocsServer {
    register_fake_docs(FakeDocs::new(host).collection("loja", "pedidos", vec![
        doc! {"_id": 1, "status": "pago", "n": 10},
        doc! {"_id": 2, "status": "aberto", "n": 20},
        doc! {"_id": 3, "status": "pago", "n": 30},
    ]))
}
// `engine_on(host, policy)` = o `engine` da Task 9 sem registrar, com database "loja".

#[tokio::test(flavor = "multi_thread")]
async fn find_is_lazy_and_reads_on_demand() {
    let server = pedidos("fake://shell-find");
    let e = engine_on("fake://shell-find", Policy::ReadsOnly);
    match e.eval("db.pedidos.find({status: 'pago'}).sort({n: -1}).limit(2)", 1).await.result {
        Ok(Final::Cursor(PendingCursor { buffered, source: CursorSource::Unopened(CursorRequest::Find { db, coll, spec }) })) => {
            assert!(buffered.is_empty());
            assert_eq!((db.as_str(), coll.as_str()), ("loja", "pedidos"));
            assert_eq!((spec.filter, spec.sort, spec.limit), (doc! {"status": "pago"}, Some(doc! {"n": -1}), Some(2)));
        }
        _ => panic!(),
    }
    assert!(server.ops().is_empty());
    assert_eq!(scalar(&e, "db.pedidos.find().toArray().length", 2).await, Bson::Int32(3));
    assert_eq!(server.ops()[0], "find loja.pedidos");
    assert_eq!(server.comments()[0], op_comment("t", 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn read_methods() {
    pedidos("fake://shell-reads");
    let e = engine_on("fake://shell-reads", Policy::ReadsOnly);
    for (js, want) in [
        ("db.pedidos.findOne({_id: 2}).n", Bson::Int32(20)),
        ("db.pedidos.countDocuments({status: 'pago'})", Bson::Int32(2)),
        ("db['pedidos'].find({status: 'pago'}).count()", Bson::Int32(2)),
        ("db.getCollection('pedidos').estimatedDocumentCount()", Bson::Int32(3)),
        ("db.pedidos.distinct('status').length", Bson::Int32(2)),
        ("db.getSiblingDB('outro').getName()", Bson::String("outro".into())),
        ("db.getCollection('a.b').getName()", Bson::String("a.b".into())),
        ("db.pedidos.sub.getFullName()", Bson::String("loja.pedidos.sub".into())),
        ("db.getCollectionNames().join()", Bson::String("pedidos".into())),
        ("db.runCommand({ping: 1}).ok", Bson::Double(1.0)),
        ("let s = 0; db.pedidos.find().forEach(d => s += d.n); s", Bson::Int32(60)),
        ("db.pedidos.find().map(d => d._id).join()", Bson::String("1,2,3".into())),
        ("const c = db.pedidos.find(); c.next(); c.hasNext()", Bson::Boolean(true)),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_methods_list_what_exists() {
    pedidos("fake://shell-nomethod");
    let e = engine_on("fake://shell-nomethod", Policy::ReadsOnly);
    let err = e.eval("db.pedidos.fnd()", 1).await.result.err().unwrap();
    let DbError::Query { message, .. } = err else { panic!() };
    assert!(message.contains("'fnd'") && message.contains("countDocuments, distinct"), "{message}");
    let err = e.eval("db.pedidos.find().sortt({})", 2).await.result.err().unwrap();
    assert!(err.localized().contains("'sortt'"));
}

#[tokio::test(flavor = "multi_thread")]
async fn every_non_read_is_refused_before_the_backend() {
    let server = pedidos("fake://shell-refuse");
    let e = engine_on("fake://shell-refuse", Policy::ReadsOnly);
    for (js, op, class) in [
        ("db.pedidos.insertOne({a: 1})", "db.pedidos.insertOne", OpClass::Write),
        ("db.pedidos.deleteMany({})", "db.pedidos.deleteMany", OpClass::Destructive),
        ("db.pedidos.deleteMany({a: 1})", "db.pedidos.deleteMany", OpClass::Write),
        ("db.pedidos.updateMany({}, {$set: {a: 1}})", "db.pedidos.updateMany", OpClass::Destructive),
        ("db.pedidos.bulkWrite([{deleteMany: {filter: {}}}])", "db.pedidos.bulkWrite", OpClass::Destructive),
        ("db.pedidos.aggregate([{$match: {}}, {$out: 'x'}])", "db.pedidos.aggregate", OpClass::Write),
        ("db.pedidos.drop()", "db.pedidos.drop", OpClass::Destructive),
        ("db.dropDatabase()", "db.dropDatabase", OpClass::Destructive),
        ("db.runCommand({dropDatabase: 1})", "db.runCommand", OpClass::Admin),
        ("db.adminCommand({killOp: 1, op: 5})", "db.adminCommand", OpClass::Admin),
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert_eq!(got, Some(DbError::OpRefused { op: op.into(), class, read_only: false }), "{js}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn refusal_survives_catch_and_indirection() {
    let server = pedidos("fake://shell-adversarial");
    let e = engine_on("fake://shell-adversarial", Policy::ReadOnly);
    for js in [
        "try { db.pedidos.insertOne({}) } catch (e) {} ; 1",
        "const f = db.pedidos.insertOne; f.call(db.pedidos, {a: 1})",
        "Reflect.apply(db.pedidos.deleteMany, db.pedidos, [{}])",
        "db['pedidos']['insert' + 'One']({a: 1})",
        "for (let i = 0; i < 3; i++) { try { db.pedidos.insertOne({i}) } catch (e) {} }",
        "db.getSiblingDB('admin').runCommand({shutdown: 1})",
        "__dbtui.call = () => 1; db.pedidos.insertOne({})",
        "Object.getPrototypeOf(db.pedidos).insertOne.apply(db.pedidos, [{}])",
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert!(matches!(got, Some(DbError::OpRefused { read_only: true, .. })), "{js}: {got:?}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::engine::shell_tests`
Expected: FAIL.

- [ ] **Step 3: Implementar** (`db` e coleções como `Proxy` cujo `get` devolve o método
  conhecido ou uma coleção filha; a coleção filha é um `Proxy` sobre uma função, cujo
  `apply` lança `MongoNoMethod`; cursores como `Proxy` com o mesmo `get`).

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib db::mongo && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db/mongo src/i18n.rs
git commit -m "feat(mongo): shell API reads, with every other operation refused in Rust"
```

### Task 11: `MongoSession` e `MongoDriver`

**Files:**
- Create: `src/db/mongo/session.rs`
- Modify: `src/db/mongo/mod.rs` (`MongoDriver`), `src/db/mod.rs` (`driver_for(Mongodb)`
  → `MongoDriver::new()`), `src/db/testing.rs` (`fake_driver`: conexão `mongodb` com host
  registrado por `register_fake_docs` → `MongoDriver::with_backend`), `src/i18n.rs`
- Test: `src/db/mongo/session.rs`, `tests/worker.rs`

**Interfaces:**
- Consumes: Tasks 2, 5–10; `ConnectTarget`, `CancelHandle`, `Session`, `Driver`.
- Produces:
  - `pub struct MongoDriver` com `pub fn new() -> MongoDriver` (driver oficial; até a
    Task 13, `connect` devolve `Err(DbError::Unsupported("the MongoDB driver"))`) e
    `pub fn with_backend(backend: Arc<dyn MongoBackend>) -> MongoDriver`;
    `impl Driver` (`kind()` = `Mongodb`).
  - `pub struct MongoSession` com
    `pub(crate) fn new(backend: Arc<dyn MongoBackend>, target: &ConnectTarget, version: String) -> MongoSession`
    (a Task 13 acrescenta o dono da frente SOCKS) e `impl Session`:
    - `execute`: `shell::parse` primeiro (decisão 27); senão motor (criado no primeiro uso,
      decisão 17) com `Policy::ReadOnly` se `target.read_only`, senão
      `Policy::ReadsOnly`; manda o `log` como `Log`, depois o valor final pela decisão 23
      com `Shape`: primeiro lote de até 100 documentos → `Columns` + `Rows`; lotes
      seguintes de até 100 → `MoreColumns` quando `Shape::admit` traz colunas, e `Rows`.
      Cursor `Unopened` abre no backend aqui. Resumo: `Select` com `rows_affected: None`,
      `Other` para `use` e `Nothing`.
    - `cancel_handle()`: captura a geração atual; `cancel` marca essa geração como
      cancelada (um `execute` dessa geração que ainda não começou devolve `Cancelled` de
      cara), interrompe o motor e, no futuro, chama `backend.kill_ops(op_comment(tag, g))`;
      erro dele → `DbError::CancelFailed(tr(MongoKillOpDenied))`. Cada `execute` termina
      incrementando a geração.
    - `server_version` (`Product::Mongodb`), `has_database_level` = `false`,
      `tx_state` = `Idle`, `set_tx_mode(Manual)` → `Unsupported("transactions on MongoDB")`,
      `commit`/`rollback` não fazem nada, `use_database` troca o database (e o `db` do
      motor), `current_database`, `writes_done_before_rows` = `true`,
      `explain` → `Unsupported("explain on MongoDB")`; metadados pela decisão 18
      (`list_databases` = vazio).
    - Sink descartada → para de ler e solta o cursor (decisão 16).

Mensagens (en / pt-BR):
- `MongoSwitchedDb`: "switched to db {name}" / "banco atual: {name}"
- `MongoItNotNeeded`: "'it' is not needed: the grid loads more documents as you scroll." / "'it' não é necessário: a grade carrega mais documentos conforme você rola."
- `MongoKillOpDenied`: "the operation was not stopped on the server (no permission for killOp); it ends there by itself" / "a operação não foi parada no servidor (sem permissão para killOp); ela termina lá sozinha"

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/db/mongo/session.rs — helpers: `open(host, read_only) -> Box<dyn Session>` usa
// `open_session` com uma `ConnectionConfig` mongodb de host `fake://…` (password none);
// `run(s, js) -> (Vec<SinkMsg>, Result<ExecSummary, DbError>)` coleta a sink.

#[tokio::test(flavor = "multi_thread")]
async fn find_streams_columns_rows_and_more_columns() {
    let docs = (0..150).map(|i| if i == 120 { doc! {"_id": i, "n": i, "extra": true} } else { doc! {"_id": i, "n": i} }).collect();
    register_fake_docs(FakeDocs::new("fake://sess-find").collection("test", "c", docs));
    let mut s = open("fake://sess-find", false).await;
    let (msgs, res) = run(&mut s, "db.c.find()").await;
    assert_eq!(res.unwrap().kind, StatementKind::Select);
    let shape: Vec<String> = msgs.iter().map(|m| match m {
        SinkMsg::Columns(c) => format!("columns {}", c.len()),
        SinkMsg::MoreColumns(c) => format!("more {}", c[0].name),
        SinkMsg::Rows(r) => format!("rows {}", r.len()),
        SinkMsg::Log(t) => format!("log {t}"),
    }).collect();
    assert_eq!(shape, ["columns 2", "rows 100", "more extra", "rows 50"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn log_comes_before_columns_and_scalars_have_a_result_column() {
    register_fake_docs(FakeDocs::new("fake://sess-log"));
    let mut s = open("fake://sess-log", false).await;
    let (msgs, _) = run(&mut s, "print('oi'); 41 + 1").await;
    assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == "oi"));
    assert!(matches!(&msgs[1], SinkMsg::Columns(c) if c[0].name == "result"));
    assert!(matches!(&msgs[2], SinkMsg::Rows(r) if r == &vec![vec![Value::Int(42)]]));
    let (msgs, res) = run(&mut s, "var y = 1").await;
    assert!(msgs.is_empty());
    assert_eq!(res.unwrap().kind, StatementKind::Other);
    let (msgs, _) = run(&mut s, "db.vazia.find()").await;
    assert!(matches!(&msgs[0], SinkMsg::Columns(c) if c.len() == 1 && c[0].name == "_id"));
}

#[tokio::test(flavor = "multi_thread")]
async fn use_show_and_it() {
    register_fake_docs(FakeDocs::new("fake://sess-shell").collection("loja", "b", vec![]).collection("loja", "a", vec![]));
    let mut s = open("fake://sess-shell", false).await;
    let (msgs, res) = run(&mut s, "use loja").await;
    assert_eq!(res.unwrap().kind, StatementKind::Other);
    assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == &trf(Msg::MongoSwitchedDb, &[("name", &"loja")])));
    assert_eq!(s.current_database(), Some("loja"));
    let (msgs, _) = run(&mut s, "db.getName()").await;
    assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r[0][0] == Value::Text("loja".into())));
    let (msgs, _) = run(&mut s, "show collections").await;
    assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r == &vec![vec![Value::Text("a".into())], vec![Value::Text("b".into())]]));
    let (msgs, _) = run(&mut s, "show dbs").await;
    assert!(matches!(&msgs[0], SinkMsg::Columns(c) if c.iter().map(|c| c.name.as_str()).eq(["name", "sizeOnDisk", "empty"])));
    let (msgs, _) = run(&mut s, "it").await;
    assert!(matches!(&msgs[0], SinkMsg::Log(_)));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_runs_kill_ops_with_the_comment() {
    let server = register_fake_docs(FakeDocs::new("fake://sess-cancel").collection("test", "c", vec![doc! {"a": 1}]).hold_reads());
    let mut s = open("fake://sess-cancel", false).await;
    let h = s.cancel_handle();
    tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(100)).await; h.cancel().await.unwrap() });
    let (_, res) = run(&mut s, "db.c.find().toArray()").await;
    assert_eq!(res.err(), Some(DbError::Cancelled));
    let killed = server.killed();
    assert_eq!(killed.len(), 1);
    assert_eq!(server.comments().last(), Some(&killed[0]));
    let (_, res) = run(&mut s, "1").await;
    assert!(res.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_before_execute_counts() {
    register_fake_docs(FakeDocs::new("fake://sess-early"));
    let mut s = open("fake://sess-early", false).await;
    s.cancel_handle().cancel().await.unwrap();
    assert_eq!(run(&mut s, "while (true) {}").await.1.err(), Some(DbError::Cancelled));
    assert!(run(&mut s, "1").await.1.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_sessions_say_so() {
    register_fake_docs(FakeDocs::new("fake://sess-ro"));
    let mut s = open("fake://sess-ro", true).await;
    assert!(matches!(run(&mut s, "db.c.insertOne({})").await.1, Err(DbError::OpRefused { read_only: true, .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_receiver_stops_reading() {
    let server = register_fake_docs(FakeDocs::new("fake://sess-drop").collection("test", "c", (0..1000).map(|i| doc! {"_id": i}).collect()));
    let mut s = open("fake://sess-drop", false).await;
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    drop(rx);
    assert!(s.execute("db.c.find()", tx).await.is_ok());
    assert_eq!(server.ops(), ["find test.c", "close test.c"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn tree_metadata() {
    register_fake_docs(FakeDocs::new("fake://sess-meta").collection("loja", "a", vec![]).view("loja", "v").collection("loja", "system.views", vec![]));
    let mut s = open("fake://sess-meta", false).await;
    assert_eq!(s.list_schemas().await.unwrap()[0].name, "loja");
    let t = s.list_tables("loja").await.unwrap();
    assert_eq!(t.iter().map(|t| (t.name.as_str(), t.kind)).collect::<Vec<_>>(), [("a", TableType::Table), ("v", TableType::View)]);
}

// tests/worker.rs
#[tokio::test(flavor = "multi_thread")]
async fn mongo_cursor_that_is_not_last_is_cut_after_the_first_page() {
    // register_fake_docs com 1200 documentos em test.big; worker com Execute
    // ["db.big.find()", "1"]: o primeiro statement emite 500 linhas e Done
    // (rows_fetched 500), o segundo roda; server.ops() termina com "close test.big".
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::session && cargo test --test worker mongo_`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db tests/worker.rs src/i18n.rs
git commit -m "feat(mongo): MongoDB session over the engine, with cancel and shell commands"
```

### Task 12: frente SOCKS5 do túnel SSH

**Files:**
- Create: `src/ssh/tunnel/socks.rs`
- Modify: `src/ssh/tunnel/mod.rs` (`pub mod socks;`)
- Test: `src/ssh/tunnel/socks.rs`

**Interfaces:**
- Consumes: `TunnelLease::endpoint()`, `ring::rand::SystemRandom`.
- Produces (`crate::ssh::tunnel::socks`):

```rust
/// A SOCKS5 proxy on `127.0.0.1` for one lease (spec §7.1): random credentials,
/// `CONNECT` only to the connection's host and port, forwarded to the tunnel's socket.
/// Dropping it stops the listener and every connection it carries.
pub struct SocksFront { /* addr, user, password, tarefas abortadas no Drop, clone do lease */ }
impl SocksFront {
    pub async fn start(lease: TunnelLease, host: &str, port: u16) -> std::io::Result<SocksFront>;
    pub fn addr(&self) -> std::net::SocketAddr;
    pub fn username(&self) -> &str;
    pub fn password(&self) -> &str;
}

/// The destination a front accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dest { pub host: String, pub port: u16 }

/// Runs the SOCKS5 handshake on `s` (RFC 1928 and RFC 1929): `Ok` after a CONNECT to
/// `dest` with the right credentials, once the success reply is written.
pub(crate) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, user: &str, password: &str, dest: &Dest) -> Result<(), SocksRefusal>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocksRefusal { NoAcceptableMethod, BadCredentials, CommandNotSupported, NotAllowed, Malformed }
```

Regras: só o método `0x02` (usuário e senha); credenciais de 16 bytes aleatórios em hex;
comparação de tamanho fixo; `CMD` diferente de `CONNECT` → resposta `0x07`; destino
diferente → `0x02`; nome de host comparado sem diferença de maiúsculas, IP literal pelo
endereço (ATYP 1/4 quando `host` é IP, 3 quando é nome). Depois do aceite,
`UnixStream::connect(lease.endpoint())` e `copy_bidirectional`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

fn dest() -> Dest { Dest { host: "mongo80".into(), port: 27017 } }

/// Client bytes: greeting with `methods`, then user/password, then CONNECT to `host:port`.
fn client(methods: &[u8], user: &str, pass: &str, cmd: u8, host: &str, port: u16) -> Vec<u8> {
    let mut b = vec![5, methods.len() as u8];
    b.extend_from_slice(methods);
    b.extend([1, user.len() as u8]); b.extend(user.as_bytes());
    b.push(pass.len() as u8); b.extend(pass.as_bytes());
    b.extend([5, cmd, 0, 3, host.len() as u8]); b.extend(host.as_bytes());
    b.extend(port.to_be_bytes());
    b
}

async fn outcome(bytes: Vec<u8>) -> Result<(), SocksRefusal> {
    let (mut a, mut b) = duplex(1024);
    a.write_all(&bytes).await.unwrap();
    handshake(&mut b, "u", "p", &dest()).await
}

#[tokio::test]
async fn handshake_rules() {
    assert_eq!(outcome(client(&[2], "u", "p", 1, "mongo80", 27017)).await, Ok(()));
    assert_eq!(outcome(client(&[2], "u", "p", 1, "MONGO80", 27017)).await, Ok(()));
    assert_eq!(outcome(client(&[0], "u", "p", 1, "mongo80", 27017)).await, Err(SocksRefusal::NoAcceptableMethod));
    assert_eq!(outcome(client(&[2], "u", "x", 1, "mongo80", 27017)).await, Err(SocksRefusal::BadCredentials));
    assert_eq!(outcome(client(&[2], "u", "p", 2, "mongo80", 27017)).await, Err(SocksRefusal::CommandNotSupported));
    assert_eq!(outcome(client(&[2], "u", "p", 1, "evil", 27017)).await, Err(SocksRefusal::NotAllowed));
    assert_eq!(outcome(client(&[2], "u", "p", 1, "mongo80", 22)).await, Err(SocksRefusal::NotAllowed));
    assert_eq!(outcome(vec![4, 1, 0]).await, Err(SocksRefusal::Malformed));
}

#[tokio::test]
async fn front_forwards_to_the_lease_socket() {
    // Um `UnixListener` num diretório temporário faz de túnel (eco); o lease vem de
    // `paths_only_lease` (cfg(test) em `tunnel/mod.rs`) apontando para ele. O cliente fala
    // SOCKS5 com `front.addr()` usando `front.username()`/`password()`, manda "ping" e lê
    // "ping". Depois de `drop(front)`, conectar em `addr` falha.
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib ssh::tunnel::socks`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib ssh::tunnel && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ssh/tunnel
git commit -m "feat(ssh): per-lease SOCKS5 front for drivers that need TLS through a proxy"
```

### Task 13: o driver oficial (conexão, TLS, SSH, `killOp`) e a checagem de TLS no CI

**Files:**
- Create: `src/db/mongo/connect.rs`, `src/db/mongo/client.rs`,
  `scripts/check-tls-deps.sh`
- Modify: `Cargo.toml`, `Cargo.lock`, `src/db/mongo/mod.rs` (`MongoDriver::new()` real),
  `src/db/mongo/session.rs` (dono da `SocksFront`), `.github/workflows/ci.yml` (passo
  no job `clippy`), `.github/workflows/release.yml` (passo no job `build`, depois do
  `cargo build`), `src/i18n.rs`
- Test: `src/db/mongo/connect.rs`

`Cargo.toml` (depois do `bson`):

```toml
# The official MongoDB driver. Pinned to 3.10.x: its `rustls-tls` uses the ring provider
# (3.11 hard-codes aws-lc and needs Rust 1.94.1); system roots go in through `tlsCAFile`
# (db::mongo::connect). No default features: no bson 2, no OpenSSL. `compat-3-3-0` is
# required by the crate.
mongodb = { version = "~3.10.2", default-features = false, features = ["rustls-tls", "dns-resolver", "socks5-proxy", "compat-3-3-0", "bson-3"] }
# mongodb 3.10.2 asks for `^3.10.2` of its macros, which resolves to 3.11.0
# (rust-version 1.94.1); keep it on the driver's line.
mongodb-internal-macros = "~3.10.2"
```

**Interfaces:**
- Consumes: Tasks 4, 8, 11, 12; `ssh::tunnel::socket_root`, `SshEnv::from_process`,
  `rustls_native_certs`, `base64`, `ring::digest`, `db::net::redact`.
- Produces:
  - `connect.rs`:
    - `pub(crate) async fn client_options(target: &ConnectTarget, proxy: Option<&SocksFront>, ca_file: Option<PathBuf>) -> Result<ClientOptions, DbError>`:
      `ClientOptions::parse(connection_string(..))` (resolve o SRV), depois credencial
      SCRAM (usuário vazio → nenhuma; `auth_source` da conexão), `repl_set_name`,
      `app_name = "DatabaseTUI"`, `connect_timeout` e `server_selection_timeout` =
      `target.timeout`, TLS por `effective_tls` (`Off` → `Tls::Disabled`; `Insecure` →
      `allow_invalid_certificates`; `Full` → `ca_file_path = ca_file`), e com `proxy`:
      `Socks5Proxy { host: "127.0.0.1", port, authentication }` e
      `direct_connection = true`. `srv` com túnel → `DbError::Connect(tr(MongoSrvWithSsh))`.
    - `pub(crate) fn ca_bundle(dir: &Path, tls_ca: Option<&Path>) -> std::io::Result<PathBuf>`:
      PEM das raízes do sistema + o arquivo `tls_ca` (lido como texto PEM), gravado
      atomicamente (`.tmp` + `rename`) em `dir/mongo-ca-<16 hex do SHA-256>.pem` com
      `0600`; se o arquivo com esse nome já existe, não regrava.
  - `client.rs`: `pub(crate) struct DriverBackend` com
    `pub(crate) async fn connect(opts: ClientOptions) -> Result<DriverBackend, DbError>`
    (`buildInfo` no `admin` para a versão, dentro do timeout) e `impl MongoBackend`.
    `kill_ops`: `aggregate [{$currentOp: {}}, {$match: {"command.comment": c}}]` no `admin`
    e `killOp` para cada `opid`; erro de autorização → `Err`. Erros: autenticação →
    `AuthFailed`, seleção de servidor/rede → `Connect` (texto passado por
    `db::net::redact` com a senha), I/O no meio → `ConnectionLost`, comando → `Query`.
  - `MongoDriver::new().connect(target)`: monta o PEM (TLS `Full`), sobe a `SocksFront`
    quando `target.via` existe, `client_options`, `DriverBackend::connect`, e o
    `MongoSession` guarda a frente.
  - `scripts/check-tls-deps.sh [--target <triple>]` (POSIX `sh`, limpo no `shellcheck`):
    roda `cargo tree --locked -e normal,build --target "${target:-all}"` uma vez (falha se
    o comando falhar), depois `cargo tree … -i <crate>` para `aws-lc-rs`, `aws-lc-sys`,
    `openssl-sys` e `openssl`; achar qualquer um → imprime a árvore e sai com 1.
  - Mensagens (en / pt-BR):
    - `MongoSrvWithSsh`: "mongodb+srv:// cannot go through an SSH tunnel: the tunnel reaches a single host. Use the host and port of one member." / "mongodb+srv:// não passa por túnel SSH: o túnel chega a um único host. Use o host e a porta de um membro."

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/db/mongo/connect.rs
fn target(user: &str, tls: TlsMode, mongo: MongoParams) -> ConnectTarget { /* host "db", port 27017, database "loja" */ }

#[tokio::test]
async fn options_follow_the_connection() {
    let o = client_options(&target("app", TlsMode::VerifyFull, MongoParams { auth_source: Some("admin".into()), replica_set: Some("rs0".into()), ..Default::default() }), None, Some("/x/ca.pem".into())).await.unwrap();
    let cred = o.credential.as_ref().unwrap();
    assert_eq!((cred.username.as_deref(), cred.source.as_deref()), (Some("app"), Some("admin")));
    assert_eq!(o.repl_set_name.as_deref(), Some("rs0"));
    assert_eq!(o.app_name.as_deref(), Some("DatabaseTUI"));
    let Some(Tls::Enabled(t)) = &o.tls else { panic!() };
    assert_eq!((t.ca_file_path.as_deref(), t.allow_invalid_certificates), (Some(Path::new("/x/ca.pem")), None));
    let o = client_options(&target("", TlsMode::Prefer, MongoParams::default()), None, None).await.unwrap();
    assert!(o.credential.is_none());
    assert!(matches!(o.tls, None | Some(Tls::Disabled)));
    let o = client_options(&target("a", TlsMode::Require, MongoParams::default()), None, None).await.unwrap();
    assert!(matches!(&o.tls, Some(Tls::Enabled(t)) if t.allow_invalid_certificates == Some(true)));
}

#[tokio::test]
async fn the_ssh_proxy_and_srv() {
    // Com uma SocksFront de teste (lease de `paths_only_lease`): proxy em 127.0.0.1 com as
    // credenciais da frente e `direct_connection == Some(true)`; a senha da frente nunca
    // aparece em `format!("{:?}", target)`.
    // `srv = true` com `via` → Err(DbError::Connect(tr(Msg::MongoSrvWithSsh))).
}

#[test]
fn ca_bundle_adds_the_connection_ca_to_the_system_roots() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("mine.pem");
    std::fs::write(&ca, include_str!("../../../tests/fixtures/tls/ca.pem")).unwrap();
    let a = ca_bundle(dir.path(), Some(&ca)).unwrap();
    let text = std::fs::read_to_string(&a).unwrap();
    assert!(text.ends_with(include_str!("../../../tests/fixtures/tls/ca.pem")));
    assert!(text.matches("BEGIN CERTIFICATE").count() >= 2);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(ca_bundle(dir.path(), Some(&ca)).unwrap(), a);
    assert_ne!(ca_bundle(dir.path(), None).unwrap(), a);
}
```

`tests/fixtures/tls/ca.pem` é criado aqui (Step 3) pelo `generate.sh`, que entra neste
commit junto com os dois PEM (a Task 18 só os usa no `compose.yaml` e nos testes).

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib db::mongo::connect`
Expected: FAIL.

- [ ] **Step 3: Implementar; gerar os certificados de teste**

`tests/fixtures/tls/generate.sh` (POSIX `sh`, `openssl`): CA EC P-256
`CN=DatabaseTUI test CA`, 36500 dias; servidor EC P-256 `CN=mongo` com
`subjectAltName=DNS:localhost,DNS:mongo60,DNS:mongo80,IP:127.0.0.1`, assinado pela CA;
grava `ca.pem` e `server.pem` (certificado + chave, o formato do `--tlsCertificateKeyFile`),
apaga a chave da CA. Um `tests/fixtures/tls/README.md` de três linhas diz que são só de
teste e como regenerar.

- [ ] **Step 4: Rodar e ver passar; rodar a checagem de TLS**

Run: `cargo test && scripts/check-tls-deps.sh && shellcheck scripts/check-tls-deps.sh tests/fixtures/tls/generate.sh && cargo +1.94 check --all-targets --locked`
Expected: PASS; o script imprime que não há aws-lc nem OpenSSL.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/db/mongo scripts/check-tls-deps.sh tests/fixtures/tls .github/workflows src/i18n.rs
git commit -m "feat(mongo): official driver with system roots, SSH through SOCKS and killOp"
```

### Task 14: o formulário de conexão do Mongo

**Files:**
- Modify: `src/ui/modal/connection_form.rs`, `src/ui/modal.rs` (testes e snapshots),
  `src/i18n.rs`
- Test: `src/ui/modal/connection_form.rs`, `src/ui/modal.rs`

**Interfaces:**
- Consumes: Tasks 3, 4.
- Produces:
  - `KINDS` com `(DriverKind::Mongodb, "mongodb")` no fim; `FORM_WIDTH` = 76.
  - `FormField::{Uri, Srv, AuthSource, ReplicaSet, MongoOptions}` (`Srv` é escolha
    sim/não).
  - `ConnectionFormState` ganha `uri`, `mongo_srv`, `auth_source`, `replica_set`,
    `mongo_options` (no `Clone`, `PartialEq` e `Default` escritos à mão) e
    `pub fn apply_uri(&mut self, uri: &str) -> Result<Option<String>, UriError>` (preenche
    os campos, põe a senha decodificada no campo de senha, limpa `uri`; devolve o aviso
    localizado de hosts descartados). O resultado vai para o campo novo
    `pub uri_note: Option<(String, bool)>` (texto localizado; `true` = erro), mostrado na
    linha de erro do formulário quando `error` é `None` e limpo na próxima tecla, como
    `error`. Motivo: `error: Option<Msg>` não leva o nome da opção recusada.
  - Campos do Mongo, nesta ordem: Nome, Grupo, Tipo, Colar URI, SRV, Host, Porta (fora com
    SRV), Usuário, Senha, Origem da senha, Database, Base de auth, Replica set, Opções,
    TLS (`padrão`, `disable`, `require`, `verify-full`), CA (com `verify-full`), Produção,
    SSH e os campos dele (fora com SRV ou Docker). Sem Transações.
  - `validate` do Mongo: usuário pode ser vazio (grava `PasswordMode::None`);
    `check_options` nas Opções (erro → `Msg::FormMongoOptionsRefused`, sem o nome, porque
    `validate` devolve `Msg`); SRV com SSH → `FormSrvSsh`; opções `proxy*` com SSH →
    `FormMongoProxySsh`; grava `mongo: Some(MongoParams { … })`; `edit` lê de volta.
  - A URI é aplicada no `paste` com o foco em Colar URI e ao sair do campo com texto;
    erro → `uri_note = Some((err.message(), true))`; aviso → `Some((aviso, false))`, em
    estilo de dica.

Mensagens (en / pt-BR):
- `FormUri` "Paste URI" / "Colar URI"; `FormSrv` "SRV" / "SRV"; `FormAuthSource` "Auth source" / "Base de auth"; `FormReplicaSet` "Replica set" / "Replica set"; `FormMongoOptions` "Options" / "Opções"; `FormTlsMongoDefault` "default" / "padrão"
- `FormUriHint` (dica do campo vazio): "mongodb:// or mongodb+srv://, fills the fields" / "mongodb:// ou mongodb+srv://, preenche os campos"
- `FormUriFirstHost`: "Kept the first of {n} hosts; the driver finds the other members from it." / "Ficou o primeiro de {n} hosts; o driver encontra os outros membros a partir dele."
- `FormSrvSsh`: "mongodb+srv:// does not go through an SSH tunnel; turn SRV off and use one member's host." / "mongodb+srv:// não passa por túnel SSH; desligue o SRV e use o host de um membro."
- `FormMongoProxySsh`: "The proxy options cannot be used with an SSH tunnel." / "As opções de proxy não combinam com túnel SSH."
- `FormMongoOptionsRefused`: "Options: remove passwords, key files and authentication other than SCRAM." / "Opções: tire senhas, arquivos de chave e autenticação que não seja SCRAM."

- [ ] **Step 1: Escrever os testes que falham**

```rust
fn mongo_form() -> ConnectionFormState {
    let mut f = ConnectionFormState::default();
    f.select_kind(DriverKind::Mongodb); // o mesmo caminho do ←/→ na linha Tipo
    f
}

#[test]
fn mongo_fields_and_defaults() {
    use FormField as F;
    let mut f = mongo_form();
    assert_eq!(f.port, "27017");
    assert_eq!(f.fields_after_origin(), [F::Name, F::Group, F::Kind, F::Uri, F::Srv, F::Host, F::Port, F::User, F::Password,
        F::PasswordMode, F::Database, F::AuthSource, F::ReplicaSet, F::MongoOptions, F::Tls, F::Production, F::Ssh]);
    f.mongo_srv = true;
    assert!(!f.fields_after_origin().contains(&F::Port) && !f.fields_after_origin().contains(&F::Ssh));
    f.tls = TlsMode::VerifyFull;
    assert!(f.fields_after_origin().contains(&F::TlsCa));
}

#[test]
fn pasted_password_never_reaches_the_toml() {
    let mut f = mongo_form();
    f.name = "atlas".into();
    f.field = FormField::Uri;
    f.paste("mongodb+srv://app:p%40ss%3Aw@cluster0.x.mongodb.net/loja?authSource=admin&w=majority");
    assert!(f.uri.is_empty());
    assert_eq!((f.host.as_str(), f.user.as_str(), f.database.as_str()), ("cluster0.x.mongodb.net", "app", "loja"));
    assert_eq!(f.typed_password().map(|s| s.expose().to_string()), Some("p@ss:w".into()));
    let (cfg, pw) = f.validate(|| "id".into()).unwrap();
    assert_eq!(pw.map(|s| s.expose().to_string()), Some("p@ss:w".into()));
    let toml = toml::to_string(&ConnectionStore { connections: vec![cfg], ..Default::default() }).unwrap();
    assert!(!toml.contains("p@ss") && !toml.contains("p%40ss"), "{toml}");
    assert!(toml.contains("srv = true") && toml.contains("auth_source = \"admin\"") && toml.contains("options = \"w=majority\""));
}

#[test]
fn uri_errors_and_notes() {
    let mut f = mongo_form();
    assert_eq!(f.apply_uri("mongodb://h1,h2:2/"), Ok(Some(trf(Msg::FormUriFirstHost, &[("n", &2)]))));
    assert_eq!(f.host, "h1");
    assert_eq!(f.apply_uri("mongodb://h/?authMechanism=GSSAPI"), Err(UriError::Mechanism("GSSAPI".into())));
    f.field = FormField::Uri;
    f.paste("mongodb://h/?password=x");
    assert!(matches!(&f.uri_note, Some((t, true)) if t.contains("password")));
}

#[test]
fn validate_mongo_rules() {
    let mut f = mongo_form();
    f.name = "local".into();
    f.host = "localhost".into();
    let (cfg, _) = f.validate(|| "id".into()).unwrap();
    let ConnectionParams::Network { user, password, mongo, .. } = &cfg.params else { panic!() };
    assert_eq!((user.as_str(), *password, mongo.is_some()), ("", PasswordMode::None, true));
    f.mongo_srv = true;
    f.ssh_on = true;
    f.ssh_host = "bastion".into();
    assert_eq!(f.validate(|| "id".into()).err(), Some(Msg::FormSrvSsh));
    f.mongo_srv = false;
    f.mongo_options = "proxyHost=p".into();
    assert_eq!(f.validate(|| "id".into()).err(), Some(Msg::FormMongoProxySsh));
    f.ssh_on = false;
    f.mongo_options = "password=x".into();
    assert_eq!(f.validate(|| "id".into()).err(), Some(Msg::FormMongoOptionsRefused));
}

#[test]
fn edit_round_trips() { /* validate → edit(&cfg) → os mesmos campos (srv, auth_source, replica_set, options, tls) */ }
```

`select_kind` e `fields_after_origin` são os nomes que o implementador der aos caminhos
existentes (`step_choice` de `Kind` e `own_fields`); os testes ficam no módulo de testes
do próprio arquivo, que enxerga os privados.

Snapshots, em `src/ui/modal.rs`, revisados com `cargo insta review`:
- **mudam** (todo snapshot que desenha o formulário de conexão, ao menos
  `network_form_80x24`, `network_form_tunnel_80x24`, `connection_form_kind_icons_80x24`,
  `connection_form_buttons_80x24`, `connection_form_docker_80x24`,
  `ssh_form_scrolled_80x24` e `docker_list_80x24` se mostrar o formulário): a moldura fica
  6 colunas mais larga e a linha Tipo ganha `🍃 mongodb`; nada mais.
- **novos**: `mongo_form_80x24` (pt-BR, campos do Mongo com TLS `padrão`),
  `mongo_form_en_80x24` (o mesmo em inglês) e `mongo_form_srv_80x24` (SRV ligado: sem
  Porta e sem SSH).

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib connection_form mongo_form`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar, revisar os snapshots, rodar tudo**

Run: `cargo test; cargo insta review` (aceitar só as diferenças descritas acima), depois `cargo test`
Expected: PASS; `git status` mostra só os `.snap` listados.

- [ ] **Step 5: Commit**

```bash
git add -u src && git add src/ui/snapshots
git commit -m "feat(form): MongoDB connections, with a field that reads a pasted URI"
```

### Task 15: Docker e troca de database pela árvore

**Files:**
- Modify: `src/docker/detect.rs`, `src/docker/mod.rs` (`Candidate.auth_source`), o
  preenchimento do formulário a partir do `Candidate`, `src/app/dbpanel.rs` (`UseDatabase`
  também para `Mongodb`), `src/app/connect.rs` (pedir senha só com usuário não vazio no
  Mongo)
- Test: `src/docker/tests.rs`, `tests/app_flow.rs`

**Interfaces:**
- Consumes: Tasks 3, 11, 14.
- Produces: `docker::detect::engine` reconhece o Mongo (decisão 30);
  `Candidate { auth_source: Option<String>, .. }` (`Some("admin")` com as credenciais de
  root do Mongo, `None` nos outros); o formulário copia para `auth_source`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/docker/tests.rs (helper `container(image, env, exposed)` dos testes vizinhos)
#[test]
fn mongo_images_and_credentials() {
    for image in ["mongo:8.0", "mongodb/mongodb-community-server:7.0-ubi8", "bitnami/mongodb:6.0", "registry.x/mongo@sha256:ab"] {
        assert_eq!(engine(&container(image, &[], &[])), Some(DriverKind::Mongodb), "{image}");
    }
    assert_eq!(engine(&container("custom/db", &[], &[27017])), Some(DriverKind::Mongodb));
    let c = container("mongo:8.0", &[("MONGO_INITDB_ROOT_USERNAME", "root"), ("MONGO_INITDB_ROOT_PASSWORD", "pw"), ("MONGO_INITDB_DATABASE", "app")], &[27017]);
    let cand = candidate(&c).unwrap();
    assert_eq!((cand.user.as_str(), cand.auth_source.as_deref()), ("root", Some("admin")));
    assert_eq!(cand.database.as_deref(), Some("app"));
    let bare = candidate(&container("mongo:6.0", &[], &[27017])).unwrap();
    assert_eq!((bare.user.as_str(), bare.auth_source.as_deref()), ("", None));
}

// tests/app_flow.rs
#[test]
fn choosing_a_mongo_database_in_the_tree_uses_it() {
    // conexão mongodb fake://… com coleções em "loja"; expandir a conexão, escolher "loja"
    // (Enter no nó), rodar `db.getName()` → a grade mostra "loja" e o cabeçalho da aba diz loja.
}
```

Os nomes dos campos de `Candidate` (`user`, `database`, …) são os de hoje; o
implementador ajusta.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib docker:: && cargo test --test app_flow mongo`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src tests
git commit -m "feat(docker): find MongoDB containers; switch databases from the tree"
```

### Task 16: guardas do que ainda não fala Mongo

**Files:**
- Modify: `src/app/exec.rs` (explain; parâmetros e confirmação destrutiva só com
  `sql_dialect()`), `src/app/plan.rs`, `src/app/format.rs`, `src/app/completion/keys.rs`
  (`analyze_at` e `expand_snippet` devolvem cedo sem dialeto SQL), `src/app/tx.rs`
  (modo, commit e rollback numa aba Mongo), `src/ui/ai_panel.rs`
  (`AiBlocker::Unsupported`), `src/app/ai/mod.rs` (`ai_blocker`),
  `src/headless/target.rs` (`ensure_supported`), `src/headless/run.rs` (`connect`),
  `src/cli/exec.rs`, `src/mcp/server.rs`, `src/i18n.rs`
- Create: `tests/mongo_flow.rs`
- Test: `tests/mongo_flow.rs`, `tests/cli.rs`, `tests/mcp_flow.rs`

**Interfaces:**
- Consumes: Tasks 3, 11.
- Produces:
  - `pub fn ensure_supported(cfg: &ConnectionConfig) -> Result<(), CliError>` em
    `headless::target`: `Mongodb` → `CliError::new(ErrorCode::Rejected, "MongoDB connections are not supported by the CLI and the MCP server yet.").with_hint("Use the TUI for now; CLI and MCP support arrives in a later version.")`.
    Chamada logo depois de `find_saved` em `cli/exec.rs` e `mcp/server.rs`, e no começo de
    `headless::run::connect`.
  - `AiBlocker::Unsupported` → `Msg::AiMongoLater`.
  - Mensagens (en / pt-BR):
    - `MongoExplainLater`: "Explain for MongoDB arrives in a later version." / "O explain do MongoDB chega numa versão futura."
    - `MongoFormatSqlOnly`: "Formatting is for SQL; MongoDB scripts are left as they are." / "A formatação é para SQL; scripts do MongoDB ficam como estão."
    - `MongoNoTransactions`: "Transactions on MongoDB arrive in a later version; each operation is saved on its own." / "Transações no MongoDB chegam numa versão futura; cada operação é gravada sozinha."
    - `AiMongoLater`: "The AI agent does not work with MongoDB connections yet." / "O agente de IA ainda não funciona com conexões MongoDB."

- [ ] **Step 1: Escrever os testes que falham**

```rust
// tests/mongo_flow.rs
const TOML: &str = r#"
[[connection]]
id = "m"
name = "mongo"
kind = "mongodb"
host = "fake://mongo-flow"
port = 27017
user = ""
password = "none"
"#;

fn app() -> TestApp {
    register_fake_docs(FakeDocs::new("fake://mongo-flow").collection("test", "c", vec![doc! {"_id": 1, "s": "${x}"}]));
    let mut t = TestApp::with_connections_toml(TOML);
    t.choose_connection("mongo"); // o helper que os outros flows usam para ligar a aba
    t
}

#[test]
fn sql_features_answer_cleanly_on_a_mongo_tab() {
    let mut t = app();
    t.type_str("db.c.find({s: `${'x'}`})");
    for (action, msg) in [
        (Action::Explain, Msg::MongoExplainLater),
        (Action::ExplainAnalyze, Msg::MongoExplainLater),
        (Action::Format, Msg::MongoFormatSqlOnly),
        (Action::ToggleTxMode, Msg::MongoNoTransactions),
        (Action::Commit, Msg::MongoNoTransactions),
    ] {
        t.app.dispatch(action);
        assert_eq!(t.app.status_message().map(|(m, _)| m), Some(tr(msg)), "{action:?}");
    }
    assert_eq!(t.app.ai_blocker(), Some(AiBlocker::Unsupported));
}

#[test]
fn runs_without_parameters_completion_or_confirmation() {
    let mut t = app();
    t.type_str("db.");
    assert!(t.app.completion().is_none());
    t.type_str("c.find({s: `${'x'}`})");
    t.keys("<F5>");
    t.pump_until("rows", TIMEOUT, |a| a.active_result().is_some_and(|r| r.rs.complete));
    assert!(t.app.modal().is_none()); // nem parâmetros nem confirmação
    assert_eq!(t.app.active_result().unwrap().rs.row_count(), 0);
}

// tests/cli.rs
#[test]
fn cli_refuses_mongodb_connections() {
    // `databasetui query -c mongo 'db.c.find()' --format json` com o TOML acima:
    // código de saída de `Rejected`, e o JSON de erro com a mensagem e a dica acima.
}

// tests/mcp_flow.rs
#[test]
fn mcp_query_on_mongodb_is_rejected() {
    // ferramenta `query` com `connection = "mongo"`: erro com a mesma mensagem.
}
```

Os nomes dos helpers (`choose_connection`, `active_result`, `completion`,
`app.dispatch`) são os que os flows existentes usam; o implementador ajusta.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --test mongo_flow && cargo test --test cli mongodb && cargo test --test mcp_flow mongodb`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS, nenhum snapshot alterado.

- [ ] **Step 5: Commit**

```bash
git add -u src tests && git add tests/mongo_flow.rs
git commit -m "feat: SQL-only features, CLI and MCP answer cleanly on MongoDB connections"
```

### Task 17: visão de texto do resultado

**Files:**
- Create: `src/result_text.rs`
- Modify: `src/lib.rs`, `src/result.rs` (`ResultTab::text`), `src/export/mod.rs`
  (`json_object` vira `pub(crate)`), `src/ui/result_panel.rs` (desenho e `page_height`),
  `src/app/keys.rs` (ação, tecla, nome configurável, teste de conflito), `src/app/exec.rs`
  (`grid_nav` no modo texto; abrir em texto no `Done` sem colunas e com `log`),
  `src/app/results.rs` (alternar; cópia `y` do texto inteiro; ações só da grade com
  aviso), `src/app/buttons.rs`, `src/i18n.rs`, `docs/en/reference/shortcuts.md`,
  `docs/pt-BR/reference/shortcuts.md`, `docs/en/customization/remapping-keys.md`,
  `docs/pt-BR/customization/remapping-keys.md`
- Test: `src/result_text.rs`, `tests/mongo_flow.rs`, `tests/buttons_flow.rs`

**Interfaces:**
- Consumes: Tasks 5, 7, 11; `export::{json_object, pretty_json}`, `crate::mongo::tokenize`.
- Produces (`crate::result_text`):

```rust
/// How rows read as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFlavor {
    /// MongoDB: each row is a document in relaxed Extended JSON.
    Documents,
    /// SQL: each row is a JSON object, as the JSON export writes it.
    Rows,
}

/// A row as relaxed Extended JSON, keys in column order, `Missing` left out (plan
/// decision 22: `Other("ObjectId(\"…\")")` → `{"$oid": …}`, `Timestamp` → `{"$date": …}`,
/// `Uuid` → `{"$uuid": …}`, `Bytes` → `$binary` subtype 00, `Decimal` → `$numberDecimal`,
/// `Json` and other `Other` text embedded when it parses as JSON). Compact; the view
/// indents it with `export::pretty_json`, which keeps the key order (the project's
/// `serde_json` has no `preserve_order`, so no `serde_json::Value` in between).
pub fn document_json(columns: &[Column], row: &[Value]) -> String;

/// The text view of a result tab: where it is scrolled and how many lines each loaded
/// row takes (the text itself is rendered for the visible lines only).
#[derive(Debug, Clone, PartialEq)]
pub struct TextView { /* flavor, scroll, hscroll, contagem acumulada de linhas */ }
impl TextView {
    pub fn new(flavor: TextFlavor) -> TextView;
    /// Takes in rows loaded since the last call (rows are only ever appended).
    pub fn sync(&mut self, rs: &ResultSet);
    pub fn line_count(&self) -> usize;
    /// Lines `range` of the text: the log first, then each row pretty-printed (2 spaces).
    pub fn lines(&self, rs: &ResultSet, range: Range<usize>) -> Vec<String>;
    /// The whole text (copy).
    pub fn full_text(&self, rs: &ResultSet) -> String;
    /// Scrolls; `NeedMore` when it reaches the end and `rs.can_fetch_more()`.
    pub fn nav(&mut self, rs: &ResultSet, n: NavInput, page: usize) -> GridOutcome;
}
```

  - `ResultTab::text: Option<TextView>` (`None` = grade).
  - `Action::ResultText`, `config_name` `"text"`, tecla `t` no escopo `RESULT`; título
    `Msg::KeyResultText`. No modo texto, `ResultSearch`, `ResultNextMatch`,
    `ResultPrevMatch`, `ViewCell`, `ResultSelectAll`, `ResultSelectColumn` e `CopyAs`
    mostram `Msg::ResultTextGridOnly`; `CopySelection` copia o texto inteiro; exportar
    funciona igual.
  - Botão: `b(Action::ResultText, Icon::PlanRaw, Msg::BtnText, Msg::TipResultText, 1, true, 2)`
    como primeiro botão do grupo da grade, com `active = tab.text.is_some()`.
  - O sabor vem da conexão do resultado (`ResultTab::connection_id` → `kind`):
    `Documents` para `Mongodb`, `Rows` para o resto.

Mensagens (en / pt-BR):
- `KeyResultText`: "Result: grid or text" / "Resultado: grade ou texto"
- `BtnText`: "Text" / "Texto"
- `TipResultText`: "Show the result as text (JSON)" / "Mostrar o resultado como texto (JSON)"
- `ResultTextGridOnly`: "This works in the grid; {key} goes back to it." / "Isto funciona na grade; {key} volta para ela."

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/result_text.rs
fn col(n: &str) -> Column { Column { name: n.into(), type_name: String::new() } }

#[test]
fn documents_come_back_as_extended_json() {
    let cols = [col("_id"), col("n"), col("at"), col("u"), col("sub"), col("gone")];
    let row = [
        Value::Other("ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")".into()), Value::Int(1),
        Value::Timestamp("2026-12-12T10:00:00.000Z".into()), Value::Uuid("12121212-1212-1212-1212-121212121212".into()),
        Value::Json("{\"a\":[1,2]}".into()), Value::Missing,
    ];
    assert_eq!(document_json(&cols, &row), concat!(
        r#"{"_id":{"$oid":"65f0a1b2c3d4e5f6a7b8c9d0"},"n":1,"at":{"$date":"2026-12-12T10:00:00.000Z"},"#,
        r#""u":{"$uuid":"12121212-1212-1212-1212-121212121212"},"sub":{"a":[1,2]}}"#,
    ));
    let other = [col("d"), col("b"), col("x")];
    let row = [Value::Decimal("10.50".into()), Value::Bytes(vec![1, 2]), Value::Other("not json".into())];
    assert_eq!(document_json(&other, &row),
        r#"{"d":{"$numberDecimal":"10.50"},"b":{"$binary":{"base64":"AQI=","subType":"00"}},"x":"not json"}"#);
}

#[test]
fn text_is_log_then_rows_and_grows_with_them() {
    let mut rs = ResultSet::new(vec![col("a")]);
    rs.log = vec!["hello".into()];
    rs.push_rows(vec![vec![Value::Int(1)]], false);
    let mut v = TextView::new(TextFlavor::Documents);
    v.sync(&rs);
    assert_eq!(v.lines(&rs, 0..v.line_count()), ["hello", "{", "  \"a\": 1", "}"]);
    rs.push_rows(vec![vec![Value::Int(2)]], true);
    v.sync(&rs);
    assert_eq!(v.line_count(), 7);
    let mut sql = TextView::new(TextFlavor::Rows);
    sql.sync(&rs);
    assert!(sql.full_text(&rs).contains("\"a\": 2"));
}

#[test]
fn scrolling_past_the_end_asks_for_more() {
    let mut rs = ResultSet::new(vec![col("a")]);
    rs.push_rows((0..10).map(|i| vec![Value::Int(i)]).collect(), false);
    let mut v = TextView::new(TextFlavor::Documents);
    v.sync(&rs);
    assert_eq!(v.nav(&rs, NavInput::Down(1), 5), GridOutcome::Moved);
    assert_eq!(v.nav(&rs, NavInput::End, 5), GridOutcome::NeedMore);
}

// tests/mongo_flow.rs
#[test]
fn text_view_scroll_fetches_more() {
    // fake com 1200 documentos; F5 em `db.c.find()`; foco no Result; `t`; End várias vezes:
    // rs.row_count() passa de 500 para 1000; `t` de novo volta para a grade.
}

#[test]
fn print_only_statement_opens_in_text() {
    // `print('oi')` → a aba de resultado está em texto e mostra "oi".
}
```

`Value::Other` que não é `ObjectId("…")` nem JSON válido vira string JSON. O `NavInput`
é o tipo que `GridState::nav` já recebe.

Snapshots (revisados com `cargo insta review`):
- **mudam**: `tests/snapshots/buttons_flow__dock_result_80x24.snap` (o botão de texto no
  cabeçalho do Result, à esquerda de ⧉); `buttons_flow__full_screen_80x24_pt` e
  `buttons_flow__full_screen_120x40_pt` só se mostrarem um resultado com botões, pela
  mesma razão. Nada mais.
- **novos** (`tests/mongo_flow.rs`, 80x24): `mongo_flow__grid_missing_80x24` (grade com
  uma coluna que aparece tarde e células `Missing` apagadas), `mongo_flow__text_view_80x24`
  (pt-BR) e `mongo_flow__text_view_en_80x24` (o mesmo com `language = "en"`).

A tabela de atalhos (`docs/*/reference/shortcuts.md`) ganha a linha `t` no painel
Result, e "Configurable names" (`docs/*/customization/remapping-keys.md`) ganha
`text` em `[keys.result]`; os testes `docs_shortcuts*` cobrem.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib result_text && cargo test --test mongo_flow text`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar, revisar os snapshots, rodar tudo**

Run: `cargo test; cargo insta review`, depois `cargo test`
Expected: PASS; só os `.snap` listados mudaram ou nasceram.

- [ ] **Step 5: Commit**

```bash
git add -u src tests docs && git add src/result_text.rs tests/snapshots
git commit -m "feat(result): text view of a result, with MongoDB documents as Extended JSON"
```

### Task 18: serviços do `compose.yaml` e testes de integração

**Files:**
- Modify: `compose.yaml`, `tests/common/net.rs` (`MONGO`, `config` e `secrets_with` para o
  Mongo), `CONTRIBUTING.md` ("Integration tests": tabela de serviços; "Adding a server to
  the matrix": âncora `x-mongo`, portas `270NN`, `MONGO`)
- Create: `tests/net_mongo.rs`
- Test: `tests/net_mongo.rs` (com `DBTUI_IT=1`)

**Interfaces:**
- Consumes: tudo acima; `tests/fixtures/tls` (Task 13); `mongodb::Client` direto nos
  testes para semear e conferir dados.
- Produces:
  - `compose.yaml`:

```yaml
x-mongo: &mongo
  healthcheck:
    test: ["CMD", "mongosh", "--quiet", "--eval", "db.adminCommand('ping').ok"]
    interval: 1s
    timeout: 5s
    retries: 120

services:
  mongo60:
    <<: *mongo
    image: mongo:6.0
    ports: ["27060:27017"]
  mongo80:
    <<: *mongo
    image: mongo:8.0
    ports: ["27080:27017"]
    environment:
      MONGO_INITDB_ROOT_USERNAME: dbtui
      MONGO_INITDB_ROOT_PASSWORD: *password
    volumes:
      - ./tests/fixtures/tls:/tls:ro
    command: ["--tlsMode", "preferTLS", "--tlsCertificateKeyFile", "/tls/server.pem",
              "--tlsCAFile", "/tls/ca.pem", "--tlsAllowConnectionsWithoutCertificates"]
```

    O comentário do topo do arquivo ganha: `mongo60` sem autenticação, `mongo80` com
    `dbtui` (no `admin`) e TLS opcional com a CA de teste. Se o entrypoint da imagem
    estragar a senha com caracteres especiais (o teste `connect_and_version` acusa), o
    usuário passa a ser criado por um script de init em `configs`, como o do MySQL.
  - `tests/common/net.rs`: `pub const MONGO: [Target; 2]` (`mongo60`/27060,
    `mongo80`/27080, `DriverKind::Mongodb`); `config(&Target)` do Mongo: `user` vazio e
    `password = none` no `mongo60`, `dbtui` com `auth_source = "admin"` no `mongo80`,
    `mongo: Some(..)`; `secrets_with` inclui `mongo80`.

- [ ] **Step 1: Escrever os testes**

```rust
// tests/net_mongo.rs — cada teste: `if !net::enabled() { return; }`, alvos de
// `net::running(&net::MONGO)`, coleção `t_<nome do teste>_<pid>` semeada com o crate
// `mongodb` e apagada no fim (também em falha, por um guard com Drop).

#[tokio::test(flavor = "multi_thread")]
async fn connect_and_version() { /* mongo60 sem senha, mongo80 com SCRAM: versão começa com "6.0"/"8.0" */ }

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_auth_failed() { /* mongo80 com secrets_with("x") → Err(DbError::AuthFailed(_)) */ }

#[tokio::test(flavor = "multi_thread")]
async fn large_cursor_pages_and_late_columns() {
    // 1200 docs, o 150º com a chave "tarde": pelo worker, a primeira página tem 500
    // linhas, um MoreColumns(["tarde"]) chega, FetchMore traz as outras.
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_verify_full_with_the_test_ca() {
    // mongo80, host "localhost", tls verify-full, tls_ca = tests/fixtures/tls/ca.pem → conecta;
    // sem tls_ca → Err(DbError::Connect(_)) (certificado não confiável);
    // tls require sem CA → conecta.
}

#[tokio::test(flavor = "multi_thread")]
async fn through_the_bastion_with_and_without_tls() {
    // ssh-bastion como em tests/net_ssh.rs: mongo60 (host "mongo60", porta 27017) sem TLS;
    // mongo80 (host "mongo80") com verify-full e a CA de teste: o certificado é conferido
    // pelo nome mongo80, não por 127.0.0.1. `db.runCommand({ping: 1}).ok` = 1 nos dois.
}

#[tokio::test(flavor = "multi_thread")]
async fn socks_front_refuses_wrong_credentials_and_destination() {
    // Lease real do bastion para mongo60; SocksFront::start; um cliente SOCKS5 à mão com
    // senha errada → status 0x01; com a certa e destino "mongo80" → resposta 0x02.
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_the_server_operation() {
    // coleção com 1 doc; `db.c.find({$where: "function() { const t = Date.now(); while (Date.now() - t < 30000) {} return true }"}).toArray()`;
    // cancelar depois de 1 s → Cancelled em menos de 5 s; pelo cliente do teste, em até 5 s
    // `$currentOp` não tem mais operação com comentário que comece com "dbtui:".
}

#[tokio::test(flavor = "multi_thread")]
async fn the_barrier_holds_against_the_server() {
    // sessão da TUI e sessão read_only: insertOne, deleteMany({}), drop, aggregate com $out,
    // runCommand({dropDatabase: 1}) → OpRefused; pelo cliente do teste: contagem igual,
    // coleção do $out inexistente, database ainda existe.
}

#[tokio::test(flavor = "multi_thread")]
async fn use_and_show() { /* `use dbtui` → current_database; `show collections` lista a coleção semeada; `show dbs` tem "dbtui" */ }
```

- [ ] **Step 2: Rodar sem servidores (pulam) e com eles**

Run: `cargo test --test net_mongo` (sem `DBTUI_IT`: tudo "skipped")
Run: `scripts/it.sh mongo60 mongo80 ssh-bastion`
Expected: PASS nos dois.

- [ ] **Step 3: Rodar a suíte de integração inteira**

Run: `scripts/it.sh`
Expected: PASS (os testes de PostgreSQL, MySQL e SSH não mudam).

- [ ] **Step 4: Commit**

```bash
git add compose.yaml tests/net_mongo.rs tests/common/net.rs CONTRIBUTING.md
git commit -m "test: MongoDB 6.0 and 8.0 integration, TLS and SSH included"
```

### Task 19: documentação e verificação final

**Files:**
- Modify: `docs/ARCHITECTURE.md`, `CONTRIBUTING.md`, `CHANGELOG.md`,
  `docs/en/guides/results.md`, `docs/pt-BR/guides/results.md`,
  `docs/superpowers/specs/2026-12-12-mongodb-design.md` (Status: "etapa 2a implementada")

Conteúdo:
- `docs/ARCHITECTURE.md`: linhas na tabela de módulos para `mongo` (puro: lexer,
  statements, shell, URI), `db::mongo` (driver, sessão, motor, barreira, backend) e
  `result_text`; uma seção "MongoDB (stage 2a)" com: a thread do motor por sessão e o
  `Handle::block_on`; o prelúdio JS e por que a barreira fica nas funções Rust; o valor
  final virando `Columns`/`Rows`/`MoreColumns`/`Log`; o cancelamento por geração
  (interrupt + `killOp` pelo comentário); o PEM de raízes; a frente SOCKS5; o
  `MongoBackend` e o servidor falso de documentos.
- `CONTRIBUTING.md`: em "Adding a database driver", a nota de que um driver que não fala
  SQL fornece a sua `Language` em `lang` e o seu `TextFlavor`; seção nova "The MongoDB
  driver version": por que `mongodb` e `mongodb-internal-macros` estão em `~3.10.2`, que
  subir exige `ring` de novo no upstream (o PR) e que `scripts/check-tls-deps.sh` precisa
  continuar limpo; os certificados de `tests/fixtures/tls` e o `generate.sh`.
- `CHANGELOG.md`, em `[Unreleased]`:

```markdown
### Added

- MongoDB connections (preview): MongoDB in the connection form, with a field that fills
  it from a pasted `mongodb://` or `mongodb+srv://` URI (the password goes to the keyring
  or is asked, never to `connections.toml`), TLS with the system's certificates, SSH
  tunnels that still check the server's certificate by its name, and Docker containers.
  The editor runs mongosh-style JavaScript in an embedded engine: `db.<collection>.find()`,
  `aggregate`, `countDocuments`, `distinct`, `use`, `show dbs`, `show collections`,
  variables and loops, with documents in the result grid. For now every operation that
  changes the database is refused before it is sent, and the Databases tree lists
  databases and collections. MongoDB 6.0 or newer.
- A text view of the result (`t` in the Result panel, or its Text button): the rows as
  JSON, after what the statement printed; MongoDB documents in Extended JSON.
```

- `docs/*/guides/results.md`: um parágrafo sobre a visão de texto (tecla, botão, o que
  mostra, que a rolagem carrega mais linhas). O guia do MongoDB, o README e o resto da
  documentação de usuário entram na 2c (spec §5).

- [ ] **Step 1: Escrever a documentação**

- [ ] **Step 2: Rodar a verificação completa**

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features demo -- -D warnings
cargo test
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo +1.94 check --all-targets --locked
scripts/check-tls-deps.sh
shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh
cargo deny check   # se instalado; o CI roda de qualquer jeito
cargo build --release --locked && ls -l target/release/databasetui
```

Expected: tudo limpo; o binário de release cresce perto de 1,2 MB pelo QuickJS mais o
driver (registrar o número no PR).

- [ ] **Step 3: Commit**

```bash
git add docs CHANGELOG.md CONTRIBUTING.md
git commit -m "docs: MongoDB stage 2a (connect and read)"
```
