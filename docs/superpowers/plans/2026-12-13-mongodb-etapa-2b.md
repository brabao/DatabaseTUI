# MongoDB, etapa 2b (navegar) — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Numa conexão MongoDB, a árvore e o `describe_table` mostram os campos de cada
coleção, inferidos de uma amostra, e os seus índices; o editor completa coleções, métodos e
databases; o `config.toml` ganha `[mongodb]` (tamanho da amostra e limites do motor). Nada
escreve no servidor.

**Architecture:** Primeiro as pendências da etapa 2a que os testes da 2b usam (servidor de
documentos falso estrito, helpers de teste, dona da frente SOCKS5, limpeza dos arquivos de CA,
`class` no nível zero). Depois três peças puras: a inferência de campos e a conversão de
índices (`db::mongo::structure`), e a análise de contexto do autocomplete
(`mongo::complete`, sobre as listas de métodos de `mongo::methods`). A `MongoSession` amostra
com `aggregate [{$sample}]` pelo mesmo `MongoBackend` da 2a, passando pela barreira, e
responde `describe_table`/`schema_columns`; a árvore desenha campos e índices; o app liga o
autocomplete do Mongo ao mesmo `Catalog`, carregando só os nomes das coleções.

**Tech Stack:** Rust 2021 (rust-version 1.94), tokio, ratatui, insta; nenhuma dependência
nova (`mongodb` 3.10.x, `bson` 3.1, `rquickjs` 0.15 já estão desde a 2a).

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§5 linha 2b; §7.4 limites do
motor; §7.5 statements; §7.7 inteira; §7.8 barreira; §9; §10; §11; §12 decisões 7, 26 e 28;
§13). Plano anterior, modelo deste: `docs/superpowers/plans/2026-12-12-mongodb-etapa-2a.md`.
O que a 2a decidiu e deixou: `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`, seção
"Etapa 2a".

**Pré-requisito:** a etapa 2a completa na branch, base `a0dc831` (a onda de correções da
revisão final incluída: `barrier.rs`, `shell.rs` `Shape::of`, `split.rs`, `uri.rs`,
`connection_form.rs`, `socks.rs`, o teste do cão de guarda fora de `session.rs`, o
healthcheck do `compose.yaml`; os quatro resíduos da re-revisão estão na Task 15). Antes da
Task 1, conferir que existem com estes nomes: `db::testing::{FakeDocs,
FakeDocsServer, register_fake_docs, fake_docs_backend, register_fake, FakeBehaviour,
FakeExec}`; `db::mongo::{MongoDriver, backend::{MongoBackend, DocStream, CursorRequest,
FindSpec}, barrier::{class_of, Op, OpClass, Policy}, convert::bson_type_name,
engine::{Engine, EngineConfig, MEMORY_LIMIT, STACK_LIMIT}, session::MongoSession}`;
`MongoSession::new(backend, &ConnectTarget, version)` e `with_front`; `connect::open` devolvendo
`(DriverBackend, Option<SocksFront>)`; `mongo::rewrite_declarations(&str) -> String`;
`engine::stack_position`; `metadata::{Catalog, MetadataCache, MetaKey, LoadState}`;
`config::settings::{ExecutionSettings, ranged_int}`; `ssh::tunnel::socket::remove_leftovers`;
`connect::ca_bundle`. Os números de linha citados são de `a0dc831`; os nomes valem acima
dos números.

## Global Constraints

- Os comandos do `CONTRIBUTING.md` limpos a cada task: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo +1.94 check --all-targets --locked`,
  `scripts/check-tls-deps.sh`. Cada commit compila e passa `cargo test` sozinho.
- `rust-version` continua `"1.94"`. Nenhuma dependência nova; nenhum aws-lc nem OpenSSL;
  nenhuma dependência git; `deny.toml` não muda.
- Todo item público tem doc comment em inglês, frases completas, no estilo dos módulos
  vizinhos. Todo texto visível passa por `i18n` com `en` e `pt-BR` (o texto exato está nas
  tasks). Mensagens do CLI e do MCP ficam em inglês.
- Nomes de configuração e atalhos documentados nos dois idiomas na mesma task que os cria
  (`tests/docs_config.rs`, `tests/docs_shortcuts*.rs`). A 2b não cria atalho. Os dois idiomas
  têm os mesmos títulos (`tests/docs_links.rs`), e nenhum texto público cita outra ferramenta
  (`public_texts_name_no_other_tool`).
- Snapshots `insta`: só mudam os quatro `mongo_flow__*` da Task 1 (tempo da execução em
  branco) e só entram os dois novos da Task 11 (`mongo_tree_flow__tree_fields_*`). Toda
  mudança é revisada com `cargo insta review`, conferindo que a diferença é a descrita.
- **Nada da etapa 2b escreve no MongoDB.** A amostra é `aggregate` com um único estágio
  `$sample`, e a listagem de índices, coleções e databases são leituras; toda operação que a
  própria sessão faz (fora do JavaScript) passa por `Policy::check` com a classe de
  `barrier::class_of` antes de qualquer I/O (Task 10).
- Toda conversão ou percurso de documento tem limite: profundidade de caminho 3
  (`MAX_PATH_DEPTH`), 100 elementos por array (`ARRAY_SCAN`), 1000 campos por coleção
  (`MAX_FIELDS`), recursão da análise do autocomplete com teto (`MAX_CHAIN`); nenhuma recursão
  sem limite sobre dados do servidor ou do usuário.
- Itens `pub(crate)` ou campos privados só usados por uma task seguinte geram `dead_code` no
  `cargo clippy --all-targets`; o que uma task produz para outra é `pub` ou já é usado na
  própria task.
- Testes que rodam o motor ou a sessão Mongo usam `#[tokio::test(flavor = "multi_thread")]`.
- `cargo test` aceita um filtro só antes de `--`; os comandos das tasks com vários filtros os
  põem depois (`cargo test --lib -- a b`).
- Integração em `tests/net_mongo.rs`, contra `mongo60` e `mongo80` do `compose.yaml`, com
  `DBTUI_IT=1` (`scripts/it.sh mongo60 mongo80`); coleções com nome único por teste, apagadas
  no fim pelo `Scratch` que já existe; o teste que lista um database inteiro
  (`schema_columns`) usa um database só dele, apagado no fim (Task 14).
- O `CHANGELOG.md` muda só na Task 16, em `[Unreleased]`.

## Review Focus

1. **Coleção heterogênea**: campo ausente em parte dos documentos, `null`, tipos diferentes no
   mesmo campo, o mesmo campo ora documento ora texto, array com elementos que não são
   documentos. Esperado: tipo é a união (`string|null`), `nullable` verdadeiro onde algum
   documento não chega a um valor, e `end.cidade` anulável quando `end` às vezes é texto.
   Task 8 (`fields_types_and_nullable`).
2. **Database com muitas coleções e uma view quebrada ou lenta.** Esperado: as outras coleções
   aparecem; a quebrada fica sem campos (sem derrubar o database); no máximo 4 amostras ao
   mesmo tempo; a amostra leva `maxTimeMS`. Task 10
   (`schema_columns_samples_every_collection_four_at_a_time`).
3. **Documentos enormes ou aninhados demais** (array com 10 000 subdocumentos, 1000 níveis,
   5000 chaves). Esperado: a inferência para nos limites, sem estouro de pilha nem tempo
   proporcional ao documento inteiro. Task 8 (`bounded_on_wide_and_deep_documents`).
4. **Coleção cujo nome não é identificador JS ou colide com um método** (`a-b`, `2024`,
   `com espaço`, `stats`, `c.find`, `then`) **ou tem ponto** (`c.sub`). Esperado: aceitar o
   item escreve código que roda (`db.getCollection("a-b")`, `db["…"]` nunca é inventado,
   `db.c.sub` fica, `db.c.find` e `db.then` viram `getCollection`). Task 12
   (`collection_names_insert_as_runnable_code`) e Task 13
   (`accepting_an_odd_collection_name_runs`).
5. **`db.` digitado antes de os nomes chegarem** (aba nova, servidor lento). Esperado: nada
   trava; a lista abre sozinha quando as coleções chegam. Task 13
   (`typing_db_dot_before_names_arrive_opens_when_they_do`).

## Decisões deste plano

As que mudam o texto do spec entram nele na Task 16 (nota "Emenda 2b" nas seções citadas).

1. **Inferência de campos** (`db::mongo::structure::Inference`, spec §7.7):
   - Caminho: chaves de documento separadas por `.`; elementos de um array de documentos com
     `[]` (`itens[].sku`). **Nível = nome no caminho**: `a.b.c` tem 3 e é o último listado
     (os filhos de `a.b.c` não); `[]` não conta nível. Só arrays percorrem elementos que são
     documentos; array dentro de array não é percorrido (fica `array`).
   - Tipo: os nomes de `convert::bson_type_name` (os mesmos da grade), unidos por `|` na
     ordem em que aparecem, com `null` sempre por último.
   - `nullable` (o spec diz "algum documento não tem o campo ou tem `null`"; para caminhos
     aninhados: "não chega a um valor"): verdadeiro quando (a) o campo foi visto `null`, ou
     (b) apareceu menos vezes que o denominador, ou (c) o pai é anulável. Denominador: no
     nível zero, os documentos amostrados; abaixo de `pai.`, as vezes em que `pai` apareceu
     (com qualquer tipo, `null` incluído); abaixo de `pai[].`, os elementos vistos dos arrays
     `pai` (de qualquer tipo).
   - Ordem: `_id` primeiro; o resto na ordem em que foi visto, cada caminho aninhado logo
     depois do pai (percurso em profundidade). `primary_key` só em `_id`; `generated` falso.
   - Limites: `ARRAY_SCAN` = 100 primeiros elementos por array; `MAX_FIELDS` = 1000 caminhos
     por coleção (os seguintes são ignorados); profundidade 3 pela regra do caminho.
   - Motivo: o spec fixa o formato e a regra; o resto precisava de uma definição que um teste
     pudesse fixar. A ordem de visão e `null` por último reproduzem o exemplo `string|null`.
2. **Amostra:** `aggregate` com `[{ $sample: { size } }]` pelo `MongoBackend::open_cursor` que
   já existe (sem método novo no trait), `batch_size = min(size, 1000)`,
   `max_time_ms = 15 000` (`SAMPLE_TIME_MS`), lida 16 documentos por vez
   (`SAMPLE_BATCH`), cada lote somado à inferência e solto. Antes do I/O,
   `Policy::check("db.<coleção>.aggregate", class_of(Op::Aggregate(&pipeline)))`. Motivo: o
   falso e o driver já sabem abrir esse cursor; a barreira é a porta única de toda operação;
   `maxTimeMS` impede que uma view pesada prenda o worker de metadados; lotes pequenos limitam
   a memória (16 documentos de até 16 MiB).
3. **Toda operação que a sessão faz sozinha passa pela barreira**: `listDatabases`,
   `listCollections`, `listIndexes` e a amostra (`MongoSession::allow`). Motivo: o spec pede
   que a amostra passe pela barreira; fazer o mesmo com as listagens deixa uma regra só.
4. **`describe_table`:** o tipo (coleção ou view) vem de `listCollections`; um nome que não
   está lá é `DbError::Query` com `MongoNoCollection`. Views não pedem `listIndexes` (o
   servidor recusa em view, código 166) e respondem índices vazios. Qualquer erro da amostra
   ou dos índices falha a descrição (a árvore mostra no nó). Motivo: um nó com erro explica
   mais que um nó vazio; a view é o único caso conhecido em que faltar índice é normal.
5. **`schema_columns`:** todas as coleções e views do database, em ordem de nome, amostradas
   por um `tokio::task::JoinSet` com no máximo 4 em voo (`SAMPLE_PARALLEL`, spec §7.7); uma
   coleção cuja amostra falha com `DbError::Query` entra com colunas vazias; qualquer outro
   erro (conexão perdida, cancelamento) aborta. Motivo: uma view quebrada não pode esconder o
   database inteiro; o `futures-util` do projeto está sem `alloc`, então `buffered` não serve.
6. **`IndexInfo` ganha `ttl_seconds: Option<i64>` e `partial: bool`** e passa a derivar
   `Default`; os drivers SQL usam `..Default::default()`. A saída do CLI e do MCP não muda na
   2b (entra na 2c, com o `describe` do CLI). Colunas de um índice do Mongo, na ordem de
   `key`: com valor numérico (o servidor guarda `Int32`, `Int64` ou `Double`), o nome da
   chave quando é positivo e `"<chave> -1"` quando é negativo; com texto, `"<chave> <texto>"`
   (`"2dsphere"`, `"hashed"`…). Num índice de texto, `_fts` e `_ftsx` não aparecem e, no lugar
   de `_fts`, entram as chaves de `weights` (que o servidor devolve em ordem de nome) como
   `"<campo> text"`; num índice composto (`{a: 1, _fts: "text", _ftsx: 1}`) as outras chaves
   ficam na posição delas. `ttl_seconds` vem de `expireAfterSeconds` em qualquer tipo numérico
   (truncado para inteiro). O índice `_id_` é marcado único (o servidor garante, mas não
   escreve `unique`). Motivo: o spec pede "únicos, TTL e parciais marcados" e o `IndexInfo`
   só tinha `unique`; campos tipados são mais claros que um texto livre.
7. **Árvore no Mongo:** pastas "campos"/"fields" e "índices"/"indexes"; sem a pasta
   "chaves"/"keys" (não há chave estrangeira, e `_id` já aparece com 🔑 entre os campos).
   Índice: `nome (colunas)` mais ` único`… na ordem `unique`, `TTL {secs}s`, `partial`.
   Motivo: a pasta de chaves ficaria vazia ou repetiria `_id`.
8. **`[mongodb]` no `config.toml`:** `sample_size` (1 a 10 000, padrão 100, spec §7.7),
   `memory_limit_mb` (16 a 4096, padrão 256) e `stack_limit_kb` (512 a 4096, padrão 1024)
   (spec §7.4 e decisão 26). Lido com tolerância, como `[execution]` e `[ai]`: um valor
   inválido avisa e fica no padrão, o resto do arquivo vale; chaves desconhecidas são
   ignoradas, como em `[execution]`. Chega às sessões por `ConnectContext::mongo` →
   `ConnectTarget::mongo`. A pilha da thread do motor passa a ser `stack_limit + 7 MiB` (os
   8 MiB de hoje no padrão). O CLI e o MCP não leem `config.toml` e usam os padrões; ler
   `[mongodb]` lá fica para a 2c, que abre o Mongo nesses modos. Motivo: os nomes dizem a
   unidade, como `connect_timeout_secs` e `auto_open_delay_ms`. O mínimo da pilha é 512 KiB,
   não 256: o QuickJS mede a pilha da thread inteira a partir do topo gravado ao criar o
   runtime, e as conversões recursivas em Rust (`engine::convert`, até `MAX_DEPTH` = 100
   níveis) gastam essa mesma pilha e chamam o QuickJS a cada nível (proxies, getters,
   `toJSON`); num build de depuração, com quadros grandes, 256 KiB não deixam folga. O teste
   `deep_values_convert_at_the_smallest_stack` (Task 7) fixa que 512 bastam; se falhar, o
   mínimo sobe até ele passar, e a mudança é anotada aqui.
9. **O autocomplete do Mongo carrega só os nomes das coleções** (a pasta `Tables` do
   database), nunca `Columns` nem `ForeignKeys`: `MetadataCache::set_tables_only` marca a
   chave, e um schema dela fica `Loaded` só com as tabelas. Motivo: a 2b não completa campos
   (etapa 4); pedir `Columns` amostraria todas as coleções do database a cada aba aberta. A
   etapa 4 decide se amostra tudo (`schema_columns`) ou só as coleções que o texto cita.
10. **O catálogo de uma aba Mongo sempre nomeia um database**: o `use` pendente, senão o da
    sessão, senão o escolhido, senão o da conexão, senão `test` (`db::mongo::DEFAULT_DATABASE`,
    o padrão do mongosh, para onde a sessão aponta). Consequência: o braço `Schemas` de
    `completion_answer` com caminho pendente fica só do MySQL/MariaDB (uma aba Mongo nunca tem
    caminho vazio). Os quatro `matches!(Mysql | Mariadb | Mongodb)` de `completion/meta.rs`
    (em `completion_catalog`, `load_key`, `completion_answer` e `refresh_completion`) viram um
    helper só, `App::catalog_from_tab`. Motivo: depois de `db.` a lista precisa das
    coleções do database para onde `db` aponta, e antes da primeira execução esse database é
    `test`.
11. **Contextos do autocomplete** (`mongo::complete::Want`): global (`db`, as funções do
    shell e, no começo do statement, `use` e `show`); `db.` e `db.getSiblingDB("x").`
    (coleções e métodos de database; as de `x`, carregadas em silêncio); `db.<coleção>.`,
    `db.getCollection("x").`, `db["x"].` e `db.a.b.` (métodos de coleção); depois de uma
    chamada que devolve cursor (`find`, `aggregate` e os modificadores de cursor), os métodos
    daquele cursor, sem `sort`/`limit`/`skip`/`project` no de `aggregate` (decisão 39 da 2a);
    `use ` → databases; `show ` → `collections`, `databases`, `dbs`, `tables`. Depois de
    qualquer outra chamada (`findOne().`, `countDocuments().`), nada. Motivo: o spec diz
    "depois de `).`, os de cursor", mas `findOne()` devolve documento; oferecer `sort` ali
    seria errado. `show` entra porque custa quatro palavras e completa o par de `use`.
12. **Métodos oferecidos: todos os que o shell tem**, escritas incluídas, as mesmas listas do
    erro de método inexistente, num lugar só (`mongo::methods`), conferidas contra o prelúdio
    por um teste do motor. Motivo: o spec manda o erro listar tudo; a escrita chega na etapa 3
    e a recusa da 2b já explica por quê.
13. **Inserção:** métodos `nome()` com o cursor entre os parênteses; funções do shell idem;
    `db`, `use`, `show` e os nomes de database como estão. Uma coleção vai como está só quando
    (a) cada segmento entre pontos é identificador JS (`[A-Za-z_$][A-Za-z0-9_$]*`), (b) o
    primeiro segmento não está em `methods::DATABASE`, (c) nenhum segmento depois do primeiro
    está em `methods::COLLECTION` e (d) nenhum segmento é `then`, `toString`, `toJSON` ou
    `valueOf`; senão vai `getCollection("<nome em JSON>")`. Motivo: o proxy do prelúdio
    (`shellProxy`, `prelude.js`) resolve `db.<x>` como método de database quando `x` é um,
    `db.a.<y>` como método de coleção quando `y` é um, e dá sentido próprio a `then` (fica
    `undefined`, para o `await`), `toString`/`toJSON` e `valueOf` em qualquer nível; `db.a-b`
    nem é JavaScript. `getCollection` é o caminho documentado.
14. **Filtro e ordem:** depois de `.`, de `use ` e de `show `, o `fuzzy::Matcher` do SQL; os
    nomes globais só por prefixo exato (com caixa) e com pelo menos um caractere digitado
    (zero com `Ctrl+Space`). Faixas: coleções e views, depois métodos (ou databases; ou, nos
    nomes globais, `db`, depois `use` e `show`, depois as funções); dentro da faixa, com
    prefixo vazio, ordem alfabética (como o ramo `empty_prefix` de `sql::complete`'s `rank`);
    com prefixo, prefixo exato primeiro, depois a pontuação, o mais curto e a ordem
    alfabética, até `MAX_ITEMS`. Tipos de item: coleção `Table`, view
    `View`, database `Schema`, métodos e funções `Function`, `db`/`use`/`show` e as palavras de
    `show` `Keyword` (a inserção já vem pronta: a caixa nunca muda). Motivo: o JS diferencia
    caixa; um nome global aproximado abriria a lista a cada variável digitada.
15. **Sem autocomplete dentro de string, comentário, regex ou texto de template**, nem nos
    argumentos de `getCollection("…")`/`getSiblingDB("…")` (fica para a etapa 4, junto com
    filtros e pipelines). Os tipos de lista (`Completion`, `Item`, `ItemKind`, `Insertion`,
    `MetaStatus`, `MAX_ITEMS`) continuam em `sql::complete`, e o `mongo::complete` os usa:
    movê-los para um módulo neutro mexeria em todo o SQL sem ganho na 2b.
16. **`class X …` no começo do statement vira `var X = class X …`** antes do `eval`, e, se
    algum token significativo segue o `}` que fecha o corpo da classe, um `;` é inserido logo
    depois desse `}` (`class A {} A.x = 1` é válido como declaração, mas `var A = class A {}
    A.x = 1` não é). O corpo é o primeiro `{` em profundidade zero de `()`, `[]` e `{}` depois
    do nome (o `extends mix({a: 1})` fica de fora), e o `}` é o que o fecha; sem par, nada de
    `;`. A posição de um erro é levada de volta ao texto original por um mapa de até duas
    inserções. Motivo: a 2a deixou a declaração de classe sem poder rodar de novo
    ("redeclaration"); deixar `class A {} A.x = 1` quebrar seria trocar uma limitação por
    outra, e o `;` custa só a segunda entrada do mapa. A expressão de classe nomeada mantém o
    nome visível dentro do corpo, como a declaração.
17. **Servidor de documentos falso estrito:** filtro com operador (`$gt`, `$or`…), caminho com
    ponto, `null` ou subdocumento cuja primeira chave começa com `$` respondem
    `DbError::Query("fake: unsupported filter")`; projeção com ponto, operador ou valor que não
    é 0/1/booleano, `"fake: unsupported projection"`; `{_id: 1}` passa a devolver só `_id`.
    `$sample: {size: n}` devolve os `n` primeiros documentos (determinístico; o servidor
    sorteia). Ganha `indexes(db, coll, docs)`, `fail_aggregate(db, coll, err)` e
    `FakeDocsServer::cursor_requests()`. Motivo: um teste com filtro que o falso não entende
    passava com resultado vazio em vez de falhar (revisão final da 2a).
18. **A frente SOCKS5 passa a ser do `DriverBackend`**, não da sessão: ela vive enquanto
    qualquer clone do `Arc<dyn MongoBackend>` vive (motor, `CancelHandle`). Motivo: o clone no
    `CancelHandle` podia rodar `killOp` por uma porta já fechada. Consequência aceita: um motor
    que o cão de guarda desligou da sessão (script que não volta) guarda o seu clone e, com
    ele, a frente e o `TunnelLease`; o túnel SSH fica aberto até esse script terminar ou o
    processo sair. É o mesmo tempo que o script já prende a thread e a memória do motor, e
    fechar o túnel por baixo dele só trocaria um script parado por um script com erro de rede.
19. **Arquivos de CA antigos:** `socket::remove_ca_leftovers(root)` apaga
    `mongo-ca-<16 hex>.pem.<pid>-<n>.tmp` de processos que não rodam mais e
    `mongo-ca-<16 hex>.pem` sem modificação há mais de 24 h (`CA_BUNDLE_MAX_AGE`). Roda uma
    vez por processo (`OnceLock`), chamada por `connect::open` antes de `ca_bundle`, no mesmo
    `spawn_blocking`, e também por `remove_leftovers` (a limpeza dos túneis). `ca_bundle`
    atualiza a data de modificação de um arquivo que reusa. Motivo: `remove_leftovers` só roda
    antes do primeiro túnel SSH, e a maioria das conexões com TLS verificado não usa SSH; o
    arquivo nasce em `connect::open`, então a limpeza mora ali. O driver só lê o arquivo ao
    montar o cliente, e quem reusa um arquivo o renova; o caso de duas instâncias, uma apagando
    enquanto a outra conecta, exige 24 h sem uso e só causa um erro de conexão que a próxima
    tentativa resolve (documentado no código).
20. **Helpers de teste compartilhados:** `tests/common/screen.rs` (`without_timing`,
    `english_run`, `rerun_in_english`) e `tests/common/bastion.rs` (`BastionHome`, `USER_KEY`).
    O `without_timing` que fica é o de `buttons_flow.rs` (troca o tempo por brancos do mesmo
    tamanho); o de `mongo_flow.rs` trocava `· 6 ms` por `· N ms`, o que muda a largura da linha
    conforme o número de dígitos e pode deixar o snapshot instável. Os quatro snapshots
    `mongo_flow__*` mudam por isso (só a linha do resumo).
21. **`ResultSet::replace_keeping_log`** substitui o "tira o log, troca, devolve" de
    `app/exec.rs` e de `ResultTabs::fail`.
22. **Pastas no tree e catálogo:** a árvore do Mongo nunca usa `cache.columns` (o
    autocomplete não pede `Columns`, decisão 9); os campos vêm do `describe_table` do nó.
23. **`refresh_completion` numa aba Mongo** (item g da revisão da 2a) só roda depois de DDL, que
    o Mongo só faz na etapa 3; a 2b o testa com uma sessão roteirizada de tipo `mongodb`
    (`register_fake(DriverKind::Mongodb, …)` respondendo `FakeExec::Ddl`), no lugar do DDL da
    etapa 3. O braço `Schemas` com caminho pendente deixa de ser alcançável para o Mongo
    (decisão 10); o teste fixa isso (o caminho é `["test"]` e nenhum `SearchPath` é pedido).
24. **Custo do autocomplete do Mongo:** o `TokenCache` devolve o buffer inteiro como janela no
    `MongoShell` (`segments_around`, `src/editor/tokens.rs`), então `mongo::complete::analyze`
    lê do começo do buffer até o cursor a cada tecla. Em vez de cortar a janela (um corte
    dentro de um comentário ou template mudaria o contexto), o `tests/complete_bench.rs` ganha
    um caso MongoDB com o mesmo orçamento do SQL (5 ms por lista, build de release): um script
    de 10 000 linhas, o cursor no fim, `db.` sobre um database de 10 000 coleções. A Task 13
    muda `MetadataCache`, e o `CONTRIBUTING.md` pede o bench nesse caso. Se passar do
    orçamento, `analyze` passa a receber só o texto a partir do começo do statement do cursor,
    achado por `split_statements` guardado por geração do buffer (o mesmo cache por geração do
    `TokenCache`), e a decisão é anotada aqui. Motivo: medir antes de complicar.
    **Medido na Task 13 (release, 10 000 linhas):** `analyze` no texto inteiro leva ~15 ms;
    `analyze` a partir do começo do statement do cursor, ~3 µs; mas `tokenize` e
    `split_statements` no buffer inteiro custam ~7,5 ms cada, e toda tecla muda a geração do
    buffer, então o plano B como escrito ficaria em ~7,5 ms por tecla, ainda acima do orçamento.
    **Decisão:** os começos de statement ficam guardados com o texto em que foram achados; na
    próxima análise, uma comparação de prefixo comum acha o primeiro byte mudado `E` (~10 µs em
    230 KB), e `analyze` recebe o texto a partir do último começo guardado que está antes do
    cursor e cujo primeiro token de código termina antes de `E` (o divisor é uma varredura para
    a frente que olha um token adiante, então esse começo continua válido). Sem um começo assim,
    o texto até o cursor é dividido de novo (15–19 ms medidos, uma vez: a divisão a frio lexa
    duas vezes; reduzir isso fica para a triagem do fim da etapa). O bench mede o caminho do app com o cache
    quente depois de uma edição. Motivo: a edição acontece perto do cursor, então quase toda
    tecla reaproveita os começos; aceitar 7,5 ms por tecla ou registrar como limitação deixaria
    o editor lento justamente nos scripts grandes que o orçamento existe para proteger. Custo
    se errado: um começo reaproveitado inválido daria um contexto errado; um teste compara, para
    edições dentro de comentários, strings, templates e antes do cursor, o resultado
    incremental com a divisão completa.
25. **Integração com `schema_columns`:** o teste usa um database só dele
    (`dbtui_<teste>_<pid>`), apagado no fim, em vez de filtrar as coleções de `dbtui`. Motivo:
    os testes de `net_mongo.rs` rodam em paralelo no database `dbtui` e criam e apagam
    coleções e views; `schema_columns` amostra o database inteiro, e uma view de outro teste
    apagada no meio da amostra mudaria o resultado ou o tempo. Num database próprio a lista
    inteira é conhecida e o teste pode fixar a ordem e os campos exatos.

26. **`uri::masked` lê as opções secretas no string inteiro** depois do esquema: o valor de
    todo `nome=valor` depois de um `?` ou `&` cujo nome é secreto (`is_secret_option`). Hoje
    só lê depois do último `@`, e `mongodb://h/?password=secret&appName=x@y` ou
    `mongodb://h/?password=a@b` aparecem em claro, contra o próprio doc. Motivo: o `@` de um
    valor de opção não pode decidir o que fica escondido; esconder a mais é aceitável
    (falha fechada), a menos não.
27. **O campo "Mongo options" do formulário de conexão** é desenhado e impresso pelo `Debug`
    com os valores secretos mascarados (`uri::masked_options`, a mesma regra da decisão 26),
    enquanto o usuário digita; o valor guardado não muda (o formulário já recusa salvar uma
    opção secreta). Motivo: a recusa no salvar não protege a tela nem um log de depuração.
28. **`Shape::of` não clona o array do primeiro argumento:** `items` vira `&[Bson]` emprestado
    (só o `bulkWrite` o usa) e `list` clona só os documentos. Motivo: cada chamada do shell
    copiava o array duas vezes, e um `insertMany` grande pagava as duas.
29. **`do … while (x)` é um statement só:** um `while` depois de `;` ou de quebra de linha
    continua o statement quando fecha um `do` em profundidade zero ainda aberto no segmento;
    sem `do` pendente, `a(); while (x) {}` continua cortado em dois. Motivo: a regra de
    cláusula (`else`/`catch`/`finally`) não cobria o `while` do `do`, e um `do f(); while
    (x)` rodava como dois statements quebrados; aceitar `while` sempre juntaria laços
    independentes.

## Pontos que o compilador não acusa

| Onde | O que é | Mongo na 2b | Task |
|---|---|---|---|
| `src/app/completion/keys.rs` `analyze_at` (`let Language::Sql(..) else return None`) | o autocomplete só lê SQL | ramo `MongoShell` | 13 |
| `src/app/completion/keys.rs` `expand_snippet`, `expand_typed_snippet` | snippets | continuam só SQL | 13 |
| `src/app/completion/meta.rs` `completion_catalog`, `load_key`, `completion_answer`, `refresh_completion` (`matches!(Mysql \| Mariadb \| Mongodb)`) | catálogo do database da aba | helper `catalog_from_tab`; padrão `test` no Mongo | 13 |
| `src/app/completion/meta.rs` `ask_schema` | pede `Tables`, `Columns`, `ForeignKeys` | só `Tables` no Mongo | 13 |
| `src/ui/db_tree.rs` `schema_lines` (`[Columns, Keys, Indexes]`) | pastas da tabela | `[Columns, Indexes]`, rótulo "campos" | 11 |
| `src/cli/render.rs` `describe` (JSON de `indexes`) | saída do CLI | não muda na 2b | 9 |

## Mapa de arquivos

| Arquivo | Responsabilidade | Task |
|---|---|---|
| `tests/common/{screen,bastion}.rs`, `tests/{buttons_flow,mongo_flow,mongo_tree_flow,net_ssh,net_mongo}.rs` | helpers de teste compartilhados | 1 |
| `src/result.rs`, `src/app/exec.rs` | `replace_keeping_log` | 2 |
| `src/db/testing.rs` | servidor de documentos falso estrito, `$sample`, índices, falhas | 3 |
| `src/db/mongo/{mod,client,connect,session}.rs` | frente SOCKS5 no `DriverBackend` | 4 |
| `src/ssh/tunnel/{socket,mod}.rs`, `src/db/mongo/connect.rs` | limpeza dos arquivos de CA | 5 |
| `src/mongo/split.rs`, `src/db/mongo/engine/mod.rs` | `class` no nível zero | 6 |
| `src/config/settings.rs`, `src/db/mod.rs`, `src/app/mod.rs`, `src/db/mongo/{engine/mod,session}.rs`, os literais de `ConnectTarget` (`src/db/{mysql,postgres,net}.rs`, `src/db/mongo/connect.rs`, `tests/sqlite_driver.rs`), `docs/*/reference/config.md`, `tests/docs_config.rs` | `[mongodb]` | 7 |
| `src/db/mongo/structure.rs` | inferência de campos (8), índices (9) | 8, 9 |
| `src/db/types.rs`, drivers SQL e testes que montam `IndexInfo` | `ttl_seconds`, `partial` | 9 |
| `src/db/mongo/{mod,session}.rs` | `describe_table`, `schema_columns`, barreira nas listagens | 10 |
| `src/ui/db_tree.rs`, `src/i18n.rs`, `tests/mongo_tree_flow.rs` | árvore do Mongo | 11 |
| `src/mongo/{mod,methods,complete}.rs`, `src/db/mongo/engine/mod.rs` (teste) | autocomplete puro | 12 |
| `src/app/completion/{keys,meta}.rs`, `src/metadata.rs`, `tests/{completion_flow,mongo_flow,complete_bench}.rs`, `docs/*/guides/autocomplete-snippets.md` | autocomplete no editor | 13 |
| `tests/net_mongo.rs` | integração | 14 |
| `src/mongo/{uri,split}.rs`, `src/ui/modal/connection_form.rs`, `src/db/mongo/engine/shell.rs` | resíduos da re-revisão da 2a | 15 |
| `docs/ARCHITECTURE.md`, `CHANGELOG.md`, `docs/*/reference/limitations.md`, spec | documentação | 16 |

---

### Task 1: helpers de teste compartilhados

**Files:**
- Create: `tests/common/screen.rs`, `tests/common/bastion.rs`
- Modify: `tests/common/mod.rs` (`pub mod screen; pub mod bastion;` e a lista do doc do
  módulo), `tests/buttons_flow.rs`, `tests/mongo_flow.rs`, `tests/mongo_tree_flow.rs`,
  `tests/net_ssh.rs`, `tests/net_mongo.rs`
- Snapshots: `tests/snapshots/mongo_flow__{grid_missing,text_view}{,_en}_80x24.snap`

**Interfaces:**
- Produces (`tests/common/screen.rs`):
  - `pub fn without_timing(screen: &str) -> String` — o corpo de hoje de
    `tests/buttons_flow.rs` (brancos do mesmo tamanho no lugar de ` · N ms`), movido.
  - `pub fn english_run(var: &str) -> bool` — `true` quando a variável de ambiente `var`
    existe; chama `i18n::init(Locale::En)` ou `i18n::init(Locale::PtBr)` conforme o caso.
  - `pub fn rerun_in_english(var: &str, test: &str)` — roda `current_exe() --exact <test>
    --nocapture` com `var=1` e falha mostrando stdout/stderr do filho (o corpo de hoje de
    `mongo_flow.rs`).
- Produces (`tests/common/bastion.rs`):
  - `pub const USER_KEY: &str` (a chave de teste de `tests/fixtures/ssh/id_ed25519`).
  - `pub struct BastionHome` com `pub fn new(with_key: bool, extra: &str) -> BastionHome`,
    `pub fn tunnels(&self) -> &Tunnels`, `pub fn known_hosts(&self) -> Vec<String>`,
    `pub fn ctx(&self) -> ConnectContext` (como hoje: `ConnectContext::headless(
    common::net::secrets(), self.tunnels.clone())`) — o `Home` de `tests/net_ssh.rs`,
    movido; `tests/net_mongo.rs` usa `BastionHome::new(true, "")` no lugar da cópia reduzida.

- [ ] **Step 1: Mover os helpers**

`tests/buttons_flow.rs` mantém o teste `without_timing_ignores_the_time`, agora chamando
`common::screen::without_timing`. `mongo_flow.rs` e `mongo_tree_flow.rs` trocam a constante
local e o `Command` à mão por `english_run`/`rerun_in_english`. `net_ssh.rs` e `net_mongo.rs`
trocam `Home` e `USER_KEY` pelos de `common::bastion`.

- [ ] **Step 2: Rodar e revisar os snapshots**

Run: `cargo test --test buttons_flow --test mongo_flow --test mongo_tree_flow`
Expected: FAIL só nos quatro snapshots `mongo_flow__*`: a linha do resumo da execução tinha
`· N ms` e passa a ter brancos. `cargo insta review`: aceitar só essa diferença.

Run: `cargo test --test net_ssh --test net_mongo` (sem `DBTUI_IT`: compilam e pulam)
Expected: PASS.

- [ ] **Step 3: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add tests/common tests/buttons_flow.rs tests/mongo_flow.rs tests/mongo_tree_flow.rs \
  tests/net_ssh.rs tests/net_mongo.rs tests/snapshots/mongo_flow__*.snap
git commit -m "test: share the screen and bastion helpers across test crates"
```

### Task 2: trocar um resultado mantendo o log

**Files:**
- Modify: `src/result.rs`, `src/app/exec.rs` (braço `SessionEvent::Columns`)
- Test: `src/result.rs`

**Interfaces:**
- Produces: `impl ResultSet { pub fn replace_keeping_log(&mut self, next: ResultSet) }` —
  `self` passa a ser `next`, com o `log` que `self` tinha (o `log` de `next` é descartado).
  `ResultTabs::fail` e o braço `Columns` de `app/exec.rs` passam a usá-lo.

- [ ] **Step 1: Escrever o teste que falha**

```rust
#[test]
fn replace_keeping_log_keeps_only_the_log() {
    let mut rs = ResultSet::failed("boom".into(), None);
    rs.log = vec!["a".into(), "b".into()];
    let mut next = ResultSet::new(vec![Column { name: "x".into(), type_name: "int".into() }]);
    next.log = vec!["ignored".into()];
    rs.replace_keeping_log(next);
    assert_eq!(rs.log, ["a", "b"]);
    assert_eq!(rs.error, None);
    assert_eq!(rs.columns().len(), 1);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib replace_keeping_log`
Expected: FAIL (método inexistente).

- [ ] **Step 3: Implementar e trocar os dois usos**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (os testes de log da 2a, em `result.rs` e `tests/mongo_flow.rs`, continuam).

- [ ] **Step 5: Commit**

```bash
git add src/result.rs src/app/exec.rs
git commit -m "refactor(result): replace a result keeping what it printed"
```

### Task 3: servidor de documentos falso estrito, com `$sample` e índices

**Files:**
- Modify: `src/db/testing.rs` (e os testes da lib que dependiam de filtros não entendidos)
- Test: `src/db/testing.rs`

**Interfaces:**
- Produces (`db::testing`, decisão 17):
  - `FakeDocs::indexes(self, db: &str, coll: &str, docs: Vec<Document>) -> Self` — o que
    `list_indexes` responde para essa coleção; sem chamada, `[{v: 2, key: {_id: 1}, name: "_id_"}]`
    (como hoje).
  - `FakeDocs::fail_aggregate(self, db: &str, coll: &str, error: DbError) -> Self` — todo
    `open_cursor` de `aggregate` nessa coleção responde `error` (registra a operação antes).
  - `FakeDocsServer::cursor_requests(&self) -> Vec<CursorRequest>` — cada `CursorRequest` que
    `open_cursor` recebeu, em ordem.
  - Filtros (`find`, `count_documents`, `distinct`, `$match`): entende só igualdade em chaves de
    primeiro nível sem `.` nem `$`, com valor que não é `null` nem documento cuja primeira chave
    começa com `$`; o resto → `DbError::Query { message: "fake: unsupported filter", position:
    None }`, conferido antes de ler os documentos.
  - Projeção: chaves de primeiro nível sem `.` nem `$`, valores numéricos ou booleanos; o resto
    → `"fake: unsupported projection"`. `{_id: 1}` sozinho devolve só `_id`.
  - Pipeline: `$sample: {size: n}` (inteiro ≥ 1) → os `n` primeiros documentos; outro formato →
    `"fake: unsupported stage"`. `$match` e `$limit` como hoje.

- [ ] **Step 1: Escrever os testes que falham**

```rust
#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_refuses_what_it_cannot_answer() {
    register_fake_docs(FakeDocs::new("fake://docs-strict").collection("loja", "p",
        vec![doc! {"_id": 1, "a": {"b": 1}}]));
    let b = fake_docs_backend("fake://docs-strict").unwrap();
    for filter in [doc! {"a": {"$gt": 1}}, doc! {"$or": [{"a": 1}]}, doc! {"a.b": 1}, doc! {"a": null}] {
        let spec = FindSpec { filter: filter.clone(), ..Default::default() };
        let req = CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec };
        let err = b.open_cursor(&req, "c").await.err().expect("refused");
        assert!(err.to_string().contains("fake: unsupported filter"), "{filter}: {err}");
        let err = b.count_documents("loja", "p", filter.clone(), None, None, "c").await.unwrap_err();
        assert!(err.to_string().contains("fake: unsupported filter"), "{filter}: {err}");
    }
    for projection in [doc! {"a.b": 1}, doc! {"a": {"$slice": 1}}] {
        let spec = FindSpec { projection: Some(projection.clone()), ..Default::default() };
        let req = CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec };
        let err = b.open_cursor(&req, "c").await.err().expect("refused");
        assert!(err.to_string().contains("fake: unsupported projection"), "{projection}");
    }
    // Equality on a plain subdocument is still understood.
    let spec = FindSpec { filter: doc! {"a": {"b": 1}}, ..Default::default() };
    let req = CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec };
    assert_eq!(b.open_cursor(&req, "c").await.unwrap().next_batch(9).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn fake_docs_sample_indexes_and_failures() {
    let server = register_fake_docs(FakeDocs::new("fake://docs-sample")
        .collection("loja", "p", (1..=5).map(|n| doc! {"_id": n, "k": n}).collect())
        .indexes("loja", "p", vec![doc! {"v": 2, "key": {"k": 1}, "name": "k_1", "unique": true}])
        .collection("loja", "q", vec![doc! {"_id": 1}])
        .fail_aggregate("loja", "q", DbError::Query { message: "boom".into(), position: None }));
    let b = fake_docs_backend("fake://docs-sample").unwrap();
    let sample = CursorRequest::Aggregate { db: "loja".into(), coll: Some("p".into()),
        pipeline: vec![doc! {"$sample": {"size": 2}}], batch_size: Some(2), max_time_ms: Some(15_000), hint: None };
    let docs = b.open_cursor(&sample, "c").await.unwrap().next_batch(10).await.unwrap();
    assert_eq!(docs, vec![doc! {"_id": 1, "k": 1}, doc! {"_id": 2, "k": 2}]);
    assert_eq!(b.list_indexes("loja", "p", "c").await.unwrap()[0].get_str("name").unwrap(), "k_1");
    let failing = CursorRequest::Aggregate { db: "loja".into(), coll: Some("q".into()),
        pipeline: vec![doc! {"$sample": {"size": 2}}], batch_size: None, max_time_ms: None, hint: None };
    assert!(b.open_cursor(&failing, "c").await.err().unwrap().to_string().contains("boom"));
    assert_eq!(server.cursor_requests(), vec![sample, failing]);
    let only_id = FindSpec { projection: Some(doc! {"_id": 1}), ..Default::default() };
    let req = CursorRequest::Find { db: "loja".into(), coll: "p".into(), spec: only_id };
    assert_eq!(b.open_cursor(&req, "c").await.unwrap().next_batch(1).await.unwrap(), vec![doc! {"_id": 1}]);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib fake_docs_`
Expected: FAIL.

- [ ] **Step 3: Implementar**

Uma função `check_filter(&Document) -> Result<(), DbError>` e uma `check_projection`
chamadas no começo de cada operação; `matches_filter` fica para os filtros já conferidos.

- [ ] **Step 4: Rodar tudo e corrigir o que dependia do silêncio**

Run: `cargo test`
Expected: PASS. Um teste que usava filtro que o falso não entende (e passava com resultado
vazio) passa a usar igualdade ou a esperar o erro; o relatório da task lista quais.

- [ ] **Step 5: Commit**

```bash
git add src/db/testing.rs src
git commit -m "test(mongo): the fake document server refuses what it cannot answer; \$sample and indexes"
```

### Task 4: a frente SOCKS5 pertence ao `DriverBackend`

**Files:**
- Modify: `src/db/mongo/client.rs`, `src/db/mongo/connect.rs`, `src/db/mongo/mod.rs`,
  `src/db/mongo/session.rs`
- Test: `src/db/mongo/connect.rs`

**Interfaces:**
- Consumes: `SocksFront::{start, addr}`; o helper de teste `paths_only_lease` de
  `connect.rs`.
- Produces (decisão 18):
  - `DriverBackend` ganha o campo privado `_front: Option<SocksFront>` (doc: o driver chega ao
    servidor por ela; ela fecha quando o último clone do backend é solto).
  - `pub(crate) async fn open(target: &ConnectTarget) -> Result<DriverBackend, DbError>`
    (sem a tupla); `DriverBackend::connect(opts: ClientOptions, front: Option<SocksFront>)`.
  - Só para teste: `#[cfg(test)] pub(crate) fn DriverBackend::offline(opts: ClientOptions,
    front: Option<SocksFront>) -> DriverBackend` (monta o `Client`, que não conecta até a
    primeira operação, sem ler a versão).
  - `MongoSession` perde `_front` e `with_front`; `MongoDriver::connect` faz
    `Arc::new(connect::open(target).await?)`.

- [ ] **Step 1: Escrever o teste que falha**

```rust
#[tokio::test]
async fn the_backend_owns_the_front() {
    let dir = tempfile::tempdir().unwrap();
    let lease = paths_only_lease(dir.path(), 27017);
    let front = SocksFront::start(lease, "db", 27017).await.unwrap();
    let addr = front.addr();
    let opts = ClientOptions::parse("mongodb://db:27017").await.unwrap();
    let backend: Arc<dyn MongoBackend> = Arc::new(DriverBackend::offline(opts, Some(front)));
    let clone = backend.clone(); // as an engine or a cancel handle holds it
    drop(backend);
    assert!(tokio::net::TcpStream::connect(addr).await.is_ok(), "open while a clone lives");
    drop(clone);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while tokio::net::TcpStream::connect(addr).await.is_ok() {
        assert!(std::time::Instant::now() < deadline, "the front is still open");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib the_backend_owns_the_front`
Expected: FAIL (não compila: `offline` não existe).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS. Com o bastion disponível, `scripts/it.sh mongo60 mongo80 ssh-bastion`
continua passando `through_the_bastion_with_and_without_tls`.

- [ ] **Step 5: Commit**

```bash
git add src/db/mongo
git commit -m "fix(mongo): the driver backend owns the SSH tunnel's SOCKS5 front"
```

### Task 5: limpar os arquivos de CA antigos

**Files:**
- Modify: `src/ssh/tunnel/socket.rs` (`remove_ca_leftovers`, `remove_leftovers`),
  `src/ssh/tunnel/mod.rs` (`pub(crate) use socket::remove_ca_leftovers;`, o módulo `socket` é
  privado), `src/db/mongo/connect.rs` (`open`, `ca_bundle`, `prepare_ca_bundle`)
- Test: `src/ssh/tunnel/socket.rs`, `src/db/mongo/connect.rs`

**Interfaces:**
- Produces (decisão 19):
  - Em `socket.rs`: `const CA_BUNDLE_MAX_AGE: Duration = Duration::from_secs(24 * 3600)`;
    `pub(crate) fn remove_ca_leftovers(root: &Path)` apaga, sem seguir links, arquivos comuns
    `mongo-ca-<16 hex>.pem.<pid>-<n>.tmp` cujo `<pid>` não roda (e não é o próprio) e
    `mongo-ca-<16 hex>.pem` com `modified()` mais antiga que `CA_BUNDLE_MAX_AGE`; erros de
    leitura e de remoção são ignorados. O doc cita `db::mongo::connect::ca_bundle`, que dá os
    nomes, e o caso de corrida aceito. `remove_leftovers(root)` também a chama.
  - Em `connect.rs`:
    - `ca_bundle` que encontra o arquivo pronto atualiza a data de modificação
      (`File::set_modified(SystemTime::now())`) antes de devolver o caminho; o doc cita a
      limpeza.
    - `fn prepare_ca_bundle(dir: &Path, tls_ca: Option<&Path>, cleaned: &OnceLock<()>) ->
      std::io::Result<PathBuf>`: `cleaned.get_or_init(|| remove_ca_leftovers(dir))`, depois
      `ca_bundle(dir, tls_ca)`.
    - `static CA_CLEANED: OnceLock<()>`; `open` chama `prepare_ca_bundle(&dir, tls_ca,
      &CA_CLEANED)` no `spawn_blocking` de hoje, no lugar de `ca_bundle`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/ssh/tunnel/socket.rs (helper `dead_pid` dos testes vizinhos)
#[test]
fn stale_ca_bundles_and_their_temporaries_are_removed() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let hex = "0123456789abcdef";
    let old = root.join(format!("mongo-ca-{hex}.pem"));
    let fresh = root.join("mongo-ca-fedcba9876543210.pem");
    let dead_tmp = root.join(format!("mongo-ca-{hex}.pem.{}-3.tmp", dead_pid()));
    let my_tmp = root.join(format!("mongo-ca-{hex}.pem.{}-4.tmp", std::process::id()));
    let other = root.join("notes.pem");
    let short = root.join("mongo-ca-0123.pem");
    for f in [&old, &fresh, &dead_tmp, &my_tmp, &other, &short] {
        std::fs::write(f, "x").unwrap();
    }
    let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
    for f in [&old, &other, &short] {
        std::fs::File::options().write(true).open(f).unwrap().set_modified(day_ago).unwrap();
    }
    remove_ca_leftovers(root);
    assert!(!old.exists() && !dead_tmp.exists());
    assert!(fresh.exists() && my_tmp.exists() && other.exists() && short.exists());
    // The tunnel cleanup does it too.
    std::fs::write(&old, "x").unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(day_ago).unwrap();
    remove_leftovers(root);
    assert!(!old.exists());
}

// src/db/mongo/connect.rs
fn test_ca(dir: &Path) -> PathBuf {
    let ca = dir.join("mine.pem");
    std::fs::write(&ca, include_str!("../../../tests/fixtures/tls/ca.pem")).unwrap();
    ca
}

#[test]
fn a_reused_bundle_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let ca = test_ca(dir.path());
    let path = ca_bundle(dir.path(), Some(&ca)).unwrap();
    let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(day_ago).unwrap();
    assert_eq!(ca_bundle(dir.path(), Some(&ca)).unwrap(), path);
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(modified.elapsed().unwrap() < std::time::Duration::from_secs(60));
}

#[test]
fn a_connect_without_a_tunnel_removes_stale_bundles_once() {
    let dir = tempfile::tempdir().unwrap();
    let ca = test_ca(dir.path());
    let stale = |name: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, "x").unwrap();
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(day_ago).unwrap();
        p
    };
    let first = stale("mongo-ca-0123456789abcdef.pem");
    let cleaned = OnceLock::new();
    let bundle = prepare_ca_bundle(dir.path(), Some(&ca), &cleaned).unwrap();
    assert!(!first.exists() && bundle.exists());
    // Once per process: a later connect does not walk the directory again.
    let second = stale("mongo-ca-fedcba9876543210.pem");
    prepare_ca_bundle(dir.path(), Some(&ca), &cleaned).unwrap();
    assert!(second.exists());
}
```

(Os dois testes de `connect.rs` não dependem dos certificados do sistema: com `tls_ca` o
`ca_bundle` sempre tem ao menos o certificado do arquivo.)

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- stale_ca_bundles a_reused_bundle a_connect_without_a_tunnel`
Expected: FAIL (não compila: `remove_ca_leftovers` e `prepare_ca_bundle` não existem).

- [ ] **Step 3: Implementar e ajustar o teste vizinho**

O teste `ca_bundle_adds_the_connection_ca_to_the_system_roots` (`connect.rs`) confere hoje
que a segunda chamada não muda `modified()` ("Same contents, same file, not written again").
Com a data renovada (decisão 19) essa checagem vira: o mesmo caminho, o mesmo conteúdo
(`read_to_string` igual ao de antes) e nenhum `.tmp` no diretório (a checagem do fim do teste,
que já existe). O comentário passa a dizer "Same contents, same file: reused, only its time
renewed".

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (`leftovers_of_dead_processes_are_removed` continua igual).

- [ ] **Step 5: Commit**

```bash
git add src/ssh/tunnel/socket.rs src/ssh/tunnel/mod.rs src/db/mongo/connect.rs
git commit -m "fix(mongo): remove stale CA bundles when connecting, and with the tunnel leftovers"
```

### Task 6: `class` no nível zero roda de novo

**Files:**
- Modify: `src/mongo/split.rs`, `src/mongo/mod.rs` (reexport), `src/db/mongo/engine/mod.rs`
  (`Worker::eval`, `stack_position`)
- Test: `src/mongo/split.rs`, `src/db/mongo/engine/mod.rs`

**Interfaces:**
- Produces (`crate::mongo::split`, decisão 16):

```rust
/// A statement ready for the persistent context (see [`rewrite_declarations`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    /// The text to evaluate.
    pub src: String,
    /// Where text was inserted, in order: (byte of the original, bytes inserted). At most
    /// two entries (`var X = ` and the `;` after the class body).
    inserted: Vec<(usize, usize)>,
}

impl Rewritten {
    /// The byte of the original statement that byte `at` of [`Rewritten::src`] comes from
    /// (a byte inside inserted text maps to where it was inserted).
    pub fn original(&self, at: usize) -> usize;
}

pub fn rewrite_declarations(stmt: &str) -> Rewritten;
```

  Regras: `const`/`let` como hoje (mesmo tamanho, `inserted` vazio); primeiro token
  significativo `class` seguido de identificador `X` → `var X = ` inserido antes de `class`
  (`class {}` anônima e `class extends B {}` não mudam) e, quando algum token significativo
  segue o `}` que fecha o corpo, `;` inserido logo depois dele (decisão 16, que diz como achar
  o corpo).
- `engine::stack_position(stmt: &Rewritten, stack: &str) -> Option<usize>` (hoje recebe
  `&str`): acha o byte no `src` (linhas e colunas do `src`) e devolve `stmt.original(byte)`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/mongo/split.rs — o teste de hoje passa a olhar `.src`, e ganha:
#[test]
fn a_top_level_class_becomes_a_var() {
    let r = rewrite_declarations("class A extends B { m() {} }");
    assert_eq!(r.src, "var A = class A extends B { m() {} }");
    assert_eq!(r.original(8), 0, "`class` maps to itself");
    assert_eq!(r.original(r.src.find("B {").unwrap()), "class A extends ".len());
    assert_eq!(r.original(2), 0, "inside the insertion: where it was inserted");
    for same in ["class {}", "x = class A {}", "// c\nclass", "classy = 1"] {
        assert_eq!(rewrite_declarations(same).src, same, "{same}");
    }
    let c = rewrite_declarations("// c\nclass K {}");
    assert_eq!(c.src, "// c\nvar K = class K {}");
    // Something after the body: a `;` keeps it a separate statement.
    let t = rewrite_declarations("class A extends mix({a: 1}) { m() {} } A.x = 1");
    assert_eq!(t.src, "var A = class A extends mix({a: 1}) { m() {} }; A.x = 1");
    let x = t.src.find("A.x").unwrap();
    assert_eq!(t.original(x), "class A extends mix({a: 1}) { m() {} } ".len());
    assert_eq!(rewrite_declarations("class A { m() {} } // done").src, "var A = class A { m() {} } // done");
    assert_eq!(rewrite_declarations("class A { m() {").src, "var A = class A { m() {", "no pair: no `;`");
}

// src/db/mongo/engine/mod.rs (`test_support::{engine, scalar}` da 2a)
#[tokio::test(flavor = "multi_thread")]
async fn rerunning_a_class_works() {
    let e = engine("fake://engine-class", Policy::ReadsOnly);
    assert!(e.eval("class A { m() { return 1 } }", 1).await.result.is_ok());
    assert!(e.eval("class A { m() { return 2 } }", 2).await.result.is_ok());
    assert_eq!(scalar(&e, "new A().m()", 3).await, Bson::Int32(2));
    assert!(e.eval("class B {} B.x = 7", 4).await.result.is_ok());
    assert_eq!(scalar(&e, "B.x", 5).await, Bson::Int32(7));
    // The error position points into the text typed: the same statement in parentheses is
    // not rewritten, and its position is one byte further.
    let pos = |r: Option<DbError>| match r {
        Some(DbError::Query { position: Some(p), .. }) => p,
        other => panic!("{other:?}"),
    };
    let declared = pos(e.eval("class E { static x = noSuch() }", 6).await.result.err());
    let wrapped = pos(e.eval("(class E { static x = noSuch() })", 7).await.result.err());
    assert_eq!(declared + 1, wrapped);
    assert!(declared >= "class E { static x = ".len());
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- a_top_level_class rerunning_a_class`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (`rerunning_a_declaration_works` e os testes de posição da 2a continuam).

- [ ] **Step 5: Commit**

```bash
git add src/mongo src/db/mongo/engine/mod.rs
git commit -m "fix(mongo): a top-level class declaration runs again in the same tab"
```

### Task 7: `[mongodb]` no `config.toml`

**Files:**
- Modify: `src/config/settings.rs`, `src/db/mod.rs` (`ConnectContext`, `ConnectTarget`,
  `connect_with`, `duplicate`), `src/app/mod.rs` (campo `mongo_settings`, `connect_ctx`),
  `src/db/mongo/engine/mod.rs`, `src/db/mongo/session.rs`,
  `docs/en/reference/config.md`, `docs/pt-BR/reference/config.md`, `tests/docs_config.rs`
- Modify (cada literal `ConnectTarget { … }`, que deixa de compilar com o campo novo; em
  `37e4e66`, `rg -n 'ConnectTarget \{' src tests` dá estes, todos sem `..`):
  `src/db/mod.rs` (`duplicate`, `connect_with` e os dois testes perto das linhas 698 e 713),
  `src/db/mysql.rs` (`target` dos testes), `src/db/postgres.rs` (o de `cancel` e o `target`
  dos testes), `src/db/net.rs` (teste), `src/db/mongo/connect.rs` (`target` dos testes),
  `tests/sqlite_driver.rs`. Fora de `duplicate` e `connect_with`, todos ganham
  `mongo: MongoSettings::default()`.
- Test: `src/config/settings.rs`, `src/db/mongo/engine/mod.rs`, `src/db/mongo/session.rs`

**Interfaces:**
- Produces (`config::settings`, decisão 8):

```rust
/// The `[mongodb]` table, read leniently by [`MongoSettings::from_toml`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MongoSettings {
    /// Documents sampled per collection to infer its fields (1 to 10 000).
    pub sample_size: u32,
    /// The JavaScript engine's heap limit per tab, in MiB (16 to 4096).
    pub memory_limit_mb: u32,
    /// The JavaScript engine's stack limit, in KiB (512 to 4096).
    pub stack_limit_kb: u32,
}
// Default: 100, 256, 1024.
impl MongoSettings {
    /// Reads the `[mongodb]` table (`None` when absent), with a warning for each value it
    /// ignores; unknown keys are ignored, as in `[execution]`.
    pub fn from_toml(value: Option<&toml::Value>) -> (MongoSettings, Vec<String>);
}
```

  `Settings` ganha `#[serde(skip)] pub mongodb: MongoSettings`, preenchido em
  `read_with_warnings` como `execution`. `ranged_int` passa a receber a seção
  (`ranged_int(table, "ai.agent", key, range, warnings)`; hoje o prefixo `ai.agent.` está
  fixo no corpo) e serve aos dois; a mensagem de aviso é a de hoje (`ai_invalid` →
  `AiSettingInvalid`, que já diz "Invalid config.toml setting {key} = {value}").
- `db::ConnectContext` ganha `pub mongo: MongoSettings` (`headless()` usa o padrão);
  `db::ConnectTarget` ganha `pub mongo: MongoSettings`, copiado do contexto em `connect_with` e
  por `duplicate`. `App` guarda `mongo_settings: MongoSettings` (de `settings.mongodb`, ao lado
  de `completion_settings`) e o põe em `connect_ctx`.
- `db::mongo::engine`:

```rust
/// The limits of one engine (plan decision 8 of stage 2b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineLimits {
    /// Heap limit in bytes.
    pub memory: usize,
    /// QuickJS stack limit in bytes.
    pub stack: usize,
}
impl Default for EngineLimits { /* MEMORY_LIMIT, STACK_LIMIT */ }
impl From<&MongoSettings> for EngineLimits { /* MiB and KiB to bytes */ }
```

  `EngineConfig` ganha `pub limits: EngineLimits`; `MEMORY_LIMIT` e `STACK_LIMIT` ficam como os
  padrões (doc diz isso); a pilha da thread é `limits.stack + THREAD_STACK_EXTRA` (7 MiB, no
  lugar de `THREAD_STACK`); a mensagem `MongoOutOfMemory` usa `limits.memory >> 20`; `Shared`
  guarda o limite para o `unclamp`. O doc de `Engine::start` ("8 MiB stack") e o doc do
  módulo ("Limits") passam a falar dos limites configurados.
- `test_support` (em `engine/mod.rs`) ganha `pub(super) fn engine_with_limits(host: &str,
  limits: EngineLimits) -> Engine` (síncrona, como `engine`: registra um falso vazio em `host`
  e começa um motor `Policy::ReadsOnly` no database `test` com `limits`); o `config` de hoje
  passa a pôr `EngineLimits::default()`.
- `MongoSession` guarda `limits: EngineLimits` (de `target.mongo`) e o passa ao
  `EngineConfig`. (`sample_size` entra na Task 10, que o lê.)

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/config/settings.rs
#[test]
fn mongodb_is_lenient() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let load = |text: &str| { std::fs::write(&path, text).unwrap(); Settings::load(&path) };
    let (s, warn) = load("language = \"en\"\n");
    assert_eq!((s.mongodb, warn), (MongoSettings::default(), None));
    assert_eq!(MongoSettings::default(), MongoSettings { sample_size: 100, memory_limit_mb: 256, stack_limit_kb: 1024 });
    let (s, warn) = load("[mongodb]\nsample_size = 500\nmemory_limit_mb = 64\nstack_limit_kb = 512\n");
    assert_eq!(s.mongodb, MongoSettings { sample_size: 500, memory_limit_mb: 64, stack_limit_kb: 512 });
    assert_eq!(warn, None);
    for bad in ["sample_size = 0", "sample_size = 10001", "memory_limit_mb = 8", "stack_limit_kb = 256", "stack_limit_kb = \"big\""] {
        let (s, warn) = load(&format!("language = \"en\"\n[mongodb]\n{bad}\n"));
        assert_eq!(s.mongodb, MongoSettings::default(), "{bad}");
        assert_eq!(s.language.as_deref(), Some("en"), "the rest of the file stays");
        assert!(warn.unwrap().contains("mongodb."), "{bad}");
    }
    let (_, warn) = load("mongodb = 1\n");
    assert!(warn.unwrap().contains("mongodb"));
}

// src/db/mongo/engine/mod.rs
#[tokio::test(flavor = "multi_thread")]
async fn limits_come_from_the_config() {
    // An engine with a 16 MiB heap: a 32 MiB string is an error naming 16 MB.
    let e = engine_with_limits("fake://engine-limits", EngineLimits { memory: 16 << 20, stack: STACK_LIMIT });
    let err = e.eval("'x'.repeat(32 << 20).length", 1).await.result.err().unwrap();
    assert!(err.to_string().contains("16"), "{err}");
    assert!(e.eval("1 + 1", 2).await.result.is_ok(), "the context stays usable");
}

#[tokio::test(flavor = "multi_thread")]
async fn deep_values_convert_at_the_smallest_stack() {
    // Nearly `MAX_DEPTH` levels converted to BSON, as the final value and through `print`,
    // at the smallest `stack_limit_kb` (decision 8): no stack overflow error. If this fails
    // in a debug build, the minimum goes up until it passes (decision 8 says so).
    let e = engine_with_limits("fake://engine-small-stack", EngineLimits { memory: MEMORY_LIMIT, stack: 512 << 10 });
    let depth = crate::db::mongo::convert::MAX_DEPTH - 1;
    let js = format!("let v = 1; for (let i = 0; i < {depth}; i++) v = {{v}}; v");
    let r = e.eval(&js, 1).await.result;
    assert!(r.is_ok(), "{:?}", r.err());
    assert!(e.eval(&format!("print({js})"), 2).await.result.is_ok());
    // A recursion too deep for the stack is still an error, not a crash.
    let err = e.eval("(function f(n) { return f(n + 1) })(0)", 3).await.result.err().unwrap();
    assert!(matches!(err, DbError::Query { .. }), "{err:?}");
}

// src/db/mongo/session.rs
#[tokio::test(flavor = "multi_thread")]
async fn the_session_takes_the_engine_limits_from_the_target() {
    register_fake_docs(FakeDocs::new("fake://sess-limits"));
    let mut ctx = ctx();
    ctx.mongo.memory_limit_mb = 16;
    let mut s = open_session(&config("fake://sess-limits"), None, &ctx, Duration::from_secs(10), false).await.unwrap();
    let (_, res) = run(&mut s, "'x'.repeat(32 << 20).length").await;
    assert!(res.unwrap_err().to_string().contains("16"));
}
```

`tests/docs_config.rs`: o exemplo completo dos dois idiomas define as três chaves de
`[mongodb]` com valores diferentes do padrão, e `MongoSettings::from_toml` dele não avisa
(junto da checagem de `[ai]`). As chaves de `[mongodb]` entram sozinhas em `expected_keys`
pelo `Debug` de `Settings::default()`.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- mongodb_is_lenient limits_come_from deep_values_convert_at the_session_takes && cargo test --test docs_config`
Expected: FAIL.

- [ ] **Step 3: Implementar e documentar**

`docs/en/reference/config.md`, seção nova depois de `[execution]`:

```markdown
## `[mongodb]`

MongoDB connections. A bad value warns and keeps the default.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `sample_size` | integer | `100` | 1 to 10000 | Documents sampled from each collection to infer its fields in the Databases tree |
| `memory_limit_mb` | integer | `256` | 16 to 4096 | Memory a tab's JavaScript may use, in MB; past it the statement fails and the tab goes on |
| `stack_limit_kb` | integer | `1024` | 512 to 4096 | Stack a tab's JavaScript may use, in KB (deep recursion fails past it) |
```

`docs/pt-BR/reference/config.md`, mesma posição e título:

```markdown
## `[mongodb]`

Conexões MongoDB. Um valor inválido gera um aviso e fica o padrão.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `sample_size` | inteiro | `100` | 1 a 10000 | Documentos amostrados de cada coleção para inferir os campos na árvore de Databases |
| `memory_limit_mb` | inteiro | `256` | 16 a 4096 | Memória que o JavaScript de uma aba pode usar, em MB; passando dela o statement falha e a aba continua |
| `stack_limit_kb` | inteiro | `1024` | 512 a 4096 | Pilha que o JavaScript de uma aba pode usar, em KB (recursão profunda falha passando dela) |
```

(Os cabeçalhos das colunas seguem os das outras tabelas de cada arquivo; o implementador
copia os de lá.) O exemplo completo dos dois arquivos ganha `[mongodb]` com
`sample_size = 200`, `memory_limit_mb = 512`, `stack_limit_kb = 2048`.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/config/settings.rs src/db src/app/mod.rs docs/en/reference/config.md \
  docs/pt-BR/reference/config.md tests/docs_config.rs tests/sqlite_driver.rs
git commit -m "feat(config): [mongodb] with the sample size and the JavaScript engine limits"
```

### Task 8: inferir os campos de uma amostra

**Files:**
- Create: `src/db/mongo/structure.rs`
- Modify: `src/db/mongo/mod.rs` (`pub mod structure;` e o doc do módulo)
- Test: `src/db/mongo/structure.rs`

**Interfaces:**
- Consumes: `convert::bson_type_name`; `db::types::ColumnInfo`.
- Produces (`crate::db::mongo::structure`, decisão 1):

```rust
/// The deepest field path listed, in names (`a.b.c`).
pub const MAX_PATH_DEPTH: usize = 3;
/// The elements of each array looked at.
pub const ARRAY_SCAN: usize = 100;
/// The most field paths kept per collection.
pub const MAX_FIELDS: usize = 1000;

/// The fields of a collection inferred from sampled documents (spec §7.7).
#[derive(Debug, Default)]
pub struct Inference { /* private */ }

impl Inference {
    pub fn new() -> Inference;
    /// Adds one sampled document.
    pub fn add(&mut self, doc: &Document);
    /// How many documents were added.
    pub fn documents(&self) -> usize;
    /// The fields: `_id` first, then in the order first seen, each nested path right after
    /// its parent; the type is the union of the types seen, `nullable` per plan decision 1.
    pub fn columns(&self) -> Vec<ColumnInfo>;
}
```

  Estrutura sugerida (não obrigatória): uma árvore de campos com filhos em ordem de visão
  (`Vec` + `HashMap<String, usize>`), cada nó com os tipos vistos, as presenças não nulas, os
  `null`, as aparições (denominador dos filhos `.`) e os elementos de array vistos
  (denominador dos filhos `[]`); `columns()` percorre em profundidade com uma pilha
  explícita.

- [ ] **Step 1: Escrever os testes que falham**

```rust
fn cols(docs: &[Document]) -> Vec<(String, String, bool, bool)> {
    let mut inf = Inference::new();
    for d in docs { inf.add(d); }
    inf.columns().into_iter().map(|c| (c.name, c.type_name, c.nullable, c.primary_key)).collect()
}

fn row(name: &str, ty: &str, nullable: bool) -> (String, String, bool, bool) {
    (name.into(), ty.into(), nullable, name == "_id")
}

#[test]
fn fields_types_and_nullable() {
    let docs = [
        doc! {"_id": 1, "nome": "Ana", "end": {"cidade": "Rio", "geo": {"lat": 1.5, "fundo": {"x": 1}}},
              "itens": [{"sku": "a"}, {"sku": "b", "qtd": 2}]},
        doc! {"_id": 2, "nome": null, "end": "sem", "itens": [], "novo": true},
        doc! {"_id": 3, "nome": "Bia", "end": {"cidade": "SP"}, "itens": [{"sku": "c"}, 7]},
    ];
    assert_eq!(cols(&docs), vec![
        row("_id", "int", false),
        row("nome", "string|null", true),
        row("end", "object|string", false),
        row("end.cidade", "string", true),       // `end` is a string in one document
        row("end.geo", "object", true),
        row("end.geo.lat", "double", true),
        row("end.geo.fundo", "object", true),    // three names: listed, not descended
        row("itens", "array", false),
        row("itens[].sku", "string", true),      // the element 7 has no `sku`
        row("itens[].qtd", "int", true),
        row("novo", "bool", true),
    ]);
}

#[test]
fn id_first_null_last_and_order_of_sight() {
    let docs = [doc! {"b": null, "a": 1}, doc! {"_id": 9, "b": 1i64, "a": 2.5}];
    assert_eq!(cols(&docs), vec![
        row("_id", "int", true),
        row("b", "long|null", true),             // null in the first document
        row("a", "int|double", false),
    ]);
    assert!(cols(&[]).is_empty());
}

#[test]
fn bounded_on_wide_and_deep_documents() {
    let wide = doc! {"arr": (0..10_000).map(|i| Bson::Document(doc! {format!("k{i}"): i})).collect::<Vec<_>>()};
    let mut deep = doc! {"leaf": 1};
    for _ in 0..1000 { deep = doc! {"n": deep}; }
    let mut many = Document::new();
    for i in 0..5000 { many.insert(format!("f{i}"), i); }
    let mut inf = Inference::new();
    let t = std::time::Instant::now();
    inf.add(&wide);
    inf.add(&deep);
    inf.add(&many);
    assert!(t.elapsed() < std::time::Duration::from_secs(1));
    let names: Vec<String> = inf.columns().into_iter().map(|c| c.name).collect();
    assert_eq!(names.len(), MAX_FIELDS);
    assert!(names.contains(&"arr[].k99".to_string()) && !names.iter().any(|n| n == "arr[].k100"));
    assert!(names.contains(&"n.n.n".to_string()) && !names.iter().any(|n| n.starts_with("n.n.n.")));
    assert_eq!(inf.documents(), 3);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib structure::`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar e ver passar**

Run: `cargo test --lib structure:: && cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db/mongo/structure.rs src/db/mongo/mod.rs
git commit -m "feat(mongo): infer a collection's fields from sampled documents"
```

### Task 9: índices com TTL e parcial

**Files:**
- Modify: `src/db/types.rs` (`IndexInfo`), `src/db/mongo/structure.rs`, os construtores de
  `IndexInfo` (`src/db/{sqlite,mysql,postgres}.rs`, `src/ai/tools.rs`, `src/ui/db_tree.rs`,
  `src/cli/render.rs`, `tests/net_pg.rs`, `tests/net_mysql.rs`)
- Test: `src/db/mongo/structure.rs`

**Interfaces:**
- Produces:
  - `IndexInfo` deriva `Default` e ganha `pub ttl_seconds: Option<i64>` ("documents expire this
    many seconds after the indexed date (MongoDB TTL index)") e `pub partial: bool` ("the index
    covers only the documents or rows a filter selects"). Os construtores SQL usam
    `..Default::default()`; nenhuma saída de SQL muda (decisão 6).
  - `pub fn indexes(docs: &[Document]) -> Vec<IndexInfo>` em `structure.rs`: um `IndexInfo`
    por documento de `listIndexes` que tem `name` e `key`, na ordem do servidor, com as
    colunas e marcas da decisão 6.

- [ ] **Step 1: Escrever o teste que falha**

```rust
#[test]
fn indexes_mark_unique_ttl_and_partial() {
    let docs = [
        doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"},
        doc! {"v": 2, "key": {"email": 1}, "name": "email_1", "unique": true},
        doc! {"v": 2, "key": {"criado": -1}, "name": "criado_-1", "expireAfterSeconds": 3600},
        doc! {"v": 2, "key": {"status": 1, "total": -1}, "name": "st", "partialFilterExpression": {"status": "pago"}},
        // The server returns `weights` sorted by name.
        doc! {"v": 2, "key": {"_fts": "text", "_ftsx": 1}, "name": "txt", "weights": {"corpo": 1, "titulo": 1}},
        doc! {"v": 2, "key": {"loja": 1, "_fts": "text", "_ftsx": 1}, "name": "ltxt", "weights": {"nome": 1}},
        doc! {"v": 2, "key": {"loc": "2dsphere"}, "name": "geo"},
        doc! {"v": 2, "key": {"h": "hashed"}, "name": "h"},
        // Directions and TTLs in the other numeric types the server may store.
        doc! {"v": 2, "key": {"a": 1.0, "b": -1_i64}, "name": "ab", "expireAfterSeconds": 60_i64},
        doc! {"v": 2, "key": {"c": 1_i64}, "name": "c", "expireAfterSeconds": 90.0},
        doc! {"v": 2, "name": "broken"},
    ];
    let got: Vec<_> = indexes(&docs).into_iter()
        .map(|i| (i.name, i.columns.join(","), i.unique, i.ttl_seconds, i.partial)).collect();
    let s = |x: &str| x.to_string();
    assert_eq!(got, vec![
        (s("_id_"), s("_id"), true, None, false),
        (s("email_1"), s("email"), true, None, false),
        (s("criado_-1"), s("criado -1"), false, Some(3600), false),
        (s("st"), s("status,total -1"), false, None, true),
        (s("txt"), s("corpo text,titulo text"), false, None, false),
        (s("ltxt"), s("loja,nome text"), false, None, false),
        (s("geo"), s("loc 2dsphere"), false, None, false),
        (s("h"), s("h hashed"), false, None, false),
        (s("ab"), s("a,b -1"), false, Some(60), false),
        (s("c"), s("c"), false, Some(90), false),
    ]);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib indexes_mark`
Expected: FAIL.

- [ ] **Step 3: Implementar e atualizar os construtores**

Conferir com `rg -n 'IndexInfo \{' src tests` que nenhum ficou de fora.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS; `describe_json` e `describe_table` de `src/cli/render.rs` sem mudança de saída.

- [ ] **Step 5: Commit**

```bash
git add src tests/net_pg.rs tests/net_mysql.rs
git commit -m "feat(mongo): MongoDB indexes with their unique, TTL and partial marks"
```

### Task 10: `describe_table` e `schema_columns` do Mongo

**Files:**
- Modify: `src/db/mongo/mod.rs` (`pub const DEFAULT_DATABASE: &str = "test"`, movido de
  `session.rs`), `src/db/mongo/session.rs`, `src/db/mongo/structure.rs`
  (`sample_pipeline`), `src/i18n.rs` (`MongoNoCollection`)
- Test: `src/db/mongo/session.rs`, `src/db/mongo/structure.rs`

**Interfaces:**
- Consumes: Tasks 3 (`indexes`, `fail_aggregate`, `cursor_requests`, `$sample`), 7
  (`target.mongo`), 8 (`Inference`), 9 (`indexes`).
- Produces:
  - `pub fn sample_pipeline(size: usize) -> Vec<Document>` em `structure.rs`
    (`[{ "$sample": { "size": <size as i64> } }]`).
  - Em `session.rs`: `const SAMPLE_PARALLEL: usize = 4; const SAMPLE_TIME_MS: u64 = 15_000;
    const SAMPLE_BATCH: usize = 16;`; campo `sample_size: usize` (de
    `target.mongo.sample_size`).
  - `async fn sample(backend: Arc<dyn MongoBackend>, policy: Policy, db: String, coll: String,
    size: usize, comment: String) -> Result<Vec<ColumnInfo>, DbError>` (função livre, para as
    tarefas do `JoinSet`): barreira, `open_cursor` com `CursorRequest::Aggregate { db, coll:
    Some(coll), pipeline: sample_pipeline(size), batch_size: Some(min(size, 1000) as u32),
    max_time_ms: Some(SAMPLE_TIME_MS), hint: None }`, `next_batch(SAMPLE_BATCH)` até vazio,
    `Inference::columns()`.
  - `fn allow(&self, op: &str, class: OpClass) -> Result<(), DbError>` (= `self.policy.check`),
    chamada antes de `list_databases` (`"listDatabases"`, `Op::ListDatabases`), de
    `list_collections` (`"listCollections"`, `Op::ListCollections`) e de `list_indexes`
    (`"db.<coleção>.getIndexes"`, `Op::ListIndexes`); `show dbs`/`show collections` passam pelo
    mesmo caminho (`collections()`).
  - `describe_table` e `schema_columns` pelas decisões 2 a 5; `foreign_keys` e `search_path`
    continuam vazios.
  - `Msg::MongoNoCollection` (args `name`, `db`): en `"collection '{name}' does not exist in
    database '{db}'"`, pt-BR `"a coleção '{name}' não existe no banco '{db}'"`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/db/mongo/structure.rs
#[test]
fn the_sample_is_a_read() {
    assert_eq!(sample_pipeline(100), vec![doc! {"$sample": {"size": 100_i64}}]);
    assert_eq!(class_of(Op::Aggregate(&sample_pipeline(100))), OpClass::Read);
}

// src/db/mongo/session.rs (helpers `config`, `ctx`, `open`, `run` da 2a)
#[tokio::test(flavor = "multi_thread")]
async fn describe_samples_fields_and_lists_indexes() {
    let docs: Vec<Document> = (0..8)
        .map(|i| if i == 6 { doc! {"_id": i, "email": "x", "tarde": true} } else { doc! {"_id": i, "email": "x"} })
        .collect();
    let server = register_fake_docs(FakeDocs::new("fake://sess-describe")
        .collection("loja", "c", docs)
        .indexes("loja", "c", vec![doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"},
                                    doc! {"v": 2, "key": {"email": 1}, "name": "email_1", "unique": true}]));
    let mut ctx = ctx();
    ctx.mongo.sample_size = 5; // the fake samples the first five: `tarde` is not seen
    let mut s = open_session(&config("fake://sess-describe"), None, &ctx, Duration::from_secs(10), true).await.unwrap();
    let d = s.describe_table("loja", "c").await.unwrap();
    assert_eq!(d.table.kind, TableType::Table);
    let names: Vec<&str> = d.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["_id", "email"]);
    assert!(d.columns[0].primary_key);
    assert_eq!(d.indexes.iter().map(|i| (i.name.as_str(), i.unique)).collect::<Vec<_>>(),
               [("_id_", true), ("email_1", true)]);
    assert!(d.foreign_keys.is_empty());
    assert_eq!(server.cursor_requests(), vec![CursorRequest::Aggregate {
        db: "loja".into(), coll: Some("c".into()), pipeline: sample_pipeline(5),
        batch_size: Some(5), max_time_ms: Some(15_000), hint: None }]);
    let ops = server.ops();
    for op in ["listCollections loja", "aggregate loja.c", "close loja.c", "listIndexes loja.c"] {
        assert!(ops.contains(&op.to_string()), "{op}: {ops:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn describe_a_view_skips_indexes_and_a_missing_collection_errs() {
    let server = register_fake_docs(FakeDocs::new("fake://sess-view")
        .collection("loja", "c", vec![doc! {"_id": 1}]).view("loja", "v"));
    let mut s = open("fake://sess-view", false).await;
    let v = s.describe_table("loja", "v").await.unwrap();
    assert_eq!((v.table.kind, v.indexes.len()), (TableType::View, 0));
    assert!(!server.ops().contains(&"listIndexes loja.v".to_string()));
    let err = s.describe_table("loja", "nope").await.unwrap_err();
    assert_eq!(err.to_string(), trf(Msg::MongoNoCollection, &[("name", &"nope"), ("db", &"loja")]));
}

#[tokio::test(flavor = "multi_thread")]
async fn schema_columns_samples_every_collection_four_at_a_time() {
    // Ten collections, `c3` fails like a broken view, every batch takes 30 ms; a wrapper
    // backend counts the cursors open at once.
    let mut fake = FakeDocs::new("fake://sess-schema");
    for i in 0..10 {
        fake = fake.collection("loja", &format!("c{i}"), vec![doc! {"_id": 1, format!("f{i}"): i}]);
    }
    fake = fake.fail_aggregate("loja", "c3", DbError::Query { message: "bad view".into(), position: None });
    register_fake_docs(fake);
    let counting = Arc::new(CountingBackend::new(fake_docs_backend("fake://sess-schema").unwrap(), Duration::from_millis(30)));
    let mut s = MongoSession::new(counting.clone(), &target("fake://sess-schema"), "8.0.4".into());
    let cols = s.schema_columns("loja").await.unwrap();
    assert_eq!(cols.iter().map(|t| t.table.as_str()).collect::<Vec<_>>(),
               (0..10).map(|i| format!("c{i}")).collect::<Vec<_>>());
    assert!(cols[3].columns.is_empty());
    assert_eq!(cols[4].columns[1].name, "f4");
    assert!((2..=4).contains(&counting.max_in_flight()), "{}", counting.max_in_flight());
    // Anything but a query error stops the whole schema.
    register_fake_docs(FakeDocs::new("fake://sess-schema-lost")
        .collection("loja", "a", vec![]).collection("loja", "b", vec![])
        .fail_aggregate("loja", "b", DbError::ConnectionLost("gone".into())));
    let mut s = open("fake://sess-schema-lost", false).await;
    assert!(matches!(s.schema_columns("loja").await, Err(DbError::ConnectionLost(_))));
}
```

`CountingBackend` é um `MongoBackend` de teste no módulo de testes de `session.rs`: delega ao
falso, conta os `DocStream` abertos ao mesmo tempo (abre no `open_cursor`, fecha no `Drop` do
stream que ele embrulha), guarda o máximo e dorme o atraso dado em cada `next_batch`.
`target(host)` monta um `ConnectTarget` a partir de `config(host)` (campos públicos, `mongo`
padrão). O teste `tree_metadata` da 2a deixa de esperar `schema_columns` vazio.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- the_sample_is_a_read describe_ schema_columns_samples`
Expected: FAIL.

- [ ] **Step 3: Implementar**

`schema_columns`: `collections(schema)` (com a barreira), depois um `JoinSet` que mantém no
máximo `SAMPLE_PARALLEL` tarefas `sample(...)`, guardando o resultado no índice da coleção;
`DbError::Query` → colunas vazias; outro erro → `JoinSet::abort_all` e `Err`.

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/db/mongo src/i18n.rs
git commit -m "feat(mongo): describe collections with sampled fields and their indexes"
```

### Task 11: campos e índices na árvore

**Files:**
- Modify: `src/ui/db_tree.rs` (`schema_lines`, `folder_leaves`), `src/i18n.rs`
- Modify: `tests/mongo_tree_flow.rs`
- Snapshots novos: `tests/snapshots/mongo_tree_flow__tree_fields_80x24.snap` e
  `mongo_tree_flow__tree_fields_en_80x24.snap`
- Test: `src/ui/db_tree.rs`, `tests/mongo_tree_flow.rs`

**Interfaces:**
- Consumes: Tasks 9 e 10 (`IndexInfo::{ttl_seconds, partial}`, `describe_table`); Task 1
  (`english_run`, `rerun_in_english`).
- Produces (decisão 7):
  - `schema_lines`: com `self.kind_of(&key.conn) == Some(DriverKind::Mongodb)`, as pastas são
    `[FolderKind::Columns, FolderKind::Indexes]` e a de colunas se chama `Msg::FolderFields`.
  - `folder_leaves` (Indexes): depois de ` unique`, ` TTL {secs}s` (`Msg::IndexTtl`, arg
    `secs`) e ` partial` (`Msg::IndexPartial`).
  - `Msg::FolderFields` en `"fields"`, pt-BR `"campos"`; `Msg::IndexTtl` en e pt-BR
    `"TTL {secs}s"`; `Msg::IndexPartial` en `"partial"`, pt-BR `"parcial"`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/ui/db_tree.rs (helpers `info` e `labels` dos testes vizinhos)
fn mongo_conn() -> ConnectionConfig {
    ConnectionConfig {
        id: "m1".into(),
        name: "Mongo".into(),
        group: None,
        kind: DriverKind::Mongodb,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        params: ConnectionParams::Network {
            host: "db".into(),
            port: 27017,
            user: String::new(),
            database: None,
            password: Default::default(),
            tls: Default::default(),
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo: None,
        },
    }
}

#[test]
fn mongo_tables_have_fields_and_indexes() {
    i18n::init(Locale::PtBr);
    let key = MetaKey::new("m1", None);
    let mut tree = DbTree::default();
    let mut cache = MetadataCache::default();
    tree.set_connections(&[mongo_conn()]);
    cache.apply(&key, 0, MetadataResponse::Schemas(vec![SchemaInfo { name: "main".into() }]));
    cache.apply(&key, 0, MetadataResponse::Tables {
        schema: "main".into(),
        tables: vec![info("orders", TableType::Table)],
    });
    let field = |name: &str, ty: &str, pk: bool| ColumnInfo {
        name: name.into(), type_name: ty.into(), nullable: !pk, primary_key: pk, generated: false,
    };
    let index = |name: &str, cols: &[&str], unique, ttl_seconds, partial| IndexInfo {
        name: name.into(),
        columns: cols.iter().map(|c| c.to_string()).collect(),
        unique, ttl_seconds, partial,
    };
    cache.apply(&key, 0, MetadataResponse::Table(TableDetail {
        table: info("orders", TableType::Table),
        columns: vec![field("_id", "objectId", true), field("end.cidade", "string|null", false)],
        indexes: vec![
            index("_id_", &["_id"], true, None, false),
            index("ttl", &["criado -1"], false, Some(3600), false),
            index("st", &["status", "total -1"], false, None, true),
        ],
        foreign_keys: vec![],
    }));
    let node = |folder: Option<FolderKind>| {
        let (conn, database, schema, table) = ("m1".to_string(), None, "main".to_string(), "orders".to_string());
        match folder {
            None => NodeKey::Table { conn, database, schema, table },
            Some(folder) => NodeKey::Folder { conn, database, schema, table, folder },
        }
    };
    let schema = NodeKey::Schema { conn: "m1".into(), database: None, schema: "main".into() };
    for k in [NodeKey::Conn("m1".into()), schema, node(None),
              node(Some(FolderKind::Columns)), node(Some(FolderKind::Indexes))] {
        assert_eq!(tree.toggle(&k, &cache), None);
    }
    let rows = tree.rows(&cache);
    let below: Vec<(&str, &str)> = rows.iter()
        .skip_while(|r| r.label != "orders")
        .skip(1)
        .map(|r| (r.label.as_str(), r.icon))
        .collect();
    assert_eq!(below, [
        ("campos", ""),
        ("_id  objectId", "🔑"),
        ("end.cidade  string|null", ""),
        ("índices", ""),
        ("_id_ (_id) unique", ""),
        ("ttl (criado -1) TTL 3600s", ""),
        ("st (status, total -1) parcial", ""),
    ]);
}
```

(Os ícones das pastas e das linhas de índice são os de hoje; se a pasta tiver ícone próprio
na branch, o teste usa o que `rows` dá para a pasta de colunas do SQL. O rótulo `unique` vem
de `Msg::IndexUnique`, que hoje é "unique" nos dois idiomas.)

```rust
// tests/mongo_tree_flow.rs
const FIELDS: &str = "[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
    host = \"fake://mongo_tree_fields\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n";

#[test]
fn mongo_tree_fields_snapshot() {
    let english = common::screen::english_run("MONGO_TREE_FIELDS_EN");
    register_fake_docs(
        FakeDocs::new("fake://mongo_tree_fields")
            .collection("loja", "pedidos", vec![
                bson::doc! {"_id": 1, "cliente": {"nome": "Ana"}, "itens": [{"sku": "a"}]},
                bson::doc! {"_id": 2, "cliente": {"nome": "Bia"}, "itens": []},
            ])
            .indexes("loja", "pedidos", vec![
                bson::doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"},
                bson::doc! {"v": 2, "key": {"cliente.nome": 1}, "name": "cliente.nome_1", "unique": true},
            ]),
    );
    let mut t = TestApp::with_connections_toml(FIELDS);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter); // the connection
    screen_until(&mut t, "loja");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter); // loja
    screen_until(&mut t, "pedidos");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter); // pedidos: its description loads
    let (fields, indexes) = if english { ("fields", "indexes") } else { ("campos", "índices") };
    screen_until(&mut t, indexes);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter); // fields
    screen_until(&mut t, "cliente.nome  string");
    for _ in 0..5 {
        t.plain(KeyCode::Down); // _id, cliente, cliente.nome, itens, itens[].sku
    }
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter); // indexes
    screen_until(&mut t, "cliente.nome_1 (cliente.nome) unique");
    let screen = t.screen_sized(80, 24);
    for line in [fields, "_id  int", "cliente  object", "itens[].sku  string", indexes, "_id_ (_id) unique"] {
        assert!(screen.contains(line), "{line}:\n{screen}");
    }
    assert!(!screen.contains("chaves") && !screen.contains("keys"), "{screen}");
    if english {
        insta::assert_snapshot!("tree_fields_en_80x24", screen);
        return;
    }
    insta::assert_snapshot!("tree_fields_80x24", screen);
    common::screen::rerun_in_english("MONGO_TREE_FIELDS_EN", "mongo_tree_fields_snapshot");
}
```

(As linhas de campo seguem a decisão 1: `_id  int`, `cliente  object`, `cliente.nome  string`,
`itens  array`, `itens[].sku  string`. A Task 1 deixa `english_run` e `rerun_in_english` em
`tests/common/screen.rs`.)

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib mongo_tables_have && cargo test --test mongo_tree_flow`
Expected: FAIL; os dois snapshots novos aparecem para revisão.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo e revisar os snapshots**

Run: `cargo test`
Expected: PASS. `cargo insta review`: só os dois snapshots novos, com as pastas
`campos`/`índices` (`fields`/`indexes`) e as linhas descritas; `tree_80x24` e os da árvore
SQL e de ícones não mudam.

- [ ] **Step 5: Commit**

```bash
git add src/ui/db_tree.rs src/i18n.rs tests/mongo_tree_flow.rs tests/snapshots/mongo_tree_flow__tree_fields_*
git commit -m "feat(tree): MongoDB fields and indexes in the Databases panel"
```

### Task 12: autocomplete do shell, puro

**Files:**
- Create: `src/mongo/methods.rs`, `src/mongo/complete.rs`
- Modify: `src/mongo/mod.rs` (`pub mod methods; pub mod complete;`), `src/db/mongo/engine/mod.rs`
  (teste)
- Test: `src/mongo/complete.rs`, `src/db/mongo/engine/mod.rs`

**Interfaces:**
- Consumes: `mongo::{tokenize, split_statements}`; `metadata::Catalog`;
  `sql::complete::{Completion, Item, ItemKind, Insertion, MetaStatus, MAX_ITEMS}`;
  `fuzzy::Matcher`.
- Produces (`crate::mongo::methods`, decisão 12), em ordem de bytes (a do erro de método
  inexistente):

```rust
pub const DATABASE: &[&str] = &["adminCommand", "aggregate", "createCollection", "createView",
    "dropDatabase", "getCollection", "getCollectionInfos", "getCollectionNames", "getName",
    "getSiblingDB", "runCommand", "stats"];
pub const COLLECTION: &[&str] = &["aggregate", "bulkWrite", "count", "countDocuments",
    "createIndex", "createIndexes", "deleteMany", "deleteOne", "distinct", "drop", "dropIndex",
    "dropIndexes", "estimatedDocumentCount", "find", "findOne", "findOneAndDelete",
    "findOneAndReplace", "findOneAndUpdate", "getFullName", "getIndexes", "getName",
    "insertMany", "insertOne", "renameCollection", "replaceOne", "stats", "updateMany",
    "updateOne"];
pub const FIND_CURSOR: &[&str] = &["batchSize", "count", "forEach", "hasNext", "hint", "limit",
    "map", "maxTimeMS", "next", "pretty", "project", "projection", "skip", "sort", "toArray"];
pub const AGGREGATE_CURSOR: &[&str] = &["batchSize", "forEach", "hasNext", "hint", "map",
    "maxTimeMS", "next", "pretty", "toArray"];
/// The cursor methods that return the cursor itself.
pub const CURSOR_CHAIN: &[&str] = &["batchSize", "hint", "limit", "maxTimeMS", "pretty",
    "project", "projection", "skip", "sort"];
/// The shell's global functions.
pub const GLOBALS: &[&str] = &["BinData", "ISODate", "MaxKey", "MinKey", "NumberDecimal",
    "NumberInt", "NumberLong", "ObjectId", "Timestamp", "UUID", "print", "printjson"];
```

  O teste do motor é a autoridade: se o prelúdio da branch tiver outra lista, as constantes
  seguem o prelúdio.
- Produces (`crate::mongo::complete`, decisões 11 a 15):

```rust
/// What fits at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// Nothing (inside a string or comment, after an unknown value, a declaration...).
    None,
    /// A global name: `db` and the shell's functions; `use` and `show` too at
    /// `statement_start`.
    Global { statement_start: bool },
    /// After `db.` (`database: None`, the tab's) or `db.getSiblingDB("x").` (`Some("x")`):
    /// collections and database methods.
    Database { database: Option<String> },
    /// After a collection: collection methods.
    Collection,
    /// After a call that returns a cursor: its methods.
    Cursor { aggregate: bool },
    /// After `use `: databases.
    UseDatabase,
    /// After `show `: what `show` takes.
    Show,
}

/// The cursor's context in a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub want: Want,
    /// The name typed before the cursor.
    pub prefix: String,
    /// Byte of the source where that name starts (what accepting replaces from).
    pub start: usize,
    /// Byte where the name around the cursor ends (what `Tab` replaces to).
    pub word_end: usize,
}

impl Context {
    /// Whether some name fits (`want` is not `None`).
    pub fn fits(&self) -> bool;
    /// The database the context lists the collections of when it names one
    /// (`getSiblingDB("x").`).
    pub fn named_database(&self) -> Option<&str>;
}

/// The most calls and members walked back from the cursor (deeper chains get nothing).
pub const MAX_CHAIN: usize = 32;

/// The context at byte `cursor` of `src` (any text around the statement, as the editor's
/// window gives it).
pub fn analyze(src: &str, cursor: usize) -> Context;

/// Everything [`complete`] reads.
pub struct Request<'a> {
    pub context: &'a Context,
    /// The tab's metadata, if it has a connection.
    pub catalog: Option<&'a Catalog<'a>>,
    /// The database `db` points at in the tab.
    pub database: &'a str,
    /// `Ctrl+Space`: globals need no typed character.
    pub manual: bool,
}

/// The ranked list, with the state of the metadata it needs.
pub fn complete(req: &Request) -> Completion;
```

  `analyze`: o statement é o último de `split_statements(&format!("{}_", &src[..cursor]))` (um
  caractere de nome no lugar do cursor, para um prefixo vazio formar token e a regra de divisão
  da 2a decidir se o cursor começou um statement novo); se o `_` cair dentro de um token de
  string, comentário ou regex → `Want::None`. Para trás, pelos tokens significativos antes do
  prefixo, um analisador recursivo (até `MAX_CHAIN`) reconhece: `db` (sem `.` antes);
  `<receptor>.<nome>` (coleção, ou coleção com ponto quando o receptor já é coleção e o nome
  não é método dela); `<receptor>["texto"]`; `<receptor>.<método>(…)` com o `(` casado contando
  parênteses, colchetes e chaves, e o argumento de `getSiblingDB`/`getCollection` só quando é
  uma string literal sem barra invertida. `use`/`show` são o único token antes do prefixo. Um
  prefixo sem `.` antes é `Global` depois de nada (`statement_start`), de `(`, `,`, `[`, `{`,
  `:`, `;`, operador ou `return`; depois de outra coisa, `None`. Com `Want::None`, `prefix` é
  vazio e `start == word_end == cursor` (nada a substituir).
  `complete`: status `Loading`/`Failed`/`NeedsLogin`/`Ready` pelo `Catalog::state` do database
  listado (o da aba ou o de `named_database`) nos contextos `Database`; em `UseDatabase`,
  `Loading` até `schemas_listed()`; nos outros, `Ready`.

- [ ] **Step 1: Escrever os testes que falham**

```rust
/// `src` with `|` marking the cursor.
fn at(src: &str) -> Context {
    let cursor = src.find('|').unwrap();
    analyze(&src.replacen('|', "", 1), cursor)
}

#[test]
fn contexts_at_the_cursor() {
    use Want::*;
    let db = |d: Option<&str>| Database { database: d.map(str::to_owned) };
    for (src, want, prefix) in [
        ("db.|", db(None), ""),
        ("db.pe|", db(None), "pe"),
        ("db.pedidos.f|", Collection, "f"),
        ("db.pedidos\n  .find({a: 1})\n  .so|", Cursor { aggregate: false }, "so"),
        ("db.c.aggregate([]).|", Cursor { aggregate: true }, ""),
        ("db.c.find().sort({a: 1}).limit(5).|", Cursor { aggregate: false }, ""),
        ("db.c.findOne().|", None, ""),
        ("db.c.find.|", None, ""),
        ("db.getSiblingDB('loja').|", db(Some("loja")), ""),
        ("db.getSiblingDB(\"loja\").pedidos.|", Collection, ""),
        ("db.getCollection('a-b').|", Collection, ""),
        ("db['a b'].|", Collection, ""),
        ("db.a.b.|", Collection, ""),
        ("use lo|", UseDatabase, "lo"),
        ("show c|", Show, "c"),
        ("d|", Global { statement_start: true }, "d"),
        ("x = d|", Global { statement_start: false }, "d"),
        ("db.c.find()\ndb.|", db(None), ""),
        ("const x = 1; db.|", db(None), ""),
        ("db.c.find({a: 'db.|'})", None, ""),
        ("// db.|", None, ""),
        ("var |", None, ""),
        ("obj.|", None, ""),
        ("foo.db.|", None, ""),
    ] {
        let c = at(src);
        assert_eq!((c.want, c.prefix.as_str()), (want, prefix), "{src:?}");
    }
    let deep = format!("db.c.find(){}.|", ".sort({})".repeat(MAX_CHAIN + 1));
    assert_eq!(at(&deep).want, Want::None);
}

#[test]
fn ranges_for_enter_and_tab() {
    let c = at("db.ped|idos.find()");
    assert_eq!((c.start, c.word_end, c.prefix.as_str()), (3, 10, "ped"));
    let none = at("db.c.find({a: 'x|y'})");
    assert_eq!((none.want, none.prefix.as_str(), none.start, none.word_end), (Want::None, "", 15, 15));
}

/// A catalog where database `test` lists `pedidos`, `a-b`, `stats`, `c.sub`, `c.find`,
/// `then` and the view `vw`, and the databases `loja` and `test` are listed (`loja` never
/// loaded).
fn catalog_fixture() -> (MetadataCache, MetaKey, Vec<String>) {
    let key = MetaKey::new("m1", None);
    let mut cache = MetadataCache::default();
    let schemas = ["loja", "test"].map(|name| SchemaInfo { name: name.into() }).to_vec();
    assert!(cache.apply(&key, 0, MetadataResponse::Schemas(schemas)));
    let table = |name: &str, kind| TableInfo { schema: "test".into(), name: name.into(), kind, partition_of: None };
    let mut tables: Vec<TableInfo> = ["pedidos", "a-b", "stats", "c.sub", "c.find", "then"]
        .into_iter()
        .map(|n| table(n, TableType::Table))
        .collect();
    tables.push(table("vw", TableType::View));
    cache.set_schema_state(&key, "test", LoadState::Pending);
    assert!(cache.apply(&key, 0, MetadataResponse::Tables { schema: "test".into(), tables }));
    // Names only (Task 13 adds `set_tables_only`): mark the schema loaded by hand.
    cache.set_schema_state(&key, "test", LoadState::Loaded);
    (cache, key, vec!["test".to_string()])
}

fn labels(c: &Completion) -> Vec<(&str, char)> {
    c.items.iter().map(|i| (i.label.as_str(), i.kind.letter())).collect()
}

fn text(c: &Completion, label: &str) -> (String, usize) {
    match &c.items.iter().find(|i| i.label == label).unwrap().insertion {
        Insertion::Text { text, cursor } => (text.clone(), *cursor),
        other => panic!("{other:?}"),
    }
}

#[test]
fn candidates_for_each_context() {
    let (cache, key, path) = catalog_fixture();
    let cat = Catalog::new(&cache, &key, Some(&path));
    let run = |src: &str, manual: bool| {
        let ctx = at(src);
        complete(&Request { context: &ctx, catalog: Some(&cat), database: "test", manual })
    };
    let c = run("db.|", false);
    assert_eq!(c.status, MetaStatus::Ready);
    assert_eq!(&labels(&c)[..7], [("a-b", 't'), ("c.find", 't'), ("c.sub", 't'), ("pedidos", 't'),
                                   ("stats", 't'), ("then", 't'), ("vw", 'v')]);
    assert!(labels(&c).contains(&("getSiblingDB", 'f')));
    assert_eq!(text(&run("db.c.f|", false), "find"), ("find()".into(), 5));
    let cursor: Vec<_> = labels(&run("db.c.find().|", false)).into_iter().map(|l| l.0).collect();
    assert_eq!(cursor, methods::FIND_CURSOR);
    let agg: Vec<_> = labels(&run("db.c.aggregate([]).|", false)).into_iter().map(|l| l.0).collect();
    assert_eq!(agg, methods::AGGREGATE_CURSOR);
    assert_eq!(labels(&run("use |", true)), [("loja", 's'), ("test", 's')]);
    assert_eq!(labels(&run("show |", true)).len(), 4);
    assert_eq!(labels(&run("Obj|", false)), [("ObjectId", 'f')]);
    assert!(run("|", false).items.is_empty(), "globals need a typed char");
    let globals: Vec<_> = labels(&run("|", true)).into_iter().map(|l| l.0).take(4).collect();
    assert_eq!(globals, ["db", "show", "use", "BinData"], "db, then use and show, then functions");
    assert!(labels(&run("db.c.fnd|", false)).contains(&("find", 'f')), "fuzzy after a dot");
    let sib = at("db.getSiblingDB('loja').|");
    assert_eq!(sib.named_database(), Some("loja"));
    let c = complete(&Request { context: &sib, catalog: Some(&cat), database: "test", manual: false });
    assert_eq!(c.status, MetaStatus::Loading);
}

#[test]
fn collection_names_insert_as_runnable_code() {
    let (cache, key, path) = catalog_fixture();
    let cat = Catalog::new(&cache, &key, Some(&path));
    let ctx = at("db.|");
    let c = complete(&Request { context: &ctx, catalog: Some(&cat), database: "test", manual: false });
    assert_eq!(text(&c, "pedidos").0, "pedidos");
    assert_eq!(text(&c, "c.sub").0, "c.sub");
    assert_eq!(text(&c, "a-b").0, "getCollection(\"a-b\")");
    assert_eq!(text(&c, "stats").0, "getCollection(\"stats\")", "the collection, not the method");
    assert_eq!(text(&c, "c.find").0, "getCollection(\"c.find\")", "`db.c.find` is the method");
    assert_eq!(text(&c, "then").0, "getCollection(\"then\")", "`db.then` is undefined");
}
```

```rust
// src/db/mongo/engine/mod.rs — a lista do erro de método inexistente é a de `mongo::methods`
#[tokio::test(flavor = "multi_thread")]
async fn method_lists_match_the_shell() {
    /// The names a "not a method" message lists: the text after its last ": ", split on ", ".
    fn listed(msg: &Bson) -> Vec<String> {
        let text = msg.as_str().expect("a message");
        let names = &text[text.rfind(": ").expect("a list") + 2..];
        names.split(", ").map(str::to_owned).collect()
    }
    let e = engine("fake://engine-methods", Policy::ReadsOnly);
    for (js, want) in [
        ("db.zz()", methods::DATABASE),
        ("db.c.zz()", methods::COLLECTION),
        ("db.c.find().zz()", methods::FIND_CURSOR),
        ("db.c.aggregate([]).zz()", methods::AGGREGATE_CURSOR),
    ] {
        let msg = scalar(&e, &format!("try {{ {js} }} catch (e) {{ e.message }}"), 1).await;
        assert_eq!(listed(&msg), want, "{js}");
    }
    for g in methods::GLOBALS {
        assert_eq!(scalar(&e, &format!("typeof {g}"), 2).await, Bson::String("function".into()), "{g}");
    }
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- mongo::complete method_lists_match`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/mongo src/db/mongo/engine/mod.rs
git commit -m "feat(mongo): context and candidates for MongoDB shell completion"
```

### Task 13: o autocomplete do Mongo no editor

**Files:**
- Modify: `src/app/completion/keys.rs`, `src/app/completion/meta.rs`, `src/metadata.rs`,
  `tests/mongo_flow.rs`, `tests/complete_bench.rs`, `docs/en/guides/autocomplete-snippets.md`,
  `docs/pt-BR/guides/autocomplete-snippets.md`
- Test: `src/metadata.rs`, `tests/completion_flow.rs`, `tests/mongo_flow.rs`

**Interfaces:**
- Consumes: Task 12 (`mongo::complete::{analyze, complete, Context, Request}`), Task 10
  (`db::mongo::DEFAULT_DATABASE`).
- Produces:
  - `src/metadata.rs` (decisão 9): `MetadataCache::set_tables_only(&mut self, key: &MetaKey)`
    (o `ConnMeta` da chave ganha `tables_only: bool`; um `clear` o apaga); o estado de um schema
    de uma chave assim vira `Loaded` quando as tabelas chegam (`Arrived` checa só `tables`).
  - `src/app/completion/meta.rs`: `fn catalog_from_tab(&self, conn: &str) -> bool` (MySQL,
    MariaDB, MongoDB), usado por `completion_catalog`, `load_key`, `completion_answer` e
    `refresh_completion`; `completion_catalog` de uma aba Mongo cai em `DEFAULT_DATABASE` por
    último (decisão 10); `ask_schema` numa conexão Mongo chama `set_tables_only` e pede só
    `Tables`.
  - `src/app/completion/keys.rs`:

```rust
/// What the cursor's statement says, per language.
enum Analysis {
    Sql { context: Context, dialect: Dialect },
    Mongo(crate::mongo::complete::Context),
}

struct Analyzed {
    analysis: Analysis,
    /// What `Enter` replaces (chars of the buffer).
    enter: Range<usize>,
    /// What `Tab` replaces.
    tab: Range<usize>,
    cursor: usize,
}

impl Analyzed {
    /// Whether some kind of name fits at the cursor.
    fn fits(&self) -> bool;
    /// The name typed before the cursor.
    fn typed(&self) -> &str;
}
```

    `analyze_at` compartilha a janela, a seleção e a conversão de bytes para chars entre as
    linguagens; no Mongo chama `mongo::complete::analyze(&text, cut)` e converte
    `start..cut` e `start..word_end`. `compute_completion` no Mongo chama
    `mongo::complete::complete` com o database do caminho do catálogo, e os schemas a carregar
    são o `named_database` quando listado e não `Loaded`. `open_list` e `refresh_list` usam
    `fits()`/`typed()`. Snippets continuam só SQL (`expand_typed_snippet` volta `false` fora de
    `Analysis::Sql`).

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/metadata.rs
#[test]
fn tables_only_keys_load_with_their_tables() {
    let key = MetaKey::new("m", None);
    let mut c = MetadataCache::default();
    c.set_tables_only(&key);
    c.set_schema_state(&key, "test", LoadState::Pending);
    c.apply(&key, 0, MetadataResponse::Tables { schema: "test".into(), tables: vec![] });
    assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Loaded));
    let generation = c.refresh(&key);
    assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Pending));
    c.apply(&key, generation, MetadataResponse::Tables { schema: "test".into(), tables: vec![] });
    assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Loaded));
    // Any other key still waits for its columns and foreign keys.
    let sql = MetaKey::new("p", None);
    c.set_schema_state(&sql, "public", LoadState::Pending);
    c.apply(&sql, 0, MetadataResponse::Tables { schema: "public".into(), tables: vec![] });
    assert_eq!(c.schema_state(&sql, "public"), Some(&LoadState::Pending));
}
```

```rust
// tests/completion_flow.rs (helpers `later`, `text`, `list`, `labels`, `selected_label`,
// `ctrl_space`, `count`, `tables`, `loaded`, `run_text`, `ok_entries` que já existem)
use databasetui::db::testing::{register_fake_docs, FakeDocs};

/// A MongoDB connection `f1` with no database of its own.
fn mongo_toml(host: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"mongo\"\nkind = \"mongodb\"\nhost = \"{host}\"\n\
         port = 27017\nuser = \"\"\npassword = \"none\"\n"
    )
}

/// An app on [`mongo_toml`] whose session restores one empty console on `f1`, on
/// `database` when given (none: the tab never chose one).
fn mongo_tab(host: &str, database: Option<&str>) -> TestApp {
    let database = database.map(|d| format!("database = \"{d}\"\n")).unwrap_or_default();
    let session = format!(
        "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
         [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\n{database}text = \"\"\n"
    );
    let t = TestApp::with_connections_toml(&mongo_toml(host)).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("f1"));
    t
}

fn mongo_key() -> MetaKey {
    MetaKey::new("f1", None)
}

fn cursor_col(t: &TestApp) -> usize {
    t.app.tabs().active().buffer.cursor().col
}

/// The labels of the open list, from inside `pump_until`.
fn labels_of(app: &App) -> Vec<String> {
    app.tabs().active().completion.as_ref()
        .map(|l| l.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn mongo_completion_lists_collections_and_methods() {
    let host = "fake://mongo_completion_lists_collections_and_methods";
    register_fake_docs(FakeDocs::new(host).collection("test", "pedidos", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.");
    t.app.poll_timers(later());
    t.pump_until("the collections", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("pedidos")
    });
    assert!(labels(&t).contains(&"getSiblingDB".to_string()), "{:?}", labels(&t));
    t.type_str("pe");
    assert_eq!(selected_label(&t).as_deref(), Some("pedidos"));
    t.plain(KeyCode::Enter);
    assert_eq!((text(&t), cursor_col(&t)), ("db.pedidos".to_string(), 10));
    t.type_str(".fi");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("find"));
    t.plain(KeyCode::Enter);
    assert_eq!((text(&t), cursor_col(&t)), ("db.pedidos.find()".to_string(), 16));
    t.plain(KeyCode::End);
    t.type_str(".so");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("sort"));
    t.plain(KeyCode::Enter);
    assert_eq!((text(&t), cursor_col(&t)), ("db.pedidos.find().sort()".to_string(), 23));
}

#[test]
fn accepting_an_odd_collection_name_runs() {
    let host = "fake://accepting_an_odd_collection_name_runs";
    register_fake_docs(FakeDocs::new(host).collection("test", "a-b", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.a");
    t.app.poll_timers(later());
    t.pump_until("the collection", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("a-b")
    });
    t.plain(KeyCode::Enter);
    let written = "db.getCollection(\"a-b\")";
    assert_eq!((text(&t), cursor_col(&t)), (written.to_string(), written.len()));
    t.type_str(".find()");
    assert_eq!(text(&t), format!("{written}.find()"));
    t.plain(KeyCode::F(5));
    t.pump_until("the row", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
}

#[test]
fn mongo_completion_loads_names_only() {
    let host = "fake://mongo_completion_loads_names_only";
    let server = register_fake(DriverKind::Mongodb, FakeBehaviour::new(host).tables("test", &["pedidos"]));
    let mut t = mongo_tab(host, None);
    let key = mongo_key();
    t.type_str("db.");
    ctrl_space(&mut t);
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
    let tab = t.app.tabs().active().id;
    assert_eq!(t.app.completion_catalog(tab), Some((key.clone(), Some(vec!["test".to_string()]))));
    t.pump_until("the list", TIMEOUT, |a| labels_of(a).contains(&"pedidos".to_string()));
    assert_eq!(count(&server, &tables("test")), 1);
    let requests = server.metadata_requests();
    assert!(
        !requests.iter().any(|r| matches!(r,
            MetadataRequest::Columns { .. } | MetadataRequest::ForeignKeys { .. } | MetadataRequest::SearchPath)),
        "{requests:?}"
    );
}

#[test]
fn mongo_use_lists_databases() {
    let host = "fake://mongo_use_lists_databases";
    register_fake_docs(FakeDocs::new(host)
        .collection("loja", "a", vec![bson::doc! {"_id": 1}])
        .collection("test", "b", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("use ");
    ctrl_space(&mut t);
    t.pump_until("the databases", TIMEOUT, |a| labels_of(a) == ["loja", "test"]);
    assert!(list(&t).unwrap().items.iter().all(|i| i.kind == ItemKind::Schema));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "use loja");
}

#[test]
fn sibling_database_collections_load_quietly() {
    let host = "fake://sibling_database_collections_load_quietly";
    let server = register_fake_docs(FakeDocs::new(host)
        .collection("test", "a", vec![bson::doc! {"_id": 1}])
        .collection("loja", "clientes", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.getSiblingDB('loja').");
    t.app.poll_timers(later());
    t.pump_until("loja's collections", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("clientes")
    });
    assert!(server.ops().contains(&"listCollections loja".to_string()));
    assert!(!labels(&t).contains(&"a".to_string()), "not the tab's database");
    assert!(t.app.modal().is_none(), "loaded quietly");
}

#[test]
fn mongo_ddl_refreshes_completion() {
    // `FakeExec::Ddl` stands in for stage 3's first MongoDB DDL (decision 23).
    let host = "fake://mongo_ddl_refreshes_completion";
    let server = register_fake(
        DriverKind::Mongodb,
        FakeBehaviour::new(host)
            .tables("test", &["pedidos"])
            .respond("db.createCollection('x')", FakeExec::Ddl),
    );
    let mut t = mongo_tab(host, None);
    let key = mongo_key();
    t.type_str("db.");
    ctrl_space(&mut t);
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
    assert_eq!(count(&server, &tables("test")), 1);
    run_text(&mut t, "db.createCollection('x')");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "db.createCollection('x')") == 1);
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("test")) == 2 && loaded(a, &key, "test")
    });
    assert!(!server.metadata_requests().contains(&MetadataRequest::SearchPath));
}

#[test]
fn typing_db_dot_before_names_arrive_opens_when_they_do() {
    let host = "fake://typing_db_dot_before_names_arrive_opens_when_they_do";
    let hold = Arc::new(Notify::new());
    register_fake(
        DriverKind::Mongodb,
        FakeBehaviour::new(host).meta_hold(hold.clone()).tables("test", &["pedidos"]),
    );
    let mut t = mongo_tab(host, None);
    let started = Instant::now();
    t.type_str("db.");
    t.app.poll_timers(later());
    assert!(started.elapsed() < Duration::from_millis(500), "typing never waits");
    assert_eq!(text(&t), "db.");
    // The database methods show at once; the collections are still loading.
    let open = list(&t).expect("the list opens with the methods");
    assert_eq!(open.status, MetaStatus::Loading);
    assert!(labels(&t).contains(&"getName".to_string()));
    assert!(!labels(&t).contains(&"pedidos".to_string()));
    // Let every answer through, one per signal: the collections join the open list.
    let deadline = Instant::now() + TIMEOUT;
    while labels(&t).first().map(String::as_str) != Some("pedidos") {
        assert!(Instant::now() < deadline, "the names never came: {:?}", labels(&t));
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
    assert_eq!(list(&t).unwrap().status, MetaStatus::Ready);
}
```

```rust
// tests/mongo_flow.rs — `runs_without_parameters_completion_or_confirmation` is renamed
// `runs_without_parameters_snippets_or_confirmation`; its first lines become:
let mut t = app();
t.type_str("db.");
t.key(KeyCode::Char(' '), KeyModifiers::CONTROL);
t.pump_until("the list", TIMEOUT, |a| a.tabs().active().completion.is_some());
t.plain(KeyCode::Esc);
assert!(t.app.tabs().active().completion.is_none());
// No snippets: `sel` stays what was typed. (From here on, unchanged.)
```

(O `app()` de `mongo_flow.rs` abre o editor fora do modo vim, onde `Esc` fecha a lista.)

```rust
// tests/complete_bench.rs (decision 24): ignored, release, the same 5 ms budget per list.
#[test]
#[ignore = "time budget; run in release with --ignored"]
fn mongo_ten_thousand_lines_under_budget() {
    let key = MetaKey::new("m", None);
    let mut cache = MetadataCache::default();
    cache.set_tables_only(&key);
    cache.set_schema_state(&key, "test", LoadState::Pending);
    let tables = (0..10_000)
        .map(|i| TableInfo { schema: "test".into(), name: format!("c{i:05}"), kind: TableType::Table, partition_of: None })
        .collect();
    assert!(cache.apply(&key, 0, MetadataResponse::Tables { schema: "test".into(), tables }));
    let path = vec!["test".to_string()];
    let cat = Catalog::new(&cache, &key, Some(&path));
    let script = "db.c00042.find({a: 1})\n".repeat(10_000);
    let mut over = Vec::new();
    for tail in ["db.", "db.c0004", "db.c00042.f", "db.c00042.find()."] {
        let src = format!("{script}{tail}");
        let start = Instant::now();
        let ctx = analyze(&src, src.len());
        let list = complete(&Request { context: &ctx, catalog: Some(&cat), database: "test", manual: false });
        let took = start.elapsed();
        eprintln!("mongo {tail:?}: {} items in {took:.3?}", list.items.len());
        assert!(!list.items.is_empty(), "{tail}");
        if took > Duration::from_millis(5) {
            over.push(format!("mongo {tail:?}: {took:.3?}"));
        }
    }
    assert!(over.is_empty(), "over budget: {over:?}");
}
```

Run (release): `cargo test --release --test complete_bench -- --ignored --nocapture`; fora do
orçamento, vale o plano B da decisão 24.

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib tables_only && cargo test --test completion_flow -- mongo sibling typing_db_dot accepting_an_odd && cargo test --test mongo_flow`
Expected: FAIL.

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Documentar**

`docs/en/guides/autocomplete-snippets.md`, em "What it suggests", uma subseção nova no fim:

```markdown
### MongoDB

On a MongoDB connection the list follows the shell: after `db.`, the collections of the
tab's database and the database methods; after a collection, its methods; after `find(...)`,
`aggregate(...)` and the cursor methods that chain (`sort`, `limit`, ...), the cursor's
methods; after `use `, the databases; at the start of a statement, `db`, `use`, `show` and the
shell's functions (`ObjectId`, `ISODate`, `print`, ...). A collection whose name is not a plain
JavaScript name (`order-items`, or one named like a method, such as `stats`) is written as
`db.getCollection("order-items")`. Only collection names load in the background; fields and
`$` operators inside filters and pipelines come in a later version, and MongoDB has no
snippets yet.
```

`docs/pt-BR/guides/autocomplete-snippets.md`, mesma posição, título `### MongoDB`:

```markdown
### MongoDB

Numa conexão MongoDB a lista segue o shell: depois de `db.`, as coleções do banco da aba e os
métodos de banco; depois de uma coleção, os métodos dela; depois de `find(...)`,
`aggregate(...)` e dos métodos de cursor que encadeiam (`sort`, `limit`, ...), os métodos do
cursor; depois de `use `, os bancos; no começo de um statement, `db`, `use`, `show` e as
funções do shell (`ObjectId`, `ISODate`, `print`, ...). Uma coleção cujo nome não é um nome
simples de JavaScript (`itens-pedido`, ou um nome de método, como `stats`) é escrita como
`db.getCollection("itens-pedido")`. Só os nomes das coleções carregam em segundo plano; campos
e operadores `$` dentro de filtros e pipelines chegam numa versão futura, e o MongoDB ainda não
tem snippets.
```

- [ ] **Step 5: Rodar tudo**

Run: `cargo test`
Expected: PASS (inclusive `tests/docs_links.rs`: o mesmo título nos dois idiomas; e os
testes de autocomplete SQL, sem mudança).

- [ ] **Step 6: Commit**

```bash
git add src/app/completion src/metadata.rs tests/completion_flow.rs tests/mongo_flow.rs \
  tests/complete_bench.rs \
  docs/en/guides/autocomplete-snippets.md docs/pt-BR/guides/autocomplete-snippets.md
git commit -m "feat(completion): MongoDB collections, methods and databases in the editor"
```

### Task 14: estrutura contra o MongoDB 6.0 e 8.0

**Files:**
- Modify: `tests/net_mongo.rs`
- Test: `tests/net_mongo.rs` (com `DBTUI_IT=1`)

**Interfaces:**
- Consumes: Tasks 7, 9, 10; os helpers de `net_mongo.rs` (`targets`, `Scratch`, `seed`,
  `client`, `config`, `ctx`, `open_with`).
- Produces (só em `tests/net_mongo.rs`, decisão 25): `Scratch` ganha `db: String` e
  `whole: bool`; `Scratch::new` continua igual (`db = DB`, `whole = false`);
  `fn Scratch::database(t: &Target, test: &str) -> Scratch` dá um database próprio
  `dbtui_<test>_<pid>` (`names` vazio, `whole = true`) e `fn db(&self) -> &str`; o `Drop`
  apaga o database inteiro quando `whole`, senão as coleções, como hoje.

- [ ] **Step 1: Escrever os testes**

```rust
use bson::DateTime;
use mongodb::options::IndexOptions;
use mongodb::IndexModel;

/// Creates `model` on `db.coll` of `t` with the test's own client.
async fn index(t: &Target, db: &str, coll: &str, keys: Document, options: IndexOptions) {
    let model = IndexModel::builder().keys(keys).options(options).build();
    client(t).database(db).collection::<Document>(coll).create_index(model).await
        .unwrap_or_else(|e| panic!("{}: index on {coll}: {e}", t.name));
}

fn column<'a>(d: &'a TableDetail, name: &str) -> &'a ColumnInfo {
    d.columns.iter().find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name}: {:?}", d.columns))
}

fn names(columns: &[ColumnInfo]) -> Vec<&str> {
    columns.iter().map(|c| c.name.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn describe_infers_fields_and_indexes() {
    for t in targets() {
        let scratch = Scratch::new(&t, "describe");
        let name = scratch.name().to_string();
        seed(&t, &name, vec![
            doc! {"_id": 1, "email": "a@x", "end": {"cidade": "Rio"}, "itens": [{"sku": "a", "qtd": 2}],
                  "criado": DateTime::now(), "status": "pago"},
            doc! {"_id": 2, "email": "b@x", "end": null, "criado": DateTime::now(), "status": "aberto"},
        ]).await;
        index(&t, DB, &name, doc! {"email": 1}, IndexOptions::builder().unique(true).build()).await;
        index(&t, DB, &name, doc! {"criado": 1},
              IndexOptions::builder().expire_after(Duration::from_secs(3600)).build()).await;
        index(&t, DB, &name, doc! {"status": 1},
              IndexOptions::builder().partial_filter_expression(doc! {"status": "pago"}).build()).await;
        for read_only in [false, true] {
            let what = format!("{} read_only={read_only}", t.name);
            let mut s = open_with(&config(&t), None, &ctx(), read_only).await;
            let d = s.describe_table(DB, &name).await.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(d.table.kind, TableType::Table, "{what}");
            assert!(column(&d, "_id").primary_key, "{what}");
            assert_eq!(column(&d, "end").type_name, "object|null", "{what}");
            let cidade = column(&d, "end.cidade");
            assert_eq!((cidade.type_name.as_str(), cidade.nullable), ("string", true), "{what}");
            assert_eq!(column(&d, "itens[].sku").type_name, "string", "{what}");
            assert!(column(&d, "itens").nullable, "{what}");
            assert_eq!(column(&d, "criado").type_name, "date", "{what}");
            let marks: Vec<_> = d.indexes.iter()
                .map(|i| (i.name.as_str(), i.columns.join(","), i.unique, i.ttl_seconds, i.partial))
                .collect();
            assert_eq!(marks, [
                ("_id_", "_id".to_string(), true, None, false),
                ("email_1", "email".to_string(), true, None, false),
                ("criado_1", "criado".to_string(), false, Some(3600), false),
                ("status_1", "status".to_string(), false, None, true),
            ], "{what}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn views_and_schema_columns() {
    for t in targets() {
        // A database of its own: `schema_columns` reads all of it (decision 25).
        let scratch = Scratch::database(&t, "views");
        let db = scratch.db().to_string();
        let client = client(&t);
        client.database(&db).collection::<Document>("pessoas")
            .insert_many(vec![doc! {"_id": 1, "email": "a@x", "senha": "s"}]).await.unwrap();
        client.database(&db).create_collection("so_email")
            .view_on("pessoas".to_string())
            .pipeline(vec![doc! {"$project": {"email": 1}}])
            .await.unwrap();
        let mut s = open_with(&config(&t), None, &ctx(), true).await;
        let v = s.describe_table(&db, "so_email").await.unwrap_or_else(|e| panic!("{}: {e}", t.name));
        assert_eq!((v.table.kind, v.indexes.len()), (TableType::View, 0), "{}", t.name);
        assert_eq!(names(&v.columns), ["_id", "email"], "{}", t.name);
        let all = s.schema_columns(&db).await.unwrap_or_else(|e| panic!("{}: {e}", t.name));
        let got: Vec<(&str, Vec<&str>)> =
            all.iter().map(|tc| (tc.table.as_str(), names(&tc.columns))).collect();
        assert_eq!(got, [("pessoas", vec!["_id", "email", "senha"]), ("so_email", vec!["_id", "email"])],
                   "{}", t.name);
        // Nothing was written.
        let pessoas = client.database(&db).collection::<Document>("pessoas");
        assert_eq!(pessoas.count_documents(doc! {}).await.unwrap(), 1, "{}", t.name);
        let mut listed: Vec<String> = client.database(&db).list_collection_names().await.unwrap()
            .into_iter().filter(|n| !n.starts_with("system.")).collect();
        listed.sort();
        assert_eq!(listed, ["pessoas", "so_email"], "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sample_size_is_honored() {
    for t in targets() {
        let scratch = Scratch::new(&t, "sample_size");
        let name = scratch.name().to_string();
        seed(&t, &name, (0..20).map(|i| doc! {"_id": i, "a": 1, format!("k{i}"): i}).collect()).await;
        let mut c = ctx();
        c.mongo.sample_size = 1;
        let mut s = open_with(&config(&t), None, &c, true).await;
        let d = s.describe_table(DB, &name).await.unwrap_or_else(|e| panic!("{}: {e}", t.name));
        let got = names(&d.columns);
        assert_eq!(got.len(), 3, "{}: {got:?}", t.name);
        assert_eq!(&got[..2], ["_id", "a"], "{}", t.name);
        assert!(got[2].starts_with('k'), "{}: {got:?}", t.name);
    }
}
```

- [ ] **Step 2: Rodar sem servidores (pulam) e com eles**

Run: `cargo test --test net_mongo` (sem `DBTUI_IT`: tudo pula)
Run: `scripts/it.sh mongo60 mongo80`
Expected: PASS nos dois. (Os testes do bastion continuam como na 2a: rodam no CI quando a
imagem do `ssh-bastion` não constrói no ambiente local.)

- [ ] **Step 3: Commit**

```bash
git add tests/net_mongo.rs
git commit -m "test: MongoDB fields, views and indexes against 6.0 and 8.0"
```

### Task 15: resíduos da revisão final da 2a

Não depende das Tasks 7 a 14 e pode rodar logo depois da Task 6; fica aqui para não mudar a
numeração do resto. Quatro correções pequenas, cada uma com o seu teste (decisões 26 a 29).

**Files:**
- Modify: `src/mongo/uri.rs` (`masked`, `masked_options`), `src/ui/modal/connection_form.rs`
  (o `Debug` à mão e o desenho do campo "Mongo options"), `src/db/mongo/engine/shell.rs`
  (`Shape`), `src/mongo/split.rs` (`split_statements`, `is_clause`, `continued_by`)
- Test: os quatro arquivos

**Interfaces:**
- Produces:
  - `uri.rs` (decisão 26): `fn secret_values(text: &str, from: usize) -> Vec<Range<usize>>`
    (privada): o valor de cada `nome=valor` que vem depois de um `?` ou de um `&` em
    `text[from..]`, até o próximo `&` ou o fim, quando `is_secret_option(nome)`. `masked`
    passa a usar `secret_values(uri, start)` (o string inteiro depois do esquema) no lugar da
    leitura só depois do último `@`; a regra da senha da user info não muda. Nova
    `pub fn masked_options(options: &str) -> String`: o mesmo, para o campo de opções
    (`k=v&k=v`, o primeiro par sem `?`), cada caractere escondido virando `•` (a contagem de
    caracteres não muda, e o cursor do campo continua no lugar).
  - `connection_form.rs` (decisão 27): o `Debug` mostra `uri::masked_options(&self.mongo_options)`;
    `body_rows` e `form_cursor` (os dois lugares onde `FormField::Uri` já passa por
    `uri::masked`) usam `uri::masked_options(&f.mongo_options)` no `FormField::MongoOptions`.
  - `shell.rs` (decisão 28): `struct Shape<'a>` com `items: &'a [Bson]` (emprestado do
    primeiro argumento, sem clone) e `list: Vec<Document>` clonado só dos documentos de
    `items`; `fn of(args: &'a [Option<Bson>]) -> Shape<'a>`. `Op::BulkWrite(shape.items)`.
  - `split.rs` (decisão 29): `split_statements` conta os `do` em profundidade zero do
    segmento ainda sem o seu `while` (`open_do: usize`, zerado a cada corte; um `while` em
    profundidade zero com `open_do > 0` o decrementa); `is_clause(src, t, open_do)` e
    `continued_by(src, t, open_do)` passam a aceitar `while` como cláusula quando
    `open_do > 0`. O doc de `split_statements` ganha a regra.

- [ ] **Step 1: Escrever os testes que falham**

```rust
// src/mongo/uri.rs
#[test]
fn masked_hides_secret_options_anywhere() {
    for (uri, want) in [
        ("mongodb://h/?password=secret&appName=x@y", "mongodb://h/?password=••••••&appName=x@y"),
        ("mongodb://h/?password=a@b", "mongodb://h/?password=•••"),
        ("mongodb://h/?appName=a@b&tlsCertificateKeyFilePassword=k",
         "mongodb://h/?appName=a@b&tlsCertificateKeyFilePassword=•"),
        ("mongodb://u:p@h/?appName=x&proxyPassword=zz", "mongodb://u:•@h/?appName=x&proxyPassword=••"),
    ] {
        assert_eq!(masked(uri), want, "{uri}");
    }
    assert_eq!(masked_options("appName=x&password=abc&w=1"), "appName=x&password=•••&w=1");
    assert_eq!(masked_options("passw"), "passw", "a name still being typed");
    assert_eq!(masked_options("PASSWORD=ab"), "PASSWORD=••");
}

// src/ui/modal/connection_form.rs (helper `mongo_form` dos testes vizinhos)
#[test]
fn secret_options_are_masked_while_typed() {
    let mut f = mongo_form();
    f.field = FormField::MongoOptions;
    f.mongo_options = "appName=x&password=hunter2".into();
    let debug = format!("{f:?}");
    assert!(!debug.contains("hunter2") && debug.contains("password=•••••••"), "{debug}");
    let rows = body_rows(&f, &Theme::default(), IconSet::None, 100);
    let drawn: String = rows.iter()
        .flat_map(|(_, line)| line.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert!(!drawn.contains("hunter2") && drawn.contains("password=•••••••"), "{drawn}");
    assert_eq!(f.mongo_options, "appName=x&password=hunter2", "only the drawing changes");
}

// src/db/mongo/engine/shell.rs (a test module of its own)
#[test]
fn shape_borrows_the_first_argument() {
    let args = vec![Some(Bson::Array(vec![Bson::Document(doc! {"a": 1}), Bson::Int32(2)]))];
    let shape = Shape::of(&args);
    let Some(Bson::Array(items)) = &args[0] else { unreachable!() };
    assert!(std::ptr::eq(shape.items, items.as_slice()), "not a copy");
    assert_eq!((shape.list.as_slice(), shape.whole_list), (&[doc! {"a": 1}][..], false));
    let filter = [Some(Bson::Document(doc! {"x": 1}))];
    let shape = Shape::of(&filter);
    assert!(shape.items.is_empty() && shape.list.is_empty() && !shape.whole_list);
    assert_eq!(shape.filter, doc! {"x": 1});
}

// src/mongo/split.rs
#[test]
fn do_while_is_one_statement() {
    let parts = |src: &str| -> Vec<String> {
        split_statements(src).into_iter().map(|r| src[r].to_string()).collect()
    };
    assert_eq!(parts("do f(); while (x)"), ["do f(); while (x)"]);
    assert_eq!(parts("do f()
while (x)
g()"), ["do f()
while (x)", "g()"]);
    assert_eq!(parts("do { a(); while (z) {} } while (x)"), ["do { a(); while (z) {} } while (x)"]);
    // A `while` that closes no `do` still starts a statement.
    assert_eq!(parts("do { f() } while (x); while (y) {}"), ["do { f() } while (x)", "while (y) {}"]);
    assert_eq!(parts("a(); while (x) {}"), ["a()", "while (x) {}"]);
    assert_eq!(parts("a()
while (x) {}"), ["a()", "while (x) {}"]);
}
```

- [ ] **Step 2: Rodar e ver falhar**

Run: `cargo test --lib -- masked_hides_secret secret_options_are_masked shape_borrows do_while_is_one`
Expected: FAIL (os três primeiros não compilam: `masked_options`, `Shape<'a>`).

- [ ] **Step 3: Implementar**

- [ ] **Step 4: Rodar tudo**

Run: `cargo test`
Expected: PASS (`debug_hides_the_uri_password`, os testes de `masked`, de classificação da
barreira e de `split_statements` da 2a continuam).

- [ ] **Step 5: Commit**

```bash
git add src/mongo/uri.rs src/ui/modal/connection_form.rs src/db/mongo/engine/shell.rs src/mongo/split.rs
git commit -m "fix(mongo): mask secret options anywhere, borrow bulkWrite items, keep do-while whole"
```

### Task 16: documentação e verificação final

**Files:**
- Modify: `docs/ARCHITECTURE.md`, `CHANGELOG.md`, `docs/en/reference/limitations.md`,
  `docs/pt-BR/reference/limitations.md`, `docs/superpowers/specs/2026-12-12-mongodb-design.md`

Conteúdo:
- `docs/ARCHITECTURE.md`: na tabela de módulos, `mongo` ganha `mongo::methods` (as listas de
  métodos do shell, uma só fonte) e `mongo::complete` (o contexto e os candidatos do
  autocomplete, puro), e `db` ganha `db::mongo::structure` (inferência de campos e índices).
  Seção nova "MongoDB (stage 2b)" depois da da 2a: a amostra (`$sample` pelo `MongoBackend`,
  barreira antes do I/O em toda operação da sessão, `maxTimeMS`, lotes de 16, `JoinSet` com 4
  em voo, uma falha de consulta deixa só aquela coleção sem campos); as regras da inferência
  (resumo da decisão 1); `describe_table` e views; o autocomplete (o `Catalog` com
  `tables_only`, o database sempre nomeado, `mongo::complete` sobre os tipos de lista de
  `sql::complete`); o caminho de `[mongodb]` (`Settings` → `App` → `ConnectContext` →
  `ConnectTarget` → `MongoSession`/`EngineLimits`); a frente SOCKS5 no `DriverBackend` e a
  limpeza dos arquivos de CA. A seção "Completion (M6)" ganha uma frase apontando para ela.
- `docs/ARCHITECTURE.md`, o texto da 2a que fica velho: em "MongoDB (stage 2a)", "an OS
  thread (8 MiB stack)" passa a "an OS thread whose stack is the configured JavaScript stack
  plus 7 MiB"; "top-level `const`/`let` become `var` of the same length first" passa a
  "top-level `const`/`let` become `var` of the same length, and a top-level `class X` becomes
  `var X = class X` (error positions mapped back)"; "Limits: 256 MiB of heap and 1 MiB of
  QuickJS stack" passa a "Limits: by default 256 MiB of heap and 1 MiB of QuickJS stack,
  set in `[mongodb]` (`memory_limit_mb`, `stack_limit_kb`)". A linha `mongo` da tabela de
  módulos troca "the top-level `const`/`let` rewrite" por "the top-level `const`/`let`/`class`
  rewrite" e ganha `mongo::methods` e `mongo::complete`; nela, `mongo::uri` ganha "and the
  masked drawing of a URI or of its options". O doc de `Engine::start` ("8 MiB stack") e o
  doc do módulo `engine` já mudaram na Task 7.
- `CHANGELOG.md`, em `[Unreleased]`, o item do MongoDB troca "and the Databases tree lists
  databases and collections" por "and the Databases tree lists databases and collections,
  with each collection's fields (inferred from a sample of its documents) and its indexes
  (unique, TTL and partial marked). Autocomplete suggests collections, methods and
  databases.", e entra um item:

```markdown
- `[mongodb]` in `config.toml`: how many documents are sampled per collection
  (`sample_size`) and the memory and stack a tab's JavaScript may use (`memory_limit_mb`,
  `stack_limit_kb`).
```

- `docs/*/reference/limitations.md`: seção `## MongoDB` (nos dois idiomas, mesmo título, antes
  de `## Autocomplete`): os campos vêm de uma amostra (um campo raro pode não aparecer; a
  amostra muda a cada carga), caminhos até 3 níveis e 100 elementos por array, um nome de
  chave com ponto aparece como caminho; nada de autocomplete de campos e operadores dentro de
  filtros por enquanto; escrita, CLI e MCP numa versão futura.
- Spec: "Status" ganha "etapa 2b implementada (data)"; notas "Emenda 2b, 2026-12-13" em §7.7
  (decisões 1, 6, 9, 11 deste plano, com o motivo de cada uma: definição de nível e de
  `nullable`, flags de índice, autocomplete só com nomes, `).` só depois de cursor) e em §7.4
  (nomes `memory_limit_mb` e `stack_limit_kb`); §13 ganha "Resolvido no plano da etapa 2b".
- Regras dos testes de documentação: os dois idiomas com os mesmos títulos; nenhum texto
  público cita outra ferramenta.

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
scripts/it.sh mongo60 mongo80
```

Expected: tudo limpo.

- [ ] **Step 3: Commit**

```bash
git add docs CHANGELOG.md
git commit -m "docs: MongoDB stage 2b (browse)"
```

## Deixado para as próximas etapas

- 2c: o CLI e o MCP leem `[mongodb]` (hoje usam os padrões); o JSON do `describe` do CLI e do
  MCP ganha `ttl_seconds` e `partial`.
- 3: o primeiro DDL do Mongo (`createCollection`, `drop`) passa por `after_ddl` →
  `refresh_completion` de verdade; o teste com a sessão roteirizada da Task 13 fica como está.
- 4: campos e operadores `$` dentro de filtros e pipelines, e nomes dentro de
  `getCollection("…")`/`getSiblingDB("…")`; decidir se o autocomplete de campos amostra o
  database inteiro (`schema_columns`) ou só as coleções citadas (decisão 9).

## Revisão do plano

- **Cobertura do spec (linha 2b de §5, §7.4, §7.7, §10, §12 decisões 7/26/28):** campos
  inferidos (Tasks 8, 10, 11), índices (9, 10, 11), `describe_table` e `schema_columns` com 4
  em paralelo (10), árvore com snapshots en/pt-BR 80x24 (11), autocomplete básico com os quatro
  contextos do spec mais `show` (12, 13), `[mongodb]` com `sample_size` e os limites do motor
  (7), amostra pela barreira sem escrita (10, 14). Itens da revisão da 2a: fake estrito (3),
  frente SOCKS5 (4), `replace_keeping_log` (2), helpers de teste (1), arquivos de CA (5),
  `class` (6), braço `Schemas` e `refresh_completion` (13); resíduos da re-revisão (15).
- **Nomes conferidos em `a0dc831`:** `engine::test_support::{engine(host, policy) -> Engine}`
  (síncrona) e `scalar(&e, js, generation) -> Bson` (`async`),
  `Settings::load -> (Settings, Option<String>)`,
  `ResultSet::{new, failed, columns, log}`, `db::types::Column { name, type_name }`,
  `MongoBackend::{open_cursor, count_documents(db, coll, filter, skip, limit, comment),
  list_indexes}`, `open_session(cfg, database, ctx, timeout, read_only)`,
  `ConnectContext::headless`, `DbError::{Query, ConnectionLost}`,
  `MetadataResponse::Tables { schema, tables }`, `ItemKind::letter`,
  `FakeDocs::{collection, view}`, `FakeDocsServer::ops`, `FakeBehaviour::tables`,
  `mongo::split::rewrite_declarations -> String` (vira `Rewritten` na Task 6),
  `engine::stack_position(stmt, stack)` (privada).
- **Consistência entre tasks:** `IndexInfo::{ttl_seconds, partial}` (9 → 10, 11),
  `MongoSettings` e `ConnectTarget::mongo` (7 → 10, 14), `sample_pipeline` (10),
  `Inference` (8 → 10), `mongo::complete::{Context, Want, Request, analyze, complete}`
  (12 → 13), `MetadataCache::set_tables_only` (13 → bench da 13), `DEFAULT_DATABASE` em
  `db::mongo` (10 → 13), `uri::masked_options` (15), `Rewritten` (6), `EngineLimits` e
  `engine_with_limits` (7).
- **Review Focus:** cada linha tem teste na task dona (8, 10, 8, 12/13, 13).
- **Proporção:** o código dos passos é teste; as implementações ficam em assinaturas e regras,
  com corpo só para o que a assinatura não decide (regras da inferência e da análise do
  autocomplete, na forma de texto).

## Revisão independente do plano

Uma revisão independente do plano (commit `61fa4d2`) deu "pronto, com correções"; a
re-revisão da 2a deixou quatro resíduos para cá. Cada achado foi conferido contra o código em
`a0dc831` antes da mudança.

Importantes:

1. **Task 8, `row("b", "long|null", false)`** contradizia a regra (a) da decisão 1 e o spec
   §7.7 (`null` no primeiro documento). Corrigido para `true`.
2. **Task 12, `ranges_for_enter_and_tab`:** `pedidos` ocupa os bytes 3..10 (fim exclusivo).
   Corrigido para `(3, 10, "ped")`; o teste também fixa o `Want::None` (achado menor 11).
3. **Task 5 quebrava `ca_bundle_adds_the_connection_ca_to_the_system_roots`**, que exige
   `modified()` igual na segunda chamada. O Step 3 troca essa checagem por: mesmo caminho,
   mesmo conteúdo e nenhum `.tmp`. O `/* the test CA … */` virou código (`test_ca`, com
   `include_str!("../../../tests/fixtures/tls/ca.pem")`, o caminho que o teste vizinho já usa).
4. **A limpeza dos arquivos de CA não alcançava o caso comum:** `remove_leftovers` só roda
   antes do primeiro túnel SSH (`remove_leftovers_once`, `src/ssh/tunnel/mod.rs`), e o arquivo
   nasce em toda conexão com TLS verificado. Decisão 19 e Task 5 refeitas:
   `remove_ca_leftovers(root)` em `socket.rs` (reexportada, o módulo é privado), chamada uma
   vez por processo (`OnceLock`) por `connect::open` antes de `ca_bundle`, no mesmo
   `spawn_blocking` (`prepare_ca_bundle`), e por `remove_leftovers`; teste
   `a_connect_without_a_tunnel_removes_stale_bundles_once`.
5. **Literais de `ConnectTarget`:** a Task 7 lista todos os que deixam de compilar
   (`src/db/mod.rs` ×4, `mysql.rs`, `postgres.rs` ×2, `net.rs`, `mongo/connect.rs`,
   `tests/sqlite_driver.rs`, este no `git add`).
6. **Regra de inserção da decisão 13:** o proxy do prelúdio (`shellProxy`) resolve `db.a.b`
   como método quando `b` é método de coleção e dá sentido próprio a
   `then`/`toString`/`toJSON`/`valueOf`. A decisão 13 ganhou as condições (c) e (d);
   `catalog_fixture` e `collection_names_insert_as_runnable_code` ganharam `c.find` e `then`.
7. **Testes só com comentário** (Task 11 ×2, Task 13 ×7, Task 14 ×3): todos escritos com as
   asserções (as linhas exatas da árvore com ícones; texto e coluna do cursor depois de cada
   `Enter`; os índices e campos exatos contra o servidor).
8. **Task 14 instável** (todos em `dbtui`, em paralelo): `views_and_schema_columns` usa um
   database só dele, apagado no fim (`Scratch::database`), e a contagem global saiu; a
   checagem "nada foi escrito" ficou dentro desse database. Escolhido o database próprio
   (decisão 25) porque `schema_columns` lê o database inteiro e assim a lista exata pode ser
   fixada.
9. **Comandos `cargo` inválidos:** todos os que tinham vários filtros os põem depois de `--`;
   a regra entrou nas Global Constraints.
10. **Helpers de teste do motor:** as chamadas usam `engine(host, policy)` (síncrona) e
    `scalar(&e, js, generation).await`; `engine_with_limits(host, limits) -> Engine` (síncrona)
    está definida na Task 7 e `listed(&Bson) -> Vec<String>` no próprio teste da Task 12.

Menores:

1. Decisão 14: com prefixo vazio, ordem alfabética (o ramo `empty_prefix` de `rank`); nos
   nomes globais, `db`, depois `use` e `show`, depois as funções. Teste em
   `candidates_for_each_context`.
2. Decisão 6: direção e `expireAfterSeconds` em `Int32`/`Int64`/`Double`; `weights` vêm em
   ordem de nome; índice de texto composto com as outras chaves na posição delas. Casos novos
   em `indexes_mark_unique_ttl_and_partial`.
3. Decisão 16: `class A {} A.x = 1` — decidido inserir `;` depois do corpo (segunda entrada do
   mapa de posições), não registrar como limitação; testes em `a_top_level_class_becomes_a_var`
   e `rerunning_a_class_works`.
4. Decisão 18: anotada a consequência de um motor desligado pelo cão de guarda guardar a
   frente e o `TunnelLease` até o script terminar.
5. `BastionHome::ctx(&self)` sem argumento, como os dois `Home::ctx()` de hoje.
6. Decisão 10: são quatro `matches!`, não três (os quatro nomeados).
7. Custo do autocomplete do Mongo: decidido medir (decisão 24, caso MongoDB no
   `tests/complete_bench.rs`, na Task 13), com o corte da janela como plano B se passar do
   orçamento.
8. Task 16 atualiza o texto velho da 2a no `ARCHITECTURE.md` (pilha de 8 MiB, limites fixos,
   `const`/`let` sem `class`, a linha do módulo `mongo`).
9. A nota de `CARGO_INCREMENTAL` saiu das Global Constraints.
10. `catalog_fixture` escrito.
11. `Want::None` → prefixo vazio e `start == word_end == cursor`, dito nas regras de
    `analyze` e testado.
12. Mínimo de `stack_limit_kb`: lido o código, o QuickJS mede a pilha da thread inteira e as
    conversões recursivas em Rust (100 níveis) chamam o QuickJS a cada nível; o mínimo subiu
    para 512, com o teste `deep_values_convert_at_the_smallest_stack` na Task 7 decidindo se
    precisa subir mais.

Resíduos da re-revisão da 2a (Task 15 nova, decisões 26 a 29; a documentação passou a ser a
Task 16):

- (a) `uri::masked` só lia opções depois do último `@`: passa a ler o string inteiro depois
  do esquema (`masked_hides_secret_options_anywhere`).
- (b) `Shape::of` clonava o array duas vezes: `items` emprestado, `list` só dos documentos
  (`shape_borrows_the_first_argument`).
- (c) O campo "Mongo options" aparecia em claro na tela e no `Debug`: `uri::masked_options`
  nos dois (`secret_options_are_masked_while_typed`).
- (d) `do f(); while (x)` virava dois statements: `while` continua o statement só quando fecha
  um `do` pendente (`do_while_is_one_statement`).

## Integração da main (`c12b0ba`, depois da Task 3)

A `main` chegou à 0.16.0 com modos visuais na grade, marca de execução por statement ao lado
do número da linha e o console aberto na seleção do painel Databases (`n` e o botão `❯`). Ela
foi integrada por merge em `c12b0ba`, seguida de adaptações ao MongoDB (`d9a097e`..`2d64013`).
Correções que valem para as tasks seguintes:

1. Global Constraints (snapshots): os quatro `mongo_flow__*` mudaram de novo no merge (`1 ` →
   `1✓ `, a marca de execução da `main`). Toda tela de execução do Mongo mostra essa coluna.
2. Global Constraints (`CHANGELOG.md` só na Task 16): `3dd45eb` já editou a entrada do
   MongoDB em `[Unreleased]` (o `n`). `[Unreleased]` fica acima das seções lançadas.
3. Decisão 10, "Pontos que o compilador não acusa" e Task 13: há um quinto lugar com a regra
   "o nível de schema é o database", `App::open_console_on_selection` em `src/app/dbpanel.rs`;
   a Task 13 também o troca por `catalog_from_tab` (e `switch_database`, no mesmo arquivo, se
   tiver a mesma regra).
4. Task 11: as pastas de campos e índices são linhas novas para o `n`. Depois do snapshot de
   `mongo_tree_fields_snapshot`, `n` numa linha de campo abre um console MongoShell da conexão
   no database da pasta (afirmar `connection_id` e `database`). Os snapshots novos da árvore
   mostram a calha do editor uma célula mais larga (esperado).
5. Task 15: com `do … while` num statement só, a execução ganha uma marca só; acrescentar
   esse caso a `tests/mongo_flow.rs::each_statement_of_a_mongo_run_gets_its_mark_on_its_line`.
6. Task 16: o texto do CHANGELOG a substituir já tem a cláusula do `n` ("(`n` on one opens a
   console in that database)"); a redação nova a mantém.
