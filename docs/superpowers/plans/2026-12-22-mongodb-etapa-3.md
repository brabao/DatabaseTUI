# MongoDB etapa 3 (escrita) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Escrever no MongoDB pela TUI (com confirmação em produção), pelo CLI (`--write`) e pelo MCP (`execute`), tudo ou nada quando o servidor tem transações e com `atomic: false` declarado quando não tem.

**Architecture:** O motor converte os argumentos uma vez, pergunta à política da sessão (roda, pergunta ou recusa), monta um `WriteOp` e o entrega ao `MongoBackend`, que usa a API tipada do driver. Um `WriteLog` compartilhado entre motor e sessão conta o que rodou (tipo, documentos, operações), e dele saem o `ExecSummary`, a mensagem de cancelamento e o `atomic`. Um `TxControl` decide, por operação, se ela vai dentro ou fora da transação aberta. A pergunta de produção sai do motor por um canal, passa pela sessão como `SinkMsg::Confirm` e pelo worker como `ConfirmOp`.

**Tech Stack:** Rust 2021 (1.94), tokio, `mongodb` 3.10 (ring), `bson` 3.1, `rquickjs` 0.15, ratatui, rmcp, insta.

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§5 linha 3, §7.1, §7.5, §7.8, §7.9, §7.10, §7.11, §10, §11). Progresso: `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`.

**Pré-requisito:** etapa 2c concluída (`f80f3a4`).

## Global Constraints

- Todo commit compila e passa, com `CARGO_INCREMENTAL=0`: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`. Na Task 15 também
  `cargo +1.94 check --all-targets --locked`, `scripts/check-tls-deps.sh` e
  `shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh`.
- Nenhuma crate nova; `Cargo.toml` e `Cargo.lock` não mudam. `rust-version` continua `1.94`.
- **Nada chega ao servidor antes de a política deixar** (spec §7.8). Os argumentos viram BSON
  uma vez; o que foi classificado é o que é enviado. A recusa continua não capturável por
  `try/catch` (decisão 31 do spec), e o "não" da confirmação também.
- Na dúvida, a barreira falha fechado: uma sessão só pergunta ou libera quando o contexto diz
  que há alguém para responder (`ConnectContext::attended`); o padrão é não ter.
- Toda operação enviada leva o comentário da sessão (`op_comment`); o do usuário é trocado.
- Todo item público tem doc comment em inglês, frases completas. Texto da TUI por `i18n` (en e
  pt-BR). Mensagens próprias do CLI e do MCP em inglês.
- Documentação pública (README, `docs/en`, `docs/pt-BR`, `CHANGELOG.md`, site) não cita outro
  cliente ou ferramenta de banco ("mongosh" pode); os dois idiomas têm os mesmos títulos
  (`tests/docs_links.rs`).
- Snapshots `insta` mudam só nas tasks que dizem; cada diferença é conferida à mão
  (`cargo-insta` não é necessário: `INSTA_UPDATE=always` e revisar o `git diff`).
- Testes que rodam o motor ou a sessão Mongo usam `#[tokio::test(flavor = "multi_thread")]`;
  falsos com host único por teste (`fake://<nome-do-teste>`).
- Teste da biblioteca que confere texto traduzido compara com `tr`/`trf`, nunca com o literal
  inglês (o idioma é do processo). `cargo test` aceita um filtro só antes de `--`.
- Commits em inglês, estilo convencional. Nada em `.superpowers/` vai para o git.

## Review Focus

1. **Um script captura o erro de uma escrita dentro da transação e segue** (`try { insertOne(dup) }
   catch {}; insertOne(b)`). O servidor já abortou a transação. Esperado: a chamada termina em
   erro e nada fica escrito; nunca um sucesso com metade. Task 11
   (`mongo_a_caught_write_error_still_undoes_everything`) e Task 14 no servidor real.
2. **Cancelar com uma escrita em voo.** Esperado: a mensagem diz quantas operações completaram e
   que uma pode ter sido aplicada; o histórico registra "cancelado", não "erro". Task 7
   (`mongo_cancel_after_writes_says_how_many`).
3. **`db.a.aggregate([{$out: "b"}]); print("ok")`**: o cursor não é o valor final, então ninguém o
   lê. Esperado: a coleção `b` é gravada assim mesmo. Task 6
   (`out_runs_even_when_nobody_reads_the_cursor`).
4. **Uma opção escrita errado** (`{upsret: true}`) ou que o tipo do driver ignoraria em silêncio
   (`maxTimeMS`). Esperado: erro que lista as opções aceitas, nada enviado; toda opção aceita
   chega ao driver. Tasks 2 e 5.
5. **Um laço de `drop` em produção, com a aba em segundo plano no meio.** Esperado: uma pergunta
   por operação; a pergunta espera a aba voltar; um `Enter` ou uma tecla que já vinha sendo digitada
   nunca confirma; `Esc` para o script ali; o que já foi confirmado e rodou é contado. Tasks 8 e 9.

## Decisões deste plano

Cada uma com o motivo e o custo se estiver errada. As que mudam o spec entram nele na Task 15.

1. **API tipada do driver para CRUD, comando cru para DDL.** O tipado respeita `retryWrites`, `w`
   e a sessão; para DDL o comando cru deixa o servidor validar as opções. Custo: a DDL não é
   repetida quando a conexão ociosa caiu (como `runCommand` hoje) e não usa o `w` da URI.
2. **Opções por lista fechada em CRUD.** O `Deserialize` do driver ignora chave desconhecida em
   silêncio. Custo: uma opção nova do servidor precisa entrar na lista.
3. **`bulkWrite` item a item**, porque o `bulk_write` do driver exige servidor 8.0; `insertOne`
   seguidos viram um `insertMany`. Validado inteiro antes do primeiro envio. Custo: lento em lotes
   grandes de updates (uma ida ao servidor por item).
4. **Cinco políticas** (`ReadOnly`, `Free`, `Ask`, `Unattended`, `UnattendedProduction`), uma por
   linha da tabela de §7.8 (a linha "produção sem `--allow-production`" é `ReadOnly`). O contexto
   ganha `attended`: `true` só no `connect_ctx` do app. Custo: um campo a mais em cada literal.
5. **O agente de IA continua só lendo Mongo** (`agent` → `ReadOnly`) até a etapa 4, mesmo que um
   caminho esquecido abra uma sessão dele. Custo: nenhum; o agente já é bloqueado na UI.
6. **A ordem numa escrita é: recusa, validação dos argumentos, pergunta, envio.** Assim uma sessão
   somente leitura responde sempre a recusa, e ninguém confirma uma chamada malformada. Custo: um
   `deleteMany()` sem filtro é erro de argumento, não uma pergunta (mais seguro).
7. **Uma pergunta por operação, sem "sim para todas".** Custo: um laço de 50 `drop` pergunta 50
   vezes; `Esc` para o script.
8. **O valor final que é a resposta de uma escrita vai para o log**, não para a grade (spec §7.5).
   A marca é um `WeakSet` do prelúdio. Escalares (`true` de `drop`, o nome de `createIndex`) não
   têm como ser marcados e viram a linha `result`; `findOneAnd*` devolve um documento, que vai para
   a grade. Custo: duas apresentações para DDL e CRUD.
9. **`rows_affected` = inseridos + modificados + upserts + apagados** (`findOneAnd*`: 1 quando
   devolve documento). `runCommand` administrativo e DDL não contam documentos (`None`). Custo: um
   `findOneAndUpdate` com upsert e `returnDocument: "before"` conta 0.
10. **Erro no meio de um statement que já escreveu ganha uma linha no log** ("operações de escrita
    completadas antes do erro: N"), e o cancelamento um erro próprio
    (`DbError::CancelledAfterWrites`), porque o worker descarta o log depois de um cancelamento.
    Custo: um variante a mais de erro que todo `== Cancelled` precisa conhecer (`is_cancelled()`).
11. **`Session::set_tx_mode(Manual)` passa a funcionar na sessão Mongo com replica set**, usado só
    pelo CLI e pelo MCP nesta etapa; F7/F8 e o modo manual da TUI são da etapa 4. Por isso
    `ConnectionConfig::initial_tx_mode` responde sempre `Auto` no Mongo: hoje uma conexão de
    produção pede `Manual`, que a sessão recusa, e a TUI **não conecta** (defeito da 2a,
    corrigido na Task 1).
12. **Detecção pelo `hello`** (`setName` → `ReplicaSet`, `msg: "isdbgrid"` → `Sharded`), porque o
    driver decide pela versão do protocolo e diz que um standalone tem transações. Custo: uma ida a
    mais na primeira escrita.
13. **O que não roda em transação faz commit do que veio antes e roda fora** (DDL, `drop*`,
    `renameCollection`, `$out`/`$merge`, bancos `admin`/`config`/`local`, coleções `system.*`,
    coleções time-series e capped, que o servidor recusa em transação com o erro 263), e a resposta
    diz `atomic: false`. O tipo da coleção vem de um `listCollections` com filtro pelo nome, uma vez
    por coleção e por script; sem permissão para ele, a coleção conta como comum. Um cursor aberto na
    transação que terminou não lê mais (o servidor recusa o `getMore`): ele responde com mensagem
    própria, que manda usar `toArray()` antes. Precedente: o commit implícito de DDL no MySQL
    (`implicit_commit`). Recusar o script tornaria `drop` impossível pelo CLI. Custo: um script que
    mistura inserts e um `drop` perde o tudo ou nada, e diz isso.
14. **Leituras do script vão na mesma transação** quando o servidor deixa (`find`, `aggregate`,
    `countDocuments`, e `distinct` fora de um cluster shardado); as outras (`runCommand` de leitura,
    `estimatedDocumentCount`, `getIndexes`, listagens, stats, `aggregate` de database, primeiro estágio
    `$collStats`, `$indexStats` etc.) vão fora, sem commit, e não veem o que o script ainda não
    confirmou (documentado). A transação lê sempre do primário, qualquer que seja o `readPreference`
    da URI: o driver recusa outro. Custo: a transação dura o script inteiro, e o servidor a aborta aos 60 s
    (`transactionLifetimeLimitSeconds`); documentado.
15. **`atomic` só aparece quando o script tentou escrever**, no sucesso e no erro: `true` quando
    tudo rodou na transação, `false` quando algo rodou fora dela. No erro, `true` quer dizer "nada
    ficou" e `false`, "algo pode ter ficado": uma escrita rodou fora (um `updateMany` que falha no meio
    não conta o que mudou) ou entrou num commit implícito. Só no Mongo: SQL não ganha o campo. Custo: quem consome precisa tratar
    a ausência.
16. **Commit sem resposta** (rótulo `UnknownTransactionCommitResult`, ou o prazo, o Ctrl+C ou o
    cancelamento no meio de um commit, final ou implícito) tem mensagem própria ("pode ter sido
    aplicado") e sai sem `atomic`. Sem repetição automática
    do script em erro transitório: a mensagem do servidor já diz para tentar de novo. Custo: o
    chamador repete.
17. **Códigos de erro do CLI/MCP** para a recusa: `read_only` (sem `--write`, com a dica do
    `--write`), `production` (com `--write` em produção sem `--allow-production`), `destructive`
    (destrutiva em produção) e `rejected` (administrativa). Os mesmos do SQL. `MONGO_WRITES_LATER` e
    `Msg::MongoWriteLater` saem.
18. **Um orçamento de 16 MB por chamada** continua valendo para `insertMany` e `bulkWrite`. Custo:
    um lote maior precisa ser dividido pelo usuário; documentado em limitações.
19. **A confirmação é `y`, nunca `Enter`, e só depois de 400 ms sem nenhuma tecla e de 1 s desde o
    último `y`**, onde quer que ele tenha caído: uma tecla segurada leva até cerca de um segundo para
    repetir, e o terminal manda a repetição como uma tecla nova. Um prazo fixo desde a abertura não
    basta: quem continua digitando passa por ele. O modal abre sozinho, no meio da digitação, ao
    contrário do `ConfirmDestructive`, que responde à tecla de rodar do próprio usuário; o precedente é
    o `Modal::SshHostKey`. Custo: um gesto diferente entre as duas confirmações de produção, e quem
    aperta `y` cedo demais espera um segundo.
20. **`abort` com uma operação interrompida também roda `killSessions`.** O driver só passa a
    transação a "em andamento" quando a primeira operação termina; antes disso o `abort_transaction`
    e o `Drop` não mandam nada, e a transação ficaria aberta, com travas, até os 60 s do servidor
    (medido na revisão do plano). Custo: um comando a mais no cancelamento.
21. **`aggregate(pipeline, opções)` passa a ler as opções**, por lista fechada; hoje as ignora em
    silêncio. Custo: um script com opção desconhecida, que rodava, passa a dar erro.
22. **Escrever em `admin`, `config`, `local` ou numa coleção `system.*` é da classe administrativa**,
    qualquer que seja o método. Apagar um documento de `admin.system.users` apaga um usuário, o que
    a tabela de §7.8 trata como administrativo quando é um comando. Custo: quem guarda dados comuns em
    `admin` não os escreve pelo CLI nem pelo MCP.
23. **`undefined` dentro de um filtro de escrita é erro de argumento; em qualquer outro lugar dos
    argumentos vira `null`, como no mongosh.** Até a 2c a chave sumia, e `deleteMany({_id: doc.typo})`
    viraria `deleteMany({})`. `null` num filtro também seria perigoso: casa com todo documento sem o
    campo. Custo: um filtro que dependia da chave sumir precisa ser montado sem ela.
24. **A chamada é validada por inteiro antes da pergunta e do envio**, inclusive o que o driver só
    confere na hora (tipos das opções, update sem `$`, substituição com `$`, `insertMany([])`, `w: 0`),
    por `client::validate(&WriteOp)`. Custo: as opções são lidas duas vezes.
25. **Um statement que falha com log abre a visão em texto**, que termina com o erro, como num shell.
    A linha do que ficou gravado ia para o log, e o painel só mostra o erro: ninguém a via. Custo: uma
    janela a mais depois de um script que imprimiu e falhou.
26. **Qualquer falha dentro da transação a encerra de vez, mesmo capturada pelo script**: a de uma
    escrita, de uma leitura, de um lote de cursor ou da consulta que decide onde a escrita roda. O
    servidor não garante isso: ele recusa alguns comandos antes de entrar na transação, e o commit
    seguinte daria certo com metade do script (medido). Uma falha de operação que roda fora
    (`dropIndex`, `stats`) não encerra nada. Custo: um script que captura de propósito uma leitura que
    falha perde o que escreveu.
27. **O rollback também impede que uma primeira operação atrasada reabra a transação.** Cancelada
    ainda na rede, ela chega depois do `killSessions` e abre a transação de novo, com as travas, até o
    servidor desistir (cerca de um minuto; medido). O rollback abre uma transação mais nova na mesma
    sessão, com uma leitura que falha no planejamento (`hint` de um índice que não existe), e o
    servidor passa a recusar a antiga. Limite de 1 s, duas tentativas. Custo: até cerca de 2 s a mais
    num rollback depois de uma interrupção; continuam descobertos um servidor que não responde nas
    duas tentativas, quem escreve sem poder ler a coleção e uma transação que só usou o banco inteiro.

## Pontos que o compilador não acusa

- `mid_command` (`src/db/worker.rs`) termina em `Err(_) => MidCommand::Abort(Abort::Close)`: um
  comando novo sem braço próprio **fecha a sessão**.
- O worker trata `Cancelled` em `Statement::aborted` e `Report::interrupted`; um `CancelledAfterWrites`
  num corte de página (`Abort::Cut`/`Release`) viraria `Failed` se não for reconhecido.
- `is_cut_line` conta bytes das linhas que vêm antes: as respostas de escrita entram no `Log` do
  motor (com teto), nunca enviadas pela sessão por fora antes das linhas dele.
- `FindOneAnd*Options` do driver chama o campo `max_time`, sem `rename`: `maxTimeMS` seria ignorado.
- O driver relata suporte a transação num standalone (decisão 12).
- `Shared::io` transforma `DbError::Query` em erro capturável e o resto em aborto: os erros de escrita
  precisam ser `Query`.
- O `Drop` da `ClientSession` e o `abort_transaction` não fazem nada se a primeira operação não
  terminou (decisão 20). Fora disso o `Drop` aborta em segundo plano; o CLI sai do processo logo
  depois, então o `rollback` precisa ser aguardado (com teto).
- `Tunneled` (`src/db/net.rs`) precisa encaminhar todo método de `Session`, os que têm padrão
  inclusive: sem isso `write_counts` é sempre vazio por SSH.
- `InsertManyOptions::write_concern` é `#[serde(skip)]` no driver.
- `tests/net_*.rs` só rodam com `DBTUI_IT`, mas compilam sempre: um teste de lá que espera a recusa
  de hoje (`the_barrier_holds_against_the_server`) passaria a escrever.

## Mapa de arquivos

| Arquivo | Responsabilidade nesta etapa |
|---|---|
| `src/db/mongo/writes.rs` (novo) | `Ns`, `WriteOp`, `Change`, `UpdateSpec`, `WriteReply`, opções aceitas, `WriteLog`/`WriteCounts` |
| `src/db/mongo/tx.rs` (novo) | `TxControl`: dentro ou fora da transação, commit implícito, `reads_in_tx` |
| `src/db/mongo/backend.rs` | `write`, `has_transactions`, `begin_tx`/`commit_tx`/`abort_tx`; `tx: bool` nas leituras |
| `src/db/mongo/client.rs` | implementação com o driver; textos dos erros de escrita |
| `src/db/mongo/engine/writes.rs` (novo) | argumentos JS → `WriteOp`; resposta → documento do shell; `bulkWrite` |
| `src/db/mongo/engine/{shell,mod}.rs`, `prelude.js` | caminho de escrita, pergunta, respostas marcadas |
| `src/db/mongo/barrier.rs` | `Policy` e `Verdict` |
| `src/db/mongo/session.rs` | resumo, log, cancelamento, pergunta, transação |
| `src/db/worker.rs`, `src/db/types.rs` | `SinkMsg::Confirm`, `ConfirmOp`, `ConfirmOpAnswer` |
| `src/app/{exec,mod}.rs`, `src/ui/modal.rs` | `Modal::ConfirmOp` e a fila por aba |
| `src/headless/{access,run,error}.rs`, `src/cli/*`, `src/mcp/*` | regras, `atomic`, ajuda, ferramentas |
| `src/db/testing.rs` | servidor de documentos falso que escreve e tem transações |

---

### Task 1: itens de abertura e a conexão de produção

**Files:**
- Modify: `src/config/connections.rs` (`initial_tx_mode`), `src/db/mongo/engine/mod.rs` (doc de `is_cut_line`), `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§7.1), `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`, `CHANGELOG.md`
- Test: `src/config/connections.rs`, `tests/mongo_flow.rs`

**Interfaces:**
- Produces: `ConnectionConfig::initial_tx_mode()` é `TxMode::Auto` para `DriverKind::Mongodb`, qualquer que seja `transactions` ou `production`.

- [ ] **Step 1: testes que falham.** Em `connections.rs`, `mongo_always_starts_in_autocommit`: para `production` em `[false, true]` e `transactions` em `[Default, Auto, Manual]`, um config `Mongodb` responde `TxMode::Auto`. Em `tests/mongo_flow.rs`, `a_production_connection_connects_and_queries`: igual ao teste de consulta mais simples do arquivo, com `production: true`, confere que o documento aparece na grade.
- [ ] **Step 2:** `cargo test --test mongo_flow a_production` → FAIL (a conexão termina em `Unsupported`).
- [ ] **Step 3:** implementar em `initial_tx_mode`, com doc dizendo que as transações da TUI no Mongo chegam na etapa 4.
- [ ] **Step 4:** testes passam.
- [ ] **Step 5: documentação.** Spec §7.1: `mongodb+srv://` com porta é **recusado** (emenda 2c), no lugar de "ignora a porta". Doc de `is_cut_line`: quem envia linhas de log fora do `Log` do motor antes das dele infla a conta; hoje só `MongoContextLost`, que o CLI e o MCP não alcançam porque `reset_context` a apaga. Progresso: nome da branch atual, seção "Etapa 3" com a tabela das 15 tasks, e a nota de que `UriError` é traduzida mas o CLI e o MCP rodam em inglês, sem mudança de código. `CHANGELOG.md` em `[Unreleased]`/Fixed: a conexão MongoDB de produção que não conectava.
- [ ] **Step 6: Commit** `fix(mongo): connect to production MongoDB connections`

### Task 2: `WriteOp` e o driver

**Files:**
- Create: `src/db/mongo/writes.rs`
- Modify: `src/db/mongo/{mod,backend,client}.rs`, `src/db/testing.rs` (stub), `src/db/mongo/session.rs` (`CountingBackend` dos testes), `src/i18n.rs`

**Interfaces:**
- Produces, em `writes.rs`:

```rust
pub struct Ns { pub db: String, pub coll: String }
pub enum UpdateSpec { Document(Document), Pipeline(Vec<Document>) }
pub enum Change { Update(UpdateSpec), Replace(Document), Delete }
pub enum WriteOp {
    InsertOne { ns: Ns, doc: Document, options: Document },
    InsertMany { ns: Ns, docs: Vec<Document>, options: Document },
    Update { ns: Ns, filter: Document, update: UpdateSpec, many: bool, options: Document },
    Replace { ns: Ns, filter: Document, replacement: Document, options: Document },
    Delete { ns: Ns, filter: Document, many: bool, options: Document },
    FindAndModify { ns: Ns, filter: Document, change: Change, options: Document },
    /// A pipeline that ends in `$out` or `$merge`; `coll: None` is `db.aggregate`.
    Aggregate { db: String, coll: Option<String>, pipeline: Vec<Document>, options: Document },
    Drop { ns: Ns },
    /// DDL and administrative commands, sent as they are plus the comment.
    Command { db: String, cmd: Document },
}
pub enum WriteReply {
    InsertedOne(Bson), InsertedMany(Vec<Bson>),
    Updated { matched: u64, modified: u64, upserted_id: Option<Bson> },
    Deleted(u64), Found(Option<Document>), Ran, Dropped(bool), Command(Document),
}
/// The options `op` takes, sorted.
pub fn options_of(op: &WriteOp) -> &'static [&'static str];
```
- `pub struct WriteError { pub error: DbError, pub applied: bool, pub inserted: u64 }`, com `From<DbError>` (`applied: false`): `error` traz só o texto do servidor; `applied` diz se a operação mudou dados assim mesmo (write concern que falhou, `insertMany` parcial); `inserted` é quantos documentos de um `insertMany` entraram. A frase `MongoInsertManyFailed` é montada pelo motor, que sabe se há transação.
- `MongoBackend::write(&self, op: WriteOp, comment: &str) -> Result<WriteReply, WriteError>`; a doc do trait e do módulo deixa de dizer que nada escreve.

Opções aceitas (todas aceitam também `comment`, que é trocado pelo da sessão, e `writeConcern`;
`options_of` traz as duas, então o teste abaixo cobre `writeConcern` em cada tipo):

| Operação | Opções |
|---|---|
| `InsertOne` | `bypassDocumentValidation` |
| `InsertMany` | `bypassDocumentValidation`, `ordered` |
| `Update` | `arrayFilters`, `bypassDocumentValidation`, `collation`, `hint`, `let`, `upsert` |
| `Replace` | `bypassDocumentValidation`, `collation`, `hint`, `let`, `upsert` |
| `Delete` | `collation`, `hint`, `let` |
| `FindAndModify` Update | `arrayFilters`, `bypassDocumentValidation`, `collation`, `hint`, `let`, `maxTimeMS`, `projection`, `returnDocument`, `returnNewDocument`, `sort`, `upsert` |
| `FindAndModify` Replace | as de Update sem `arrayFilters` |
| `FindAndModify` Delete | `collation`, `hint`, `let`, `maxTimeMS`, `projection`, `sort` |
| `Aggregate` | `allowDiskUse`, `batchSize`, `bypassDocumentValidation`, `collation`, `hint`, `let`, `maxTimeMS` |

`returnNewDocument: true` vale como `returnDocument: "after"` (e `false` como `"before"`).

- [ ] **Step 1: testes que falham** em `client.rs` (sem servidor; funções puras `insert_one_options(&Document) -> Result<InsertOneOptions, DbError>` e irmãs, uma por tipo do driver):
  - `every_accepted_option_reaches_the_driver`: para cada linha da tabela, um documento com todas as opções da linha, cada uma com valor diferente do padrão, e asserção campo a campo no tipo do driver (`max_time == Some(Duration::from_millis(5))` incluído). O teste também confere que as chaves usadas são exatamente `options_of` menos `comment`: uma opção nova na lista sem asserção faz o teste falhar.
  - `a_badly_typed_option_is_a_query_error`: `{upsert: 1}` → `DbError::Query` com a mensagem do bson.
  - `write_errors_say_what_happened`, sobre `describe`: `WriteFailure::WriteError` → a mensagem do servidor; `WriteConcernError` → `trf(MongoWriteConcernFailed, error)`; `InsertMany` com `write_errors[0].index == 3` e `ordered` → a mensagem do servidor, `applied: true`, `inserted: 3`. Se um tipo do driver não puder ser construído fora dele, desserializar de BSON; se nem isso, cobrir na Task 14 e dizer no relatório.
- [ ] **Step 2:** `cargo test --lib -- db::mongo::client` → FAIL.
- [ ] **Step 3:** implementar tipos, trait e `DriverBackend::write`. `Drop` usa o comando `drop` e responde `Dropped(false)` no erro 26 (`NamespaceNotFound`, o 6.0) e numa resposta sem `ns` (o 8.0). `Aggregate` abre o cursor e o lê até o fim (`Ran`). `Command` insere `comment` e responde `Command(reply)`. Documentos sem `_id` recebem o do driver, que volta em `InsertedOne`/`InsertedMany` na ordem dos documentos. `count` de `InsertMany` com erro: `ordered` → índice do primeiro erro; senão total menos os erros. O falso responde `Err(fake_query("fake: unsupported write"))` até a Task 3.
- [ ] **Step 4:** testes passam; nenhum caminho do motor chama `write` ainda.
- [ ] **Step 5: Commit** `feat(mongo): write operations on the backend`

Mensagens: `MongoWriteConcernFailed` "Written, but the write concern failed: {error}" / "Gravado, mas o write concern falhou: {error}"; `MongoInsertManyFailed` "{error} (documents inserted: {n})" / "{error} (documentos inseridos: {n})".

### Task 3: o servidor falso escreve

**Files:**
- Modify: `src/db/testing.rs`

**Interfaces:**
- Produces: `FakeDocsServer::docs(&self, db, coll) -> Vec<Document>` (o estado atual); `FakeDocs::fail_write(self, db, coll, nth: usize, error: DbError)` (a n-ésima escrita sobre a coleção, a partir de 1, falha sem mudar nada); `FakeDocs::hold_write(self, db, coll, nth: usize)` (fica pendente para sempre, sem mudar nada). `ops()` ganha `insertOne db.c`, `insertMany db.c`, `updateOne`/`updateMany`, `replaceOne`, `deleteOne`/`deleteMany`, `findOneAndUpdate`/`Replace`/`Delete`, `out db.c`, `drop db.c`, `command db nome`.

- [ ] **Step 1: testes que falham:** `fake_docs_write_and_read_back` (insert sem `_id` ganha um `ObjectId`; `updateMany` com `$set`, `$inc` e `$unset` devolve `matched`/`modified` certos, com `modified` menor quando o valor não muda; upsert devolve o id; `replaceOne` mantém o `_id`; `deleteOne` apaga só o primeiro; `findOneAndUpdate` com `returnDocument: "after"` devolve o novo; `drop` de coleção inexistente dá `Dropped(false)`; `$out` grava); `fake_docs_refuses_a_duplicate_id` (`DbError::Query` com `E11000`, e `insertMany` ordenado para ali, com os anteriores gravados); `fake_docs_refuses_an_unknown_operator` (`$push` → `fake: unsupported update`; update sem `$` → erro).
- [ ] **Step 2:** FAIL. **Step 3:** as coleções passam para `Mutex` em `DocsState`, copiadas do `spec`; os comandos `create`, `createIndexes`, `dropIndexes`, `renameCollection`, `dropDatabase` e qualquer nome que comece com `fakeAdmin` respondem `{ok: 1.0}` com efeito sobre coleções e índices. **Step 4:** todos os testes existentes passam sem mudança.
- [ ] **Step 5: Commit** `test(mongo): let the fake document server write`

### Task 4: políticas e recusas

**Files:**
- Modify: `src/db/mongo/barrier.rs`, `src/db/mod.rs`, `src/i18n.rs`, `src/headless/error.rs`, e todo literal de `ConnectContext`, `ConnectTarget` e `OpRefused`

**Interfaces:**
- Produces:

```rust
pub enum Policy { ReadOnly, ReadsOnly, Free, Ask, Unattended, UnattendedProduction } // ReadsOnly sai na Task 7
pub enum Verdict { Run, Ask, Refuse }
impl Policy {
    pub fn verdict(self, class: OpClass) -> Verdict;
    /// `Ok` for Run and Ask; the refusal otherwise.
    pub fn check(self, op: &str, class: OpClass) -> Result<Verdict, DbError>;
    pub fn for_target(target: &ConnectTarget) -> Policy;
}
DbError::OpRefused { op: String, class: OpClass, policy: Policy }   // no lugar de read_only
DbError::OpDeclined { op: String }
ConnectContext::attended: bool   // false em `headless`; true só em `App::connect_ctx`
ConnectTarget::attended: bool
```

- [ ] **Step 1: testes que falham:** `policies_follow_the_table`: as 5 políticas × 4 classes, literal:

| | Read | Write | Destructive | Admin |
|---|---|---|---|---|
| `ReadOnly` | Run | Refuse | Refuse | Refuse |
| `Free` | Run | Run | Run | Run |
| `Ask` | Run | Run | Ask | Ask |
| `Unattended` | Run | Run | Run | Refuse |
| `UnattendedProduction` | Run | Run | Refuse | Refuse |

  `the_policy_of_a_target`: `read_only` → `ReadOnly`; `agent` sem `read_only` → `ReadOnly` (decisão 5); `attended` → `Ask` em produção, `Free` fora; sem `attended` → `UnattendedProduction` e `Unattended`. `refusals_say_why`: o texto de cada recusa contém a operação e difere entre `ReadOnly`, `Unattended` e `UnattendedProduction`. Em `error.rs`: `Unattended` + `Admin` → `Rejected`; `UnattendedProduction` + `Destructive` → `Destructive`, + `Admin` → `Rejected`; `ReadOnly` → `ReadOnly`; `OpDeclined` → `Rejected`.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. O motor trata `Verdict::Ask` como `OpDeclined` até a Task 8; a sessão continua em `ReadOnly`/`ReadsOnly`. Dicas do CLI: `Destructive` e `Rejected` por classe `Admin` → "Use the TUI for it: it asks before destructive and administrative operations on production.".
- [ ] **Step 4:** passam. **Step 5: Commit** `feat(mongo): session policies for writes`

Mensagens: `MongoRefusedAdmin` "{op} is an administrative command, which does not run outside the app." / "{op} é um comando administrativo, que não roda fora do aplicativo."; `MongoRefusedProduction` "{op} ({class}) does not run on a production connection outside the app." / "{op} ({class}) não roda numa conexão de produção fora do aplicativo."; `MongoOpDeclined` "{op} was not confirmed; the script stopped there." / "{op} não foi confirmada; o script parou ali.".

### Task 5: escrita de documentos no motor

**Files:**
- Create: `src/db/mongo/engine/writes.rs`
- Modify: `src/db/mongo/engine/{mod,shell}.rs`, `prelude.js`, `src/db/mongo/writes.rs`, `src/i18n.rs`

**Interfaces:**
- Consumes: `WriteOp`, `options_of`, `MongoBackend::write`, `Policy::check`.
- Produces:

```rust
/// What the writes of the running statement did, shared by the engine and its session: it
/// survives an engine the watchdog gave up.
#[derive(Clone, Default)] pub struct WriteLog(Arc<Mutex<WriteCounts>>);
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteCounts {
    pub kind: Option<StatementKind>, // the strongest
    pub affected: Option<u64>,       // None until an operation that counts documents
    pub started: u64, pub done: u64, pub ended: u64, // ended: answered, well or not
}
impl WriteCounts { pub fn in_flight(&self) -> bool; pub fn add(&mut self, other: WriteCounts); }
impl WriteLog { pub fn start(&self, kind: StatementKind); pub fn done(&self, affected: Option<u64>);
                pub fn failed(&self, affected: u64); pub fn take(&self) -> WriteCounts; }
EngineConfig::writes: WriteLog
```
  Força: `Ddl > Delete > Update > Insert > Other`. `InsertMany` que falha no meio soma os documentos que entraram.

Respostas (documentos na ordem das chaves): `insertOne` `{acknowledged: true, insertedId}`; `insertMany` `{acknowledged: true, insertedIds: {"0": id, …}}`; `update*`/`replaceOne` `{acknowledged: true, insertedId: upserted|null, matchedCount, modifiedCount, upsertedCount}`; `delete*` `{acknowledged: true, deletedCount}`; `findOneAnd*` o documento ou `null`. Contagens são números JS.

- [ ] **Step 1: testes que falham** (`engine/mod.rs`, módulo de testes novo `writes`, política `Free`):
  - `crud_replies_have_the_shell_shape`: uma chamada de cada método, resposta comparada como BSON inteiro, e `server.docs` depois.
  - `counts_add_up`: `insertMany` de 3 + `updateMany` que muda 2 + `deleteOne` → `kind == Delete`, `affected == Some(6)`, `started == done == 3`.
  - `a_refused_write_wins_over_bad_arguments`: `ReadOnly`, `db.c.updateOne()` → `OpRefused`; com `Free` → `TypeError` de argumento, nada enviado.
  - `an_unknown_option_is_refused_before_the_server`: `db.c.updateOne({}, {$set: {a: 1}}, {upsret: true})` → erro capturável com `trf(MongoUnknownOption, op, name, list)`; `ops()` vazio. O mesmo para uma chave desconhecida dentro de `writeConcern` (aceita `j`, `w`, `wtimeout`, `wtimeoutMS`) e de `collation`, com o nome `writeConcern.x`: o driver também as ignoraria.
  - `a_write_error_is_catchable`: `_id` duplicado em `try/catch`, o `catch` roda, `done == 0`, `ended == 1`.
  - `a_getter_is_read_once`: um objeto com getter que devolve `{}` na segunda leitura do filtro; o filtro classificado é o enviado.
  - `the_same_comment_goes_on_writes`: `options: {comment: "meu"}` → `comments()` só tem `op_comment`.
  - `a_final_write_reply_is_log_not_grid`: `db.c.insertOne({_id: 1})` como valor final → `Final::Nothing` e a resposta indentada como última linha de `log`; `[r]` ou `r.insertedId` continuam grade; a resposta de um statement anterior guardada em variável e devolvida depois também é log.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. `Shared::run` monta o `WriteOp` em `engine/writes.rs`, chama `backend.write` por `io` e converte a resposta. `start` roda **dentro** do future passado a `io`, na primeira vez que ele é consultado: uma operação cancelada antes de sair não conta. O prelúdio ganha `shell.reply(obj)` (marca e devolve) e `shell.isReply(v)`, com `WeakSet` e métodos guardados antes do código do usuário. Filtro obrigatório em update, replace, delete e `findOneAnd*` (`MongoArgDocument`). `failed` recebe o `inserted` do `WriteError`, e um erro com `applied` conta também como feito (num `insertOne`, com um documento); `MongoInsertManyFailed` entra na mensagem quando `inserted > 0`. Todo erro de `io` passa por `failed`; um aborto (cancelamento, conexão perdida) **não** conta como `ended`.
- [ ] **Step 4:** passam. **Step 5: Commit** `feat(mongo): document writes in the shell engine`

Mensagem: `MongoUnknownOption` "{op}: unknown option {name} (it takes: {list})" / "{op}: opção desconhecida {name} (aceita: {list})".

### Task 6: `bulkWrite`, DDL, `$out`/`$merge` e `runCommand`

**Files:**
- Modify: `src/db/mongo/engine/{writes,shell,mod}.rs`, `src/db/mongo/{writes,backend,client,session}.rs`, `src/db/testing/docs.rs` (`FakeDocsServer::commands() -> Vec<(String, Document)>`, os comandos como chegaram, sem `comment`; `create` com outras opções), `src/i18n.rs`

**Interfaces:**
- Consumes: Task 5. Produces: `aggregate(pipeline, opções)` lê as opções da tabela da Task 2, em leituras (`CursorRequest::Aggregate` ganha `options: Document`; `batchSize`, `hint` e `maxTimeMS` vão para os campos que já existem) e em `$out`/`$merge`; todos os métodos de escrita de `src/mongo/methods.rs` rodam; `Shared::refuse` some.

Comandos enviados: `createIndex(keys, opts)` → `createIndexes: coll, indexes: [{key, name, …opts}]` (nome padrão `a_1_b_-1`), responde o nome; `createIndexes([keys…], opts)` → a lista de nomes; `dropIndex(nome|chaves)` e `dropIndexes()` (`"*"`)/`dropIndexes(nome|chaves|lista)` → a resposta do servidor; `renameCollection(novo, dropTarget?)` em `admin`, com `db.a` e `db.novo` → `{ok: 1}`; `createCollection(nome, opts)` → `{ok: 1}`; `createView(nome, origem, pipeline, opts)` → `{ok: 1}`; `drop()` → booleano; `dropDatabase()` → `{ok: 1, dropped: db}`. Tipo `Ddl`; `runCommand`/`adminCommand` da classe `Admin` → `Other`; `$out`/`$merge` → `Insert`, `affected` sem valor. Uma resposta de DDL com `writeConcernError` é o erro `MongoWriteConcernFailed`, contada como feita; a de um `runCommand` do usuário aparece como o servidor a deu.

`bulkWrite` responde `{acknowledged: true, insertedCount, insertedIds, matchedCount, modifiedCount, deletedCount, upsertedCount, upsertedIds}`; os ids são chaveados pela posição do item.

- [ ] **Step 1: testes que falham:**
  - `bulk_write_runs_its_items_in_order`: insert, insert, updateOne com upsert, deleteMany, insert → `ops()` é `[insertMany, updateOne, deleteMany, insertOne]`, resposta inteira conferida.
  - `bulk_write_is_checked_whole_first`: o terceiro item com opção desconhecida ou nome desconhecido → erro com a posição do item, `ops()` vazio.
  - `bulk_write_stops_or_goes_on`: a segunda operação falha (`fail_write`); `ordered` (padrão) para e a mensagem é `trf(MongoBulkFailed, error, done: 1, total: 3)`; `{ordered: false}` roda as três e termina no mesmo erro com `done: 2`.
  - `ddl_sends_the_commands`: cada método e o documento de comando exato.
  - `out_runs_even_when_nobody_reads_the_cursor` (Review Focus 3): o valor devolvido é um cursor já esgotado; `toArray()` dá `[]`; `batchSize(5)` nele é o erro de cursor usado.
  - `aggregate_options_reach_the_server`: `{allowDiskUse: true, maxTimeMS: 5}` aparece em `cursor_requests()`; `{alowDiskUse: true}` → `MongoUnknownOption`.
  - `admin_commands_run_only_when_free`: `db.runCommand({fakeAdmin: 1})` roda em `Free` com `kind == Other`, recusado em `Unattended`.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. Num `bulkWrite`, cada operação enviada passa por `start`/`done`. **Step 4:** passam; o teste adversarial de scripts (`getSiblingDB`, `apply`, índice) continua verde em `ReadOnly`, agora sem a segunda guarda.
- [ ] **Step 5: Commit** `feat(mongo): bulk writes, indexes, collections and $out`

Mensagem: `MongoBulkFailed` "{error} (operations completed: {done} of {total})" / "{error} (operações completadas: {done} de {total})".

### Task 7: a sessão escreve

**Files:**
- Modify: `src/db/mongo/session.rs`, `src/db/mongo/barrier.rs` (sai `ReadsOnly`), `src/db/{mod,net}.rs`, `src/headless/{error,run}.rs`, `src/db/worker.rs`, `src/app/exec.rs`, `src/app/ai/session.rs`, `src/app/results.rs`, `src/i18n.rs` (sai `MongoWriteLater`), `CHANGELOG.md`
- Test: `session.rs`, `worker.rs`, `net.rs`, `tests/mongo_flow.rs`, `tests/net_mongo.rs` (`the_barrier_holds_against_the_server` abre a sessão com `read_only = true`)

**Interfaces:**
- Produces:

```rust
DbError::CancelledAfterWrites { done: u64, in_flight: bool, kind: StatementKind, affected: Option<u64> }
impl DbError { pub fn is_cancelled(&self) -> bool; }   // Cancelled ou CancelledAfterWrites
Session::write_counts(&self) -> WriteCounts            // padrão: vazio; soma desde `reset_context`
```
  `WriteCounts` é re-exportado em `db::types`.

- [ ] **Step 1: testes que falham:**
  - `a_write_has_its_summary`: `db.c.insertOne({_id: 1})` → `ExecSummary { kind: Insert, rows_affected: Some(1), .. }`, a resposta em `Log`, sem `Columns`. Um statement que escreve e termina num `find` → linhas na grade, `kind == Insert`.
  - `an_error_after_writes_says_what_stays`: insert, depois erro → `Log(trf(MongoWritesKept, n: 1))` como última linha e o erro original.
  - `mongo_cancel_after_writes_says_how_many`: `hold_write` na segunda escrita, cancelar → `CancelledAfterWrites { done: 1, in_flight: true, .. }`; o motor perdido pelo cão de guarda dá o mesmo; sem escrita, `Cancelled`.
  - `production_asks_and_metadata_does_not`: sessão `Ask`, `describe_table` funciona.
  - `net.rs`: `a_tunneled_session_reports_its_writes` (`Tunneled` encaminha `write_counts`).
  - worker: `a_cancel_after_writes_keeps_its_counts` (o `Failed` leva o `CancelledAfterWrites` da sessão, igual); `a_cut_page_of_a_writing_statement_is_done`: a sessão falsa devolve `CancelledAfterWrites` num corte de primeira página → `Done` com o `kind` e o `affected` do erro, não `Failed`.
  - `tests/mongo_flow.rs`: `f5_writes_and_shows_the_reply` (a resposta em texto, "1" no resumo) e `a_cancelled_write_is_history_cancelled`.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. `Policy::for_target` escolhe a política. O embrulho do cancelamento fica em `execute`, depois de `statement`. Trocar por `is_cancelled()` as comparações de `Report::interrupted`, `Statement::aborted`, `app/exec.rs` (`Failed`), `app/ai/session.rs` e `app/results.rs`; `ConnectFailed(Cancelled)` fica. `Report::interrupted` **reemite o erro recebido** quando ele é `is_cancelled()`; só um `Ok` vira `Cancelled`. `lose_engine` soma as contagens do statement e dá um `WriteLog` novo ao próximo motor, para que o abandonado não mexa mais nelas. `CliError::from_db`: `CancelledAfterWrites` → `Interrupted`. O status mostra `localized()` do erro quando há escritas.
- [ ] **Step 4:** passam. **Step 5: Commit** `feat(mongo): write from the editor`

Mensagens: `MongoWritesKept` "Write operations completed before the error: {n}. What they wrote stays." / "Operações de escrita completadas antes do erro: {n}. O que elas gravaram fica."; `MongoCancelledAfterWrites` "Cancelled. Write operations completed: {n}; what they wrote stays." / "Cancelado. Operações de escrita completadas: {n}; o que elas gravaram fica."; `MongoCancelledInFlight` "Cancelled. Write operations completed: {n}; one more was running and may have been applied." / "Cancelado. Operações de escrita completadas: {n}; mais uma estava em andamento e pode ter sido aplicada.".

### Task 8: a pergunta, do motor ao worker

**Files:**
- Modify: `src/db/types.rs`, `src/db/mongo/engine/{mod,shell}.rs`, `src/db/mongo/session.rs`, `src/db/worker.rs`, `src/headless/run.rs`, `src/export/job.rs`, `src/app/exec.rs` (até a Task 9 responde não), `tests/net_{pg,mysql,mongo}.rs` (`match` exaustivo de `SinkMsg`)

**Interfaces:**
- Produces:

```rust
/// A question of a running statement; dropping every clone without an answer is a no.
#[derive(Debug, Clone)] pub struct OpQuestion { pub op: String, pub class: OpClass, pub detail: String, .. }
impl OpQuestion { pub fn new(op, class, detail) -> (OpQuestion, oneshot::Receiver<bool>); pub fn answer(&self, allow: bool); }
impl PartialEq for OpQuestion   // a mesma pergunta (Arc::ptr_eq)
SinkMsg::Confirm(OpQuestion)
SessionEvent::ConfirmOp { run_id: u64, question: u64, op: String, class: OpClass, detail: String }
SessionCommand::ConfirmOpAnswer { run_id: u64, question: u64, allow: bool }
EngineConfig::questions: tokio::sync::mpsc::UnboundedSender<OpQuestion>
```
  `detail` é a chamada como foi convertida: `loja.pedidos.deleteMany({})`, argumentos em Extended JSON relaxado separados por `, `, cortada com `…` em 200 caracteres contados depois do nome: `banco.coleção` aparece sempre inteiro (até os 255 bytes que o servidor aceita), porque duas coleções parecidas não podem gerar a mesma pergunta. Um `bulkWrite` que não cabe mostra primeiro as contagens e o primeiro item destrutivo (`loja.pedidos.bulkWrite(41 operações, 2 destrutivas; a primeira é [37]: {…})`): o corte esconderia justo o item perigoso.

Regras: o motor espera a resposta em `block_on`, com `select!` `biased` (interrupção primeiro). "Não" guarda `OpDeclined` e aborta de forma não capturável. `MongoSession::eval` recebe as perguntas no seu `select!` e as repassa pelo sink; sink fechado é "não". O worker guarda a pergunta em `Progress`, emite `ConfirmOp` e para o relógio até a resposta. `Statement::stop` solta a pergunta **e o `rx`** depois de `cancels.send()` (hoje `p.rx = None` vem primeiro, e uma pergunta ainda no canal morreria com ele): soltos antes, o motor veria um "não" e o statement terminaria em `OpDeclined` em vez de `Cancelled`. Uma resposta com outro `run_id`, sem pergunta pendente, entre runs ou durante a conexão é ignorada. O coletor do CLI/MCP e a exportação soltam a pergunta (não).

- [ ] **Step 1: testes que falham:** engine `a_declined_operation_ends_the_script` (`try { db.c.drop() } catch {}; db.d.insertOne({})` com "não" → `OpDeclined`, `ops()` vazio) e `a_confirmed_operation_runs`; `cancelling_a_question_is_a_cancel`; sessão `production_questions_go_through_the_sink`; worker (sessão falsa que pergunta): `a_question_waits_and_its_time_does_not_count` (o `elapsed` do `Done` menor que a espera), `cancel_while_asking_is_cancelled`, `cancel_before_the_question_is_read_is_cancelled` (a pergunta ainda no canal), `close_while_asking_answers_no`, `a_stray_answer_is_ignored` (não fecha a sessão), `two_questions_in_one_run`.
- [ ] **Step 2:** FAIL. **Step 3:** implementar; doc do módulo do worker ganha a seção "Questions". **Step 4:** passam.
- [ ] **Step 5: Commit** `feat(mongo): ask before destructive operations on production`

### Task 9: a confirmação na TUI

**Files:**
- Modify: `src/ui/modal.rs`, `src/app/{mod,exec,tabs}.rs` (onde fica `EditorTab`), `src/i18n.rs`, `CHANGELOG.md`
- Test: `tests/mongo_flow.rs`, snapshots novos `mongo_flow__confirm_op_80x24` (pt-BR) e `mongo_flow__confirm_op_en_80x24`

**Interfaces:**
- Consumes: `ConfirmOp`, `ConfirmOpAnswer`.
- Produces: `Modal::ConfirmOp { tab: u64, detail: String, class: OpClass, question: u64, scroll: usize, .. }`; `modal::CONFIRM_OP_GRACE: Duration` (400 ms); `EditorTab::question: Option<TabQuestion>` com `TabQuestion { run_id, question, op, class, detail }` (o id volta na resposta: uma segunda resposta atrasada não pode valer para a pergunta seguinte); `App::sync_op_question()`, chamada depois de cada evento.

Regras: `sync_op_question` abre o modal quando não há modal aberto e a aba ativa tem pergunta; fecha o `Modal::ConfirmOp` cuja aba não tem mais pergunta. Uma pergunta numa aba em segundo plano mostra no status `trf(MongoQuestionWaiting, title)`. `y` responde sim e `n` não, só depois do silêncio da decisão 19 (`CONFIRM_OP_GRACE`, 400 ms; `CONFIRM_OP_Y_GRACE`, 1 s), que cada tecla ignorada reinicia; `Esc` responde não na hora; `Enter` e o resto não fazem nada; o rodapé e os botões seguem o `Modal::SshHostKey`. Os testes esperam o prazo com um helper. A pergunta sai da aba quando é respondida, em `Done`/`Failed` do run, e quando a sessão acaba. O modal usa o título e as cores de `ConfirmDestructive` (título de produção, `detail`, `class.localized()` em cor de aviso) e a linha `tr(MongoConfirmOp)`.

- [ ] **Step 1: testes que falham:** `production_drop_asks_and_y_runs_it`, `enter_does_not_confirm`, `a_key_already_being_typed_does_not_confirm` (um `y` logo que o modal abre), `esc_stops_the_script_there` (a operação seguinte não roda; o erro é `OpDeclined`), `a_loop_of_drops_asks_each_time`, `a_question_waits_for_its_tab` (muda de aba durante o script; o modal só abre ao voltar), `another_modal_first` (com a paleta ou outro modal aberto, a pergunta abre quando ele fecha), `a_common_connection_never_asks`, e os dois snapshots.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. **Step 4:** passam. **Step 5: Commit** `feat(ui): confirm MongoDB operations on production`

Mensagens: `MongoConfirmOp` "The script is waiting. Run this operation?" / "O script está esperando. Rodar esta operação?"; `MongoQuestionWaiting` "{title}: an operation is waiting for your confirmation" / "{title}: uma operação espera a sua confirmação".

### Task 10: transações na sessão

**Files:**
- Create: `src/db/mongo/tx.rs`
- Modify: `src/db/mongo/{mod,backend,client,session,writes}.rs`, `src/db/mongo/engine/{shell,mod,writes}.rs`, `src/db/testing.rs`, `src/i18n.rs`

**Interfaces:**
- Produces:

```rust
// backend
async fn tx_support(&self) -> Result<TxSupport, DbError>;   // enum TxSupport { None, ReplicaSet, Sharded }
/// Whether the server takes writes to this collection in a transaction (not time-series nor capped).
async fn takes_tx_writes(&self, ns: &Ns, comment: &str) -> Result<bool, DbError>;
async fn begin_tx(&self) -> Result<(), DbError>;
async fn commit_tx(&self) -> Result<(), DbError>;   // sem transação aberta: Ok
async fn abort_tx(&self) -> Result<(), DbError>;    // idem
// `open_cursor`, `count_documents`, `distinct` e `write` ganham `tx: bool`: na transação aberta
// tx.rs
#[derive(Clone)] pub struct TxControl { .. }
impl TxControl {
    pub fn new(backend: Arc<dyn MongoBackend>, writes: WriteLog) -> TxControl;
    pub fn set_manual(&self, manual: bool); pub fn is_open(&self) -> bool;
    /// Whether a read goes in the transaction, opening it when it is the first operation.
    pub async fn read(&self, in_tx: bool) -> Result<bool, DbError>;
    pub async fn write(&self, op: WriteOp, comment: &str) -> Result<WriteReply, WriteError>;
    pub async fn commit(&self) -> Result<(), DbError>; pub async fn rollback(&self) -> Result<(), DbError>;
}
/// Whether the server takes this read in a transaction.
pub fn reads_in_tx(req: &CursorRequest) -> bool;
impl WriteOp { pub fn in_tx(&self) -> bool; }   // pela operação e pelo nome, sem perguntar ao servidor
WriteCounts::outside: u64          // escritas começadas fora de uma transação
WriteCounts::kept: u64             // completadas e permanentes: as de fora e as de cada commit que deu certo
WriteCounts::commit_unknown: bool  // um commit foi enviado e não teve resposta definitiva
FakeDocs::replica_set(self); FakeDocs::sharded(self); FakeDocs::capped(self, db, coll)
FakeDocs::fail_commit(self, nth: usize, error: DbError); FakeDocs::hold_commit(self, nth: usize)
```
  `EngineConfig` troca `writes` por `tx: TxControl`. `ops()` do falso ganha `begin`, `commit`, `abort`; uma escrita que falha dentro da transação a aborta, e a operação seguinte nela falha com `Transaction was aborted`.

Regras: decisões 11 a 14. No modo automático nada muda (`outside` conta tudo). `set_tx_mode(Manual)`: `tx_support` → em `None`, `Unsupported("transactions on a standalone MongoDB server")`; em `ReadOnly` sempre `Unsupported`, como nos outros drivers. Uma escrita com `in_tx() == false`, ou numa coleção em que `takes_tx_writes` é falso (guardado por coleção até `reset_context`), faz no modo manual `commit_tx` se há transação aberta, roda fora e soma `outside`. `commit_unknown` liga antes de enviar um commit e desliga com sucesso ou com um erro definitivo. `tx_state()` é `Open` com transação aberta. `reset_context` zera a soma e volta ao modo automático sem transação (a de um chamador que esqueceu é largada). `MongoWritesKept` e `CancelledAfterWrites` só quando `kept > 0` (ou uma escrita de fora está em voo), contando `kept`. Dentro da transação, `MongoInsertManyFailed` e `MongoBulkFailed` não aparecem: sai só o erro do servidor, porque o rollback desfaz o que a contagem diria.

No driver: `Arc<tokio::sync::Mutex<Option<ClientSession>>>`; as leituras com `tx` usam `SessionCursor`, travando por lote; `kill_ops` e `buildInfo` nunca travam. `begin_tx` passa `selection_criteria` = primário. Uma marca, ligada antes de cada operação da transação e desligada quando ela termina, diz ao `abort_tx` que houve uma interrompida: aí, além do `abort_transaction`, ele roda `killSessions: [session.id()]` em `admin` pelo cliente, sem a sessão, e a descarta. Um cursor guarda o número da transação em que abriu; se ela terminou, `next_batch` responde `tr(MongoCursorTxEnded)`. `hello` uma vez, guardado em `OnceCell`. Commit com o rótulo `UnknownTransactionCommitResult` → `DbError::Query` com `tr(MongoCommitUnknown)`.

- [ ] **Step 1: testes que falham:** tx.rs/sessão com o falso `replica_set()`: `a_script_commits_once` (`ops()`: `begin, find, insertOne, updateOne, commit`), `rollback_undoes_everything` (`server.docs` intacto), `ddl_commits_what_came_before` (`begin, insertOne, commit, drop, begin, insertOne`; `outside == 1`), `reads_the_server_refuses_go_outside` (tabela de `reads_in_tx`: `admin.x`, `system.views`, `$collStats` e `$indexStats` primeiro, `aggregate` de database → false; `find`, `$match` → true), `distinct_goes_outside_on_a_cluster`, `a_capped_collection_is_written_outside` (uma consulta por coleção), `a_cursor_ends_with_its_transaction`, `a_failed_implicit_commit_keeps_nothing` e `an_unanswered_implicit_commit_is_unknown` (cancelado no meio), `ddl_after_an_insert_keeps_both` (`insertOne; drop; erro` → `kept == 2`), `a_standalone_has_no_manual_mode`, `read_only_has_no_manual_mode`, `cancel_leaves_the_transaction_to_the_caller`, `commit_without_operations_talks_to_nobody`.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. **Step 4:** passam. **Step 5: Commit** `feat(mongo): run a session's operations in a transaction`

Mensagens: `MongoCursorTxEnded` "This cursor was read in a transaction that ended; read it whole first, with toArray()." / "Este cursor era lido numa transação que terminou; leia-o inteiro antes, com toArray()."; `MongoCommitUnknown` "The server did not confirm the commit: the script may have been applied. Check the data before you run it again." / "O servidor não confirmou o commit: o script pode ter sido aplicado. Confira os dados antes de rodar de novo.".

### Task 11: escrita sem interface

**Files:**
- Modify: `src/headless/{access,run,error}.rs`, `src/mcp/access.rs` (até a Task 13, `plan` devolve `ReadOnly` para o Mongo em `execute` também), `src/mcp/server.rs` (o teste que cita `MONGO_WRITES_LATER`), `tests/net_cli.rs` (idem)

**Interfaces:**
- Produces: `decide_in` no Mongo: `Plan::Write { implicit_commit: false }` com `write` e (fora de produção ou `allow_production`), senão `Plan::ReadOnly`; `QueryOutcome::atomic: Option<bool>`; `CliError::atomic: Option<bool>` com `with_atomic`; `access::refused(e: CliError, production: bool, flags: WriteFlags) -> CliError`, que troca uma recusa `ReadOnly` do Mongo por `Production` quando `flags.write && production && !flags.allow_production`, com as mesmas dicas do `decide`. Saem `opens_read_only`, `MONGO_WRITES_LATER`.

Algoritmo de `run_script` com escrita: `reset_context`; `set_tx_mode(Manual)` dentro do prazo (`Unsupported` → segue sem transação; outro erro sai); statements; no sucesso `commit` dentro do prazo (prazo estourado → `Timeout`, Ctrl+C → `Interrupted`, com o texto de `MongoCommitUnknown` e sem `atomic`); no erro `rollback` com teto de `STOP_GRACE`; lê `write_counts()`; `atomic` é `None` com `started == 0` ou `commit_unknown`, senão `outside == 0` no sucesso e, no erro, `outside == 0 && kept == 0`; `reset_context`. Num plano de escrita `run_one` recebe `read_only = false`: passar do limite de linhas não cancela nada (a sessão para de ler quando o receptor some), porque interromper um `getMore` pode abortar a transação. `stop` junta à mensagem o texto de um `CancelledAfterWrites` que a sessão devolver. O `summary` do sucesso, quando houve escrita, tem o `kind` mais forte e a soma de `affected` do script inteiro; sem escrita, o do último statement.

- [ ] **Step 1: testes que falham** (falso `replica_set()` salvo quando dito):
  - `mongo_writes_commit_and_say_atomic`: dois statements → `atomic == Some(true)`, `rows_affected` somado, as duas respostas em `log`.
  - `mongo_a_failure_undoes_the_script`: o segundo falha → erro com `atomic == Some(true)`, `docs` intacto.
  - `mongo_a_caught_write_error_still_undoes_everything` (Review Focus 1).
  - `mongo_standalone_says_not_atomic`: sucesso e erro com `Some(false)`; o que foi escrito fica.
  - `mongo_drop_in_a_script_is_not_atomic`; `mongo_a_reading_script_has_no_atomic`: `None`.
  - `mongo_timeout_rolls_back`; `mongo_commit_failures_are_errors` (com `fail_commit`); `mongo_a_held_commit_is_unknown` (prazo e interrupção).
  - `mongo_a_truncated_result_still_commits`, em replica set e em standalone (limite 1 sobre 500 documentos: sucesso, `truncated`, escrita gravada).
  - `mongo_a_standalone_timeout_counts_what_stayed`: a mensagem contém `trf(MongoCancelledAfterWrites…)` ou `MongoCancelledInFlight`.
  - `mongo_refusals_have_the_sql_codes`: sem flag → `read_only` com "--write" na dica; `--write` em produção → `production`; com as duas, `drop` → `destructive`, `runCommand({fakeAdmin: 1})` → `rejected`; leituras rodam em todos.
  - O teste `mongo_writes_are_refused_by_every_route` passa a cobrir só as rotas sem permissão.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. **Step 4:** passam. **Step 5: Commit** `feat(mongo): write scripts from the CLI and the MCP server`

### Task 12: o CLI

**Files:**
- Modify: `src/cli/{exec,render,help}.rs`, `CHANGELOG.md`, `docs/{en,pt-BR}/guides/cli.md`
- Test: `render.rs`, `help.rs`, `exec.rs`

- [ ] **Step 1: testes que falham:** `atomic_is_in_json_only_when_known` (no objeto de sucesso, depois de `rows_affected`, e dentro de `error`; ausente com `None`); `not_atomic_is_said_in_text` (linha "Note: not atomic: this server has no transactions, or an operation cannot run in one. If a script fails, some of what it wrote may stay." em `table` e no stderr dos outros; no erro, "Some of what the script wrote before the error may have stayed."); a ajuda de `query` e a regra geral citam `--write` no MongoDB, `atomic` e o que fica sem transação, sem "always read-only".
- [ ] **Step 2:** FAIL. **Step 3:** implementar; `exec.rs` aplica `access::refused`. O guia `cli.md` muda nos dois idiomas (regras, exemplo `--write` com MongoDB, `atomic`). **Step 4:** passam; `cargo test --test docs_links`.
- [ ] **Step 5: Commit** `feat(cli): --write on MongoDB`

### Task 13: o MCP

**Files:**
- Modify: `src/mcp/{access,server,tools,reply}.rs`, `docs/{en,pt-BR}/guides/mcp.md`, `CHANGELOG.md`, snapshot `tools_snapshot`

- [ ] **Step 1: testes que falham** (`mongo_runs_read_only_from_either_tool` e `mcp_mongo_execute_only_reads` dão lugar a estes): `access(Mongodb, …)` segue `write`/`allow_production` como no SQL; `query` recusa escrita com a dica do `execute` (ou "started without --write"); `mcp_mongo_execute_writes` (o `insertOne` chega, `atomic: true`, `log` com a resposta); `mcp_mongo_execute_on_production` (sem `--allow-production` → `production`, com as dicas do servidor); a chamada `query` seguinte à escrita vê o documento; `atomic` na resposta de erro. As dicas do MCP saem de uma função só, usada pela recusa do `plan` e pela da barreira.
- [ ] **Step 2:** FAIL. **Step 3:** implementar. A descrição de `execute` diz: num MongoDB roda um script inteiro, numa transação em replica set ou cluster, e num servidor sem transações responde `atomic: false` e o que foi escrito antes de uma falha fica; comandos administrativos não rodam. As instruções deixam de dizer "and only reads". **Step 4:** passam, snapshot conferido.
- [ ] **Step 5: Commit** `feat(mcp): execute writes to MongoDB`

### Task 14: `mongo80-rs` e os testes de integração

**Files:**
- Modify: `compose.yaml`, `CONTRIBUTING.md`, `tests/common/{mongo,net}.rs`, `tests/net_{mongo,cli,mcp}.rs`

Serviço `mongo80-rs`: `mongo:8.0`, `command: ["--replSet", "rs0", "--bind_ip_all", "--port", "27081"]`, `ports: ["27081:27081"]`, sem autenticação; o healthcheck inicia o replica set com o membro `localhost:27081` e só fica saudável com `db.hello().isWritablePrimary`. `CONTRIBUTING.md`: linha na tabela, "sem autenticação" também para ele e para que serve.

- [ ] **Step 1: testes** (coleções do `Scratch`), cada um nos três servidores salvo quando dito: CRUD com toda opção de uma linha da tabela da Task 2 que o servidor 6.0 aceita; `bulkWrite`; índices, `renameCollection`, `createView`, `drop` de coleção inexistente; `$out`; erro de `_id` duplicado em `insertMany` ordenado e não ordenado (a contagem da mensagem confere com o banco); cancelar um `updateMany` lento (`$where` com `sleep` não: usar `$function` ou um volume que demore, com o cancelamento verificado pelo tempo); `tx_support` `None` em `mongo60` e `mongo80`, `ReplicaSet` em `mongo80-rs`, também com `directConnection=true`. Só `mongo80-rs`: commit, rollback, erro capturado, `drop` no meio, cursor de leitura na transação com mais de um lote, cancelamento da **primeira** operação da transação, uma curta e uma demorada, seguido de rollback, sem deixar transação aberta (`$currentOp` com `idleSessions`) nem trava (outro cliente escreve no mesmo documento em menos de 5 s); coleções capped e time-series; `readPreference=secondaryPreferred` na URI; um cursor de mais de um lote atravessando um `drop` (a mensagem de `MongoCursorTxEnded`). CLI e MCP: escrita com `atomic` nos três e as recusas de produção.
- [ ] **Step 2:** `DBTUI_IT=1 scripts/it.sh mongo60 mongo80 mongo80-rs` → tudo passa. Um defeito achado aqui volta para o arquivo da task dona, com teste.
- [ ] **Step 3: Commit** `test(mongo): writes against real servers, with a replica set`

### Task 15: documentação e verificação final

**Files:**
- Modify: `README.md`, `docs/{en,pt-BR}/guides/mongodb.md`, `docs/{en,pt-BR}/reference/limitations.md`, visão geral, `docs/ARCHITECTURE.md`, `CONTRIBUTING.md` (o parágrafo do driver que não fala SQL), o site (`features.ts`, `landing.ts` onde dizem "só leitura"), `CHANGELOG.md`, spec (Status, §7.5, §7.8, §7.10, §7.11, §12), progresso

- [ ] **Step 1:** `grep -rniE "read-only|only read|somente leitura|só lê|só leitura" README.md docs site src/i18n.rs` e corrigir o que ficou falso; o que continua verdade (padrão do CLI, agente, usuário com papel `read`) fica. `guides/connections.md` e `guides/production-safety.md` (nos dois idiomas) dizem que toda conexão de produção começa em modo manual: no MongoDB, não.
- [ ] **Step 2:** o guia ganha "Writing"/"Escrita": o que roda, a tabela de §7.8, a confirmação, onde aparece a resposta, transação no CLI/MCP, `atomic`, 60 s, 16 MB por chamada, o que cancelar deixa, o cursor que não atravessa um `drop`, as leituras que ficam fora da transação, `writeConcern` numa operação (o servidor o recusa dentro da transação do CLI). Limitações: o terceiro argumento de `find` é ignorado; sem F7/F8 ainda, `insertOne` não põe o `_id` gerado no objeto do script.
- [ ] **Step 3:** spec: emendas da etapa 3 com as decisões 3, 6, 8, 9, 10, 13, 14, 15, 16 e 19 a 27.
- [ ] **Step 4:** todos os comandos dos Global Constraints e a integração da Task 14.
- [ ] **Step 5: Commit** `docs(mongo): writing to MongoDB`

## Deixado para as próximas etapas

- 4: modo manual, F7/F8 e indicador na TUI; explain; agente de IA (inclusive a pergunta no modo
  Livre); autocomplete dentro de filtros e pipelines.
- Sem etapa: "sim para todas" na confirmação; `bulk_write` nativo em servidores 8.0; o `_id` gerado
  de volta no objeto do script; orçamento maior para `insertMany`.

## Revisão do plano

- **Cobertura:** §5 linha 3 (escrita na TUI: 5–7; confirmação: 4, 8, 9; `--write`: 11, 12; MCP: 11,
  13; transação: 10, 11; `atomic`: 11–13; `mongo80-rs`: 14). §7.5 (resumo, resposta no texto, mais
  forte, cancelamento): 5, 7. §7.8 (tabela, protocolo): 4, 8, 9. §7.10 (tudo ou nada, descrição e
  ajuda): 11–13. §7.11 só no que o CLI usa: 10. Itens da 2c: 1.
- **Tipos entre tasks:** `WriteOp`/`WriteReply` (2 → 3, 5, 6, 10), `Verdict` (4 → 5, 8),
  `WriteLog`/`WriteCounts` (5 → 6, 7, 10, 11), `is_cancelled` (7), `OpQuestion` (8 → 9),
  `atomic` (11 → 12, 13).
- **Review Focus:** 1 → 11 e 14; 2 → 7; 3 → 6; 4 → 2 e 5; 5 → 8 e 9.

## Revisão independente do plano

Uma revisão independente do commit `a9216d3` deu "pronto, com correções": 2 críticos, 9
importantes, 11 menores, vários medidos contra MongoDB 6.0 e 8.0 reais. Todos foram aceitos e estão
no texto acima:

- **Críticos:** a transação que ficava aberta quando a primeira operação era cancelada (decisão 20);
  o `Enter` reflexo que confirmaria um `drop` em produção (decisão 19).
- **Importantes:** arquivos do MCP e de integração que a Task 11 quebrava; `Tunneled` sem
  `write_counts`; `kept` e `commit_unknown` no lugar de só `outside`; o corte por limite de linhas que
  cancelava um script de escrita; o cursor que não atravessa um commit; `readPreference`; coleções
  capped e time-series e `distinct` em cluster; a pergunta ainda no canal ao cancelar;
  `Report::interrupted` e o `stop` do CLI, que perdiam a contagem.
- **Menores:** listas de arquivos (Tasks 2, 7, 8), `batchSize` no teste do `$out`, opções de
  `aggregate` (decisão 21), `writeConcern`, `drop` por versão, `start` dentro do future, contagens
  omitidas dentro da transação, `runCommand` de leitura, o teste de integração da barreira, o
  snapshot em inglês e o Ctrl+C durante o commit.

Onde a revisão deixava escolha, a decisão foi: consultar o tipo da coleção em vez de só documentar o
erro 263, porque todo Atlas é replica set e a escrita ficaria impossível pelo CLI; e mensagem própria
para o cursor de uma transação encerrada, em vez de ler tudo antes do commit, que não tem teto.
