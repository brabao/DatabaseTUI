# MongoDB etapa 4 (transações, explain, agente, autocomplete) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Dar ao MongoDB na TUI o que o SQL já tem: transações com F7/F8, plano de execução na tela de plano, agente de IA e autocomplete de campos e operadores.

**Architecture:** O `TxControl` da etapa 3 ganha uma regra de abertura (primeira escrita, na TUI e no agente) e o worker passa a vigiar a transação que o servidor encerra sozinho. O explain avalia o statement no motor com uma política que só lê, pega o pedido do cursor final e manda o comando `explain`; `plan::mongo` converte a resposta. O agente ganha políticas próprias, e a pergunta do motor (`ConfirmOp`) chega ao diálogo dele. O autocomplete ganha uma análise de posição dentro dos argumentos, pura, e o app amostra só a coleção que o statement cita.

**Tech Stack:** Rust 2021 (1.94), tokio, `mongodb` 3.10 (ring), `bson` 3.1, `rquickjs` 0.15, ratatui, insta.

**Spec:** `docs/superpowers/specs/2026-12-12-mongodb-design.md` (§5 linha 4, §7.5, §7.7, §7.8, §7.11, §7.12, §7.13, §10, §11). Progresso: `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`.

**Pré-requisito:** etapa 3 concluída.

## Global Constraints

- Todo commit compila e passa, com `CARGO_INCREMENTAL=0`: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`. Na Task 12 também
  `cargo +1.94 check --all-targets --locked`, `scripts/check-tls-deps.sh` e
  `shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh`.
- Nenhuma crate nova; `Cargo.toml` e `Cargo.lock` não mudam. `rust-version` continua `1.94`.
- **Nada chega ao servidor antes de a política deixar** (spec §7.8). O que foi classificado é o que é
  enviado. A recusa e o "não" continuam não capturáveis por `try/catch`.
- Na dúvida, a barreira falha fechado. O modo Leitura do agente continua `Policy::ReadOnly`.
- **O CLI e o MCP não mudam de comportamento** com transações: a transação deles abre na primeira
  operação e qualquer falha a encerra (decisões 11 a 16, 26 e 27 da etapa 3).
- Toda operação enviada leva o comentário da sessão (`op_comment`).
- Todo item público tem doc comment em inglês, frases completas. Texto da TUI por `i18n` (en e
  pt-BR). Texto para o modelo (prompt, ferramentas, recusas) em inglês.
- Documentação pública (README, `docs/en`, `docs/pt-BR`, `CHANGELOG.md`, site) não cita outro
  cliente ou ferramenta de banco ("mongosh" pode); os dois idiomas têm os mesmos títulos.
- Snapshots `insta` mudam só nas tasks que dizem; cada diferença é conferida à mão.
- Testes que rodam o motor ou a sessão Mongo usam `#[tokio::test(flavor = "multi_thread")]`;
  falsos com host único por teste (`fake://<nome-do-teste>`).
- Teste da biblioteca que confere texto traduzido compara com `tr`/`trf`, nunca com o literal inglês.
- Commits em inglês, estilo convencional. Nada em `.superpowers/` vai para o git.

## Review Focus

1. **A pessoa pensa por mais de 60 s com a transação aberta**, talvez com o diálogo "confirmar ou
   desfazer?" na tela. O servidor já a desfez. Esperado: o indicador some, com um aviso de que nada
   foi salvo; nenhum F7 e nenhum "Confirmar" do diálogo diz que confirmou, e a aba não fecha como se
   tivesse salvo. Task 1 (`a_commit_behind_a_failed_first_write_says_nothing_was_saved`), Task 3
   (`an_expired_transaction_is_noticed_while_idle`,
   `a_commit_during_the_check_says_nothing_was_saved`), Task 4
   (`the_close_dialog_after_expiry_does_not_say_saved`) e Task 11 no servidor real.
2. **F7 com uma página de resultado pela metade.** Esperado: a leitura para sem cancelar nada no
   servidor e o commit grava. Task 2 (`commit_behind_a_pending_page_commits`).
3. **O primeiro statement de uma transação falha** (chave duplicada). Esperado: nada fica aberto e a
   pessoa não precisa de F8 para seguir; se havia trabalho anterior, a aba mostra `TX!`. Task 1
   (`a_failure_in_the_statement_that_opened_it_leaves_nothing_open`).
4. **O agente, no modo Livre, roda algo que a transação não leva** (`createIndex`, `$out`, coleção
   capped). Isso gravaria o que veio antes, sem volta. Esperado: uma pergunta que diz isso, antes de
   enviar qualquer coisa. Task 7 (`the_agent_asks_before_leaving_the_transaction`).
5. **O cursor está dentro de um filtro de uma coleção cujo nome ainda está sendo digitado, ou que não
   existe.** Esperado: nenhuma amostra é pedida ao servidor; os operadores aparecem assim mesmo.
   Task 10 (`fields_are_asked_once_and_only_for_a_listed_collection`).

## Decisões deste plano

Cada uma com o motivo e o custo se estiver errada. As que mudam o spec entram nele na Task 12.

Medido num replica set 8.0: `explain` dentro de uma transação é o erro 263; um `find` numa coleção
que não existe roda dentro da transação e não a encerra; depois do prazo, a leitura e o commit
respondem 251 (`NoSuchTransaction`), e uma operação em voo na hora, 290; `explain` de `update` ou de
`$out` não altera nada. Com o prazo padrão, a transação só morreu aos 80 s (o servidor varre de tempos
em tempos), e ler nela não estende o prazo. `getParameter` dá erro 13 para um usuário `readWrite`.
Um `explain` com medidas de um `find` que falha responde `ok: 1`, com `executionSuccess: false`.

1. **Na TUI e no agente, a transação abre na primeira escrita**, não na primeira operação; uma
   leitura só entra numa transação já aberta. Muda o §7.11. Motivo: o servidor encerra uma transação
   60 s depois de aberta, e em produção o modo manual é o padrão; se um `find` a abrisse, quem só
   consulta veria erros a cada minuto. O CLI e o MCP seguem abrindo na primeira operação, porque o
   script inteiro roda de uma vez. Custo: um script da TUI que lê e depois escreve não tem as duas
   coisas no mesmo snapshot.
2. **Falhou o statement que abriu a transação: a sessão a desfaz sozinha** (TUI e agente), cancelar
   incluído. Nada de outro statement se perde. Se a transação já tinha trabalho, ela fica como
   `TxState::Failed` (`TX!`), e só F8 (ou F7, que a desfaz e diz por quê) a termina. **Na do agente, o
   app já a desfaz ao ver `Failed`** (como hoje no SQL) e avisa o modelo: sem savepoint no Mongo,
   qualquer erro ou tempo esgotado perde tudo que o agente ainda não teve confirmado, e o prompt diz
   isso. Um script que captura a falha e termina bem conta como falha: ele não gravou nada. **Quando a
   sessão desfaz sozinha, por esta decisão ou pela 6, ela guarda o motivo, e o próximo `commit()` sem
   transação aberta devolve esse erro uma vez**; um statement novo o apaga. Motivo: um F7 já na fila
   encontraria "nada aberto" e o app diria "confirmado". Custo: a sessão decide um rollback que a
   pessoa não pediu, sempre de algo que já não podia ser confirmado.
3. **`release_policy` responde `DrainOnly` em modo manual.** O `send_docs` para no primeiro envio que
   falha, então "drenar" não lê o resto da coleção. Motivo: `CancelThenDrain` interromperia uma
   operação, e isso encerra a transação que o F7 quer confirmar. Custo: soltar uma página espera o
   lote em voo.
   **Mudou na execução (Task 2):** só com uma transação aberta; sem nenhuma, vale `CancelThenDrain`
   também em modo manual. Motivo: cancelar uma leitura fora de transação não perde nada, e esperar
   por ela levava 2,45 s em vez de 8,6 ms. O lote em voo pode ser de até 100 documentos.
4. **O app pergunta à sessão se ela tem modo manual** (`Session::manual_tx`), e
   `SessionEvent::Connected` leva a resposta. Sem suporte, a sessão da aba abre em autocommit em vez
   de falhar; **a do agente falha** (nunca cai para autocommit: o modo Livre promete que só a pessoa
   confirma). Custo: numa conexão de produção standalone, o padrão "manual" vira autocommit; o
   indicador diz o motivo, e a barra avisa ao conectar.
5. **`ConnectionConfig::initial_tx_mode` vale para o Mongo como para os outros**, e o formulário
   mostra o campo Transações. Custo: em produção num replica set, uma escrita na TUI passa a esperar
   F7, com 60 s de prazo. É o mesmo que os outros bancos fazem, e o erro possível é perder a escrita,
   nunca gravar sem querer.
6. **O worker vigia o prazo.** Com a transação aberta e a sessão parada, ele chama `check_tx` a partir
   do prazo (`transactionLifetimeLimitSeconds` lido por `getParameter`; 60 s se o servidor não
   deixar ler, que é o caso de quem não é administrador) e depois a cada 10 s. A repetição é
   necessária: a primeira checagem costuma passar, porque o servidor varre com atraso. A checagem é um `find` de um documento na transação; o erro 251 a
   dá por encerrada. Motivo: um `TX` que mente faz a pessoa crer que ainda pode confirmar. Custo: quem
   escreve sem poder ler perde a transação na checagem, mas só depois do prazo; um servidor com prazo menor que não deixa ler
   o parâmetro é percebido tarde. Uma página pendente segura a sessão e adia a checagem. Cada
   checagem tem limite de 2 s: passado ele, nada muda e a próxima tenta de novo.
7. **Ao abrir, a barra de status diz o prazo.** Custo: uma linha por transação.
8. **O explain vale para o `find` ou o `aggregate` com que o statement termina, sem nenhuma leitura
   dele.** O statement roda no motor com `Policy::Explain` (só leituras), porque o cursor pode depender
   de um `findOne` anterior. Outro valor final (`findOne`, `countDocuments`, um array) é um erro que
   diz o que fazer. Custo: quem quer o plano de um `updateMany` escreve o `find` com o mesmo filtro.
9. **O explain roda fora da transação** (o servidor o recusa dentro) e não a encerra. **As leituras que
   vêm antes dele no statement também**: uma delas que falhasse encerraria a transação da pessoa.
   Custo: nem elas nem os números do `analyze` veem o que a transação escreveu.
10. **`cursor.explain(verbosidade)`** devolve o documento, com `queryPlanner` como padrão e as três
    verbosidades do servidor; com `$out` ou `$merge` é erro. Por ele o CLI e o MCP têm explain, sem
    comando nem ferramenta novos. `db.<coleção>.explain()` não existe. Custo: uma forma a menos que o
    mongosh.
11. **A árvore vem do que o servidor escolheu** (`winningPlan`; em planos SBE, `queryPlan`), com as
    medidas de `executionStats`. Medidas de uma execução que falhou são o erro do statement, não um
    plano. Em SBE os estágios medidos são outros: cada nó recebe os números do
    primeiro estágio, em pré-ordem, com o mesmo `planNodeId`. Custo: `docsExamined` por nó pode faltar
    em SBE; os totais aparecem na raiz.
12. **Duas políticas para o agente Livre**, `Agent` e `AgentProduction`:

    | Classe | dentro da transação | fora dela |
    |---|---|---|
    | Leitura | roda | roda |
    | Escrita | roda | pergunta |
    | Destrutiva | roda; em produção pergunta | pergunta |
    | Administrativa | — | pergunta |

    "Fora" é o que a transação não leva, o tipo da coleção incluído. Motivo: é o que o modo Livre faz
    em SQL (o commit implícito do MySQL pergunta sempre). Custo: um `createIndex` do agente sempre
    para numa pergunta.
13. **A pergunta do agente usa o diálogo dele** (`Modal::AiConfirm`), com a regra de silêncio do `y` da
    etapa 3, e o tempo de espera não conta no limite do statement.
14. **Numa conexão Mongo a ferramenta se chama `run_query`** (campo `query`); `run_sql` é aceito como
    sinônimo. Um statement por chamada. O texto impresso e a resposta das escritas vão para o modelo,
    com o mesmo teto dos resultados.
15. **O autocomplete amostra só a coleção citada**, uma vez por sessão do app, pela mesma
    `MetadataRequest::Table` da árvore, e só se ela está na lista de coleções já carregada. Responde à
    pendência da 2b (decisão 6). Custo: um `$sample` de `sample_size` documentos por coleção usada.
16. **Depois de um estágio que troca os documentos** (`$group`, `$bucket`, `$bucketAuto`,
    `$sortByCount`, `$count`, `$replaceRoot`, `$replaceWith`, `$facet`), valem só os campos que ele e os
    seguintes nomeiam no texto; `$project`, `$addFields`, `$set`, `$lookup` e `$unwind` somam. Custo:
    depois de `$replaceRoot`, a lista pode ficar vazia.
17. **`find`, `findOne`, `countDocuments` e `distinct` recusam opção desconhecida**, como as escritas
    já fazem. Custo: um script que passava uma opção ignorada passa a falhar, com a lista das aceitas.

## Mapa de arquivos

| Arquivo | O quê | Task |
|---|---|---|
| `src/db/mongo/tx.rs`, `session.rs`, `src/db/testing/docs.rs` | regra de abertura, `TxState::Failed`, rollback próprio, prazo | 1, 3 |
| `src/db/mod.rs`, `net.rs`, `worker.rs` | `manual_tx`, `tx_check_at`, `check_tx`, `Connected::manual_tx` | 2, 3 |
| `src/app/{tx,exec,tabs,draw,buttons}.rs`, `src/config/connections.rs`, `src/ui/modal/connection_form.rs` | modo manual na TUI | 4 |
| `src/db/mongo/{backend,client,barrier}.rs`, `engine/*`, `src/mongo/methods.rs` | comando `explain`, opções de leitura | 5 |
| `src/plan/{mod,mongo}.rs`, `tests/fixtures/plan/mongo*` | conversor | 6 |
| `src/db/mongo/{barrier,session}.rs`, `engine/{shell,question}.rs`, `src/db/types.rs` | políticas do agente | 7 |
| `src/ai/{guard,prompt,tools}.rs`, `src/app/ai/*`, `src/ui/modal.rs` | o agente | 8 |
| `src/mongo/{complete,operators}.rs` (`complete/` se passar de 1000 linhas) | análise e candidatos | 9 |
| `src/app/completion/*`, `src/metadata.rs` | carga dos campos | 10 |
| `tests/net_mongo.rs` | servidor real | 11 |
| `docs/`, `README.md`, `CHANGELOG.md`, `site/`, spec, progresso | documentação | 12 |

---

### Task 1: a transação da TUI na sessão

**Files:** `src/db/mongo/tx.rs`, `src/db/mongo/session.rs`, `src/db/mongo/engine/tests/test_support.rs` (chama `TxControl::new`), `src/db/testing/docs.rs`, `src/db/types.rs` (doc de `TxState::Failed`), `src/i18n.rs`; testes nos módulos de `tx.rs` e `session.rs`.

**Interfaces:**
- Produces: `pub enum OpensOn { AnyOperation, Write }`; `TxControl::new(backend, writes, opens_on: OpensOn)`; `TxControl::state(&self) -> TxState` (`Failed` quando algo a encerrou, `Unknown` com o commit sem resposta, `Open`, `Idle`); `TxControl::undo(&self, why: DbError)`, o rollback que guarda o motivo para o próximo `commit()`. `MongoSession` escolhe `Write` quando `target.attended || target.agent`, senão `AnyOperation`.

- [ ] **Step 1:** testes que falham (falso com `.replica_set()`, sessão `attended`, modo manual):
  - `a_read_alone_opens_no_transaction`: `db.c.find()` → `tx_state() == Idle`, `begin` não foi chamado; depois de `insertOne`, um `find` vai com `tx: true`.
  - `an_unattended_session_opens_on_the_first_read`: sessão do CLI, `findOne` → `Open`.
  - `a_failed_read_before_the_transaction_ends_nothing`: `find` que falha, depois `insertOne` e `commit()` → Ok.
  - `a_failure_in_the_statement_that_opened_it_leaves_nothing_open`: `insertOne` com chave duplicada → `Err`, `Idle`, um `abort` no falso; o `insertOne` seguinte roda. O mesmo com cancelamento.
  - `a_failure_after_earlier_work_waits_for_the_rollback`: um statement que escreve, outro que falha → `Failed`; um terceiro falha com `MongoTxFailed`; `rollback()` → `Idle`, nada escrito.
  - `a_caught_failure_in_the_first_statement_is_an_error`: `try { insertOne(dup) } catch (e) {}; 1` → `Err` com `MongoTxUndone`, `Idle`.
  - `a_commit_behind_a_failed_first_write_says_nothing_was_saved`: a primeira escrita falha, `commit()` → `Err` com `MongoTxUndone`; outro `commit()` → Ok; com um statement bom no meio, o primeiro já é Ok.
  - `a_cancelled_read_ends_the_transaction`: transação com trabalho, um `find` cancelado no meio → `Failed`.
- [ ] **Step 2:** rodar `cargo test --lib db::mongo` e ver os oito falharem.
- [ ] **Step 3:** implementar. O rollback próprio fica em `MongoSession::execute`, depois do statement, só com `OpensOn::Write` e quando não havia transação antes dele. Se ele falhar, o estado fica `Failed`. Cancelar larga o future da operação, e nada depois do `await` roda: o `TxControl` marca a operação da transação como em voo antes do `await` e desmarca depois, e uma que ficou marcada conta como falha (como `send_commit` já faz). Uma escrita desfeita não conta em `MongoWritesKept`.
- [ ] **Step 4:** ajustar os testes da etapa 3 que esperavam `Open` depois de uma falha; nenhum outro resultado deles muda. Conferir que `src/headless/` não compara `tx_state()` com `Open`.
- [ ] **Step 5:** gate e commit `feat(mongo): a transaction of the TUI opens on the first write`.

### Task 2: o worker e o modo manual

**Files:** `src/db/mod.rs`, `src/db/net.rs`, `src/db/worker.rs`, `src/db/mongo/session.rs`, `src/db/testing.rs`; `tests/worker.rs`, `tests/net_pg.rs` e `tests/net_mysql.rs` (padrões de `Connected` sem `..`).

**Interfaces:**
- Consumes: `TxControl::state`, `OpensOn` (Task 1).
- Produces: `async fn Session::manual_tx(&mut self) -> Result<bool, DbError>` (padrão `Ok(true)`; Mongo: política que escreve e `tx_support() != None`), repassado por `Tunneled`; `SessionEvent::Connected { .., manual_tx: bool }`.

- [ ] **Step 1:** testes em `tests/worker.rs`: `a_tab_on_a_standalone_opens_in_autocommit` (modo pedido `Manual` → `Connected { manual_tx: false }`, `TxState { Idle, Auto }`); `the_agent_never_falls_back_to_autocommit` (`SessionSpec::agent` com `read_only: false` no standalone → `ConnectFailed(Unsupported)`); `commit_behind_a_pending_page_commits` (Mongo manual: insere, `find` de 1200 documentos com a página cheia, `Commit` → nenhum `kill_ops`, `TxDone { Commit, Ok }`, os dados no falso); `a_cancel_in_the_transaction_reports_failed` (depois de um statement que escreveu → `TxState::Failed`).
- [ ] **Step 2:** rodar `cargo test --test worker` e ver falharem.
- [ ] **Step 3:** implementar. `release_policy` do Mongo: `DrainOnly` em modo manual, senão `CancelThenDrain`. O worker recebe do `SessionSpec` se a sessão é do agente. Atualizar a doc do módulo do worker (conexão, liberação, e o `Failed` que deixa de ser só do PostgreSQL).
- [ ] **Step 4:** gate e commit `feat(mongo): manual transactions in the worker`.

### Task 3: a transação que o servidor encerra

**Files:** `src/db/mod.rs`, `src/db/net.rs`, `src/db/worker.rs`, `src/db/mongo/{backend,client,tx,session}.rs`, `src/db/testing/docs.rs`, `src/i18n.rs`; `tests/worker.rs`, `tests/net_pg.rs`, `tests/net_mysql.rs`.

**Interfaces:**
- Produces: `fn Session::tx_check_at(&self) -> Option<Instant>` (padrão `None`); `async fn Session::check_tx(&mut self) -> Result<(), DbError>` (padrão Ok); `async fn MongoBackend::tx_lifetime(&self) -> Duration` (60 s quando o servidor não diz); `Msg::MongoTxExpired`, `Msg::MongoTxCheckFailed`; `fn Session::tx_limit(&self) -> Option<Duration>` (padrão `None`; Mongo: o prazo, lido por `manual_tx`) e `SessionEvent::Connected { .., tx_limit: Option<Duration> }`; `FakeDocs::tx_lifetime(Duration)` e `FakeDocsServer::expire_tx()`.
- Texto: en `The server ended the transaction (by default it does after 60 seconds): nothing in it was saved.`; pt-BR `O servidor encerrou a transação (por padrão, depois de 60 segundos): nada dela foi salvo.`

- [ ] **Step 1:** testes: `an_expired_transaction_is_noticed_while_idle` (worker, prazo de 50 ms no falso, `expire_tx` → `TxNotice(MongoTxExpired)` e depois `TxState { Idle, Manual }`, sem comando nenhum); `a_longer_lifetime_keeps_the_transaction` (a checagem passa → nenhum evento, e o `Commit` grava); `an_expired_commit_says_so` (`commit()` com o erro 251 → `MongoTxExpired`, `Idle`); `a_statement_in_an_expired_transaction_says_so`; `a_commit_during_the_check_says_nothing_was_saved` (o `Commit` chega com a checagem em voo e a transação morta → `TxDone { Commit, Err(MongoTxExpired) }`); `a_stuck_check_does_not_hold_the_session` (a checagem não responde → um `Close` termina em até 2 s); `a_lost_connection_in_the_check_is_a_disconnect` (`Disconnected { tx_lost: true }`).
- [ ] **Step 2:** ver falharem.
- [ ] **Step 3:** implementar. `tx_check_at` = abertura + prazo + 1 s, depois 10 s após cada checagem; `None` sem transação aberta ou com ela já falhada. O `select!` do worker entre comandos espera também esse instante; um comando que chega tem prioridade. A checagem é um `find` com `limit: 1` e projeção de `_id` na coleção da última escrita. A sessão com `OpensOn::Write` troca os códigos 251 e 290 por `MongoTxExpired`; as do CLI e do MCP ficam com o texto do servidor. Um `check_tx` que falha leva a `TxControl::undo`, `TxNotice` e `TxState`; o aviso é `MongoTxExpired`, ou `MongoTxCheckFailed` para outro erro (en `The transaction failed and was undone: nothing in it was saved.`; pt-BR `A transação falhou e foi desfeita: nada dela foi salvo.`). `ConnectionLost` segue o caminho normal de conexão perdida. Limite de 2 s por checagem (decisão 6).
- [ ] **Step 4:** gate e commit `feat(mongo): notice a transaction the server ended`.

### Task 4: modo manual na TUI

**Files:** `src/app/{tx,exec,tabs,draw,buttons}.rs`, `src/config/connections.rs`, `src/ui/modal/connection_form.rs`, `src/i18n.rs`; `tests/mongo_flow.rs`, `tests/app_flow.rs`; snapshots do formulário do Mongo.

**Interfaces:**
- Consumes: `Connected::{manual_tx, tx_limit}`, `TxNotice(MongoTxExpired)`, o erro guardado de `commit()`.
- Produces: `EditorTab::manual_tx: Option<bool>` (`None` sem sessão); `Msg::MongoTxOpened`, `Msg::MongoStandaloneNoTx`. Some `Msg::MongoNoTransactions` e `App::refuse_mongo_tx`.
- Textos: `MongoTxOpened` en `Transaction open: {commit} commits, {rollback} rolls back. The server undoes it after about {secs} s.`, pt-BR `Transação aberta: {commit} confirma, {rollback} desfaz. O servidor a desfaz após cerca de {secs} s.`; `MongoStandaloneNoTx` en `This MongoDB server is standalone: only a replica set or a cluster has transactions.`, pt-BR `Este servidor MongoDB é standalone: só um replica set ou um cluster tem transações.`

- [ ] **Step 1:** testes em `tests/mongo_flow.rs`: `mongo_manual_mode_commits_with_f7` e `..._rolls_back_with_f8` (dados no falso, indicador `TX` e depois `MANUAL`); `production_starts_in_manual_on_a_replica_set`; `a_standalone_stays_in_autocommit_and_says_why` (alternar pela paleta e a dica do indicador mostram `MongoStandaloneNoTx`; F7 diz `NoTransaction`); `opening_a_transaction_says_its_limit`; `closing_the_tab_asks_about_the_transaction`; `the_close_dialog_after_expiry_does_not_say_saved` (o diálogo aberto, a transação expira, "Confirmar" → a aba continua aberta com `MongoTxExpired`, nunca `TxCommitted`; o mesmo ao sair do app e com o diálogo do agente); `running_again_while_a_statement_runs_asks_first`. Em `connections.rs`, `initial_tx_mode_is_the_same_on_mongo`.
- [ ] **Step 2:** ver falharem; tirar de `sql_features_answer_cleanly_on_a_mongo_tab` só a parte das transações.
- [ ] **Step 3:** implementar. `next_session_mode` responde `Auto` quando a aba sabe que não há modo manual. `MongoStandaloneNoTx` vai à barra ao conectar se `chosen_mode` é `Manual` ou se o padrão da conexão era manual (produção). `tx_close_chosen` confere de novo se a transação ainda existe: se não, cancela a ação que esperava e mostra o aviso. Vale para os dois alvos e para todos os bancos. `MongoTxOpened` sai na passagem de `Idle` para `Open` de uma aba Mongo; o prazo é o `tx_limit` do `Connected`. Corrigir o comentário de `run_active` que diz que uma sessão Mongo nunca está em transação.
- [ ] **Step 4:** conferir as diferenças de snapshot (campo Transações no formulário, en e pt-BR). Gate e commit `feat(tui): manual transactions on MongoDB`.

### Task 5: o comando `explain`

**Files:** `src/db/mongo/{backend,client,barrier,session}.rs`, `src/db/mongo/engine/{mod,shell}.rs` e o prelúdio, `src/mongo/methods.rs`, `src/plan/mod.rs` (só o formato), `src/result.rs` (`raw_text_of`), `src/headless/error.rs`, `src/db/testing/docs.rs`, `src/i18n.rs`; testes do motor e da sessão.

**Interfaces:**
- Produces: `pub enum Verbosity { QueryPlanner, ExecutionStats, AllPlansExecution }`; `async fn MongoBackend::explain(&self, req: &CursorRequest, verbosity: Verbosity, comment: &str) -> Result<Document, DbError>`; `Policy::Explain` (leitura roda, o resto é recusado com `Msg::MongoExplainRefused`); `Engine::eval_with(&self, stmt: &str, generation: u64, policy: Policy) -> Evaluated`; `PlanFormat::MongoJson`; `FakeDocs::explained(Document)`.

- [ ] **Step 1:** testes da sessão: `explain_sends_the_final_cursor` (`db.c.find({a: 1}).sort({b: 1})` → um comando com `verbosity: "queryPlanner"`, filtro e sort, nenhum `find`; `maxTimeMS` e `comment` ao lado de `explain`, não dentro; `limit(-5)` vira `limit: 5, singleBatch: true`; `writeConcern` não vai; com `analyze`, `executionStats` e `analyzed: true`); `explain_runs_what_comes_before` (`const x = db.a.findOne(); db.c.find({k: x.k})`); `explain_refuses_a_write` (`updateMany`, `$out`: `OpRefused`, nada enviado); `explain_needs_a_cursor` (`findOne()`, `use x`, um cursor já lido → `MongoExplainNeedsCursor`); `explain_stays_out_of_the_transaction` (com uma aberta: o comando e o `findOne` que vem antes vão fora; se o `findOne` falha ou é cancelado, o commit ainda grava); `a_failed_execution_is_an_error` (`executionSuccess: false`, no topo e em `stages[0].$cursor` → `DbError::Query` com o `errorMessage`); `explain_can_be_cancelled`.
  Testes do motor: `cursor_explain_returns_the_document`, com as três verbosidades, uma inválida (erro que lista as aceitas) e um pipeline com `$merge` (erro); `reads_refuse_unknown_options` (`find({}, {}, {foo: 1})`, `countDocuments({}, {foo: 1})`, `distinct("a", {}, {foo: 1})` → erro com as aceitas, nada enviado).
- [ ] **Step 2:** ver falharem.
- [ ] **Step 3:** implementar. `RawPlan::text` é o JSON estendido relaxado e indentado da resposta, sem `$clusterTime` e `operationTime`. O servidor ignora em silêncio um `maxTimeMS` posto no comando de dentro, e o `kill_ops` só casa com o `comment` de fora. `MongoExplainNeedsCursor`: en `Explain needs a statement that ends with a find or an aggregate, not yet read.`; pt-BR `O explain precisa de um statement que termine com um find ou um aggregate, ainda não lido.` `MongoExplainRefused`: en `Explain runs only reads: {op} was not run.`; pt-BR `O explain só roda leituras: {op} não foi executado.` O teste que confere `methods.rs` contra o prelúdio cobre `explain`.
- [ ] **Step 4:** gate e commit `feat(mongo): explain a find or an aggregate`.

### Task 6: o plano na tela

**Files:** criar `src/plan/mongo.rs` e `tests/fixtures/plan/mongo60/`, `mongo80/`; modificar `src/plan/mod.rs`, `src/app/{exec,plan}.rs`, `src/ui/plan_view.rs`, `src/i18n.rs`, `tests/fixtures/plan/README.md`; `tests/plan_flow.rs`, `tests/mongo_flow.rs`.

**Interfaces:**
- Consumes: `PlanFormat::MongoJson` e o texto da Task 5.
- Produces: `plan::mongo::convert(text: &str) -> Option<Converted>`.

Regras do conversor:
- `winningPlan` (ou `winningPlan.queryPlan`): `stage` é a operação; `inputStage`, `inputStages` e `shards` são os filhos (num `find` em cluster, o item de `shards` traz o estágio um nível abaixo). Com medidas, a árvore clássica vem de `executionStats.executionStages`; em SBE, decisão 11, e a busca do `planNodeId` desce também por `outerStage`, `innerStage`, `thenStage`, `elseStage` e as outras chaves cujo valor é um estágio (a regra é: todo valor com `stage`, ou lista deles).
- `stages` (pipeline): o primeiro item é a folha, qualquer que seja o nome (`$cursor`, `$geoNearCursor`, `$indexStats`, `$queue`); o plano e as medidas do `$cursor` estão dentro dele. Cada estágio seguinte é o pai do anterior, com o nome do estágio.
- `aggregate` em cluster: sem `queryPlanner` nem `stages` no topo; `shards` é um mapa de nome para plano, e a raiz `SHARDS` tem um filho por shard.
- Objeto: o índice em `IXSCAN`, a coleção em `COLLSCAN` e `FETCH`, `foreignCollection` em `EQ_LOOKUP`.
- `Actual { rows: nReturned, loops: 1, total_ms: executionTimeMillisEstimate }`; sem custo nem linhas estimadas.
- Propriedades, quando existem: `keyPattern`, `indexBounds`, `direction`, `filter`, `sortPattern`, `usedDisk`, `limitAmount`, `skipAmount`, `transformBy`, `strategy`, `localField`, `foreignField`, `keysExamined`, `docsExamined`; na raiz, `totalKeysExamined`, `totalDocsExamined` e o número de `rejectedPlans`.

- [ ] **Step 1:** gravar as respostas reais de 6.0 e 8.0 (contêineres descartáveis) para: COLLSCAN com filtro; IXSCAN + FETCH + SORT; `$match` + `$group`; `$lookup` + `$facet`; cada uma com e sem medidas. O README das fixtures diz como.
- [ ] **Step 2:** testes: `collscan`, `index_fetch_sort`, `group_by_plan_node_id`, `pipeline_stages_nest`, `sharded_plan_has_a_child_per_shard` (as duas formas, `find` e `aggregate`, gravadas de um cluster descartável), `a_measured_scan_under_a_join_is_found` (SBE), `unreadable_keeps_the_raw_text`; em `tests/mongo_flow.rs`, `ctrl_e_shows_the_plan` e `explain_analyze_in_production_asks_nothing`.
- [ ] **Step 3:** ver falharem; implementar; tirar a recusa de `run_active` e `Msg::MongoExplainLater`; ajustar a parte do explain em `sql_features_answer_cleanly_on_a_mongo_tab`.
- [ ] **Step 4:** gate e commit `feat(plan): MongoDB plans`.

### Task 7: a política do agente

**Files:** `src/db/mongo/barrier.rs`, `src/db/mongo/{session,tx}.rs`, `src/db/mongo/engine/{mod,shell,question,writes,ddl,bulk}.rs`, `src/db/types.rs`, `src/db/worker.rs`, `src/headless/{run,error}.rs`; testes do motor e da barreira.

**Interfaces:**
- Produces: `Policy::Agent`, `Policy::AgentProduction`; `Policy::verdict(self, class: OpClass, outside: bool) -> Verdict`; `TxControl::stays_inside(&self, op: &WriteOp, comment: &str) -> Result<bool, DbError>`, e o mesmo para o `bulkWrite` inteiro, pela coleção dele (ele é `Plan::Bulk`, não um `WriteOp`); `OpQuestion::leaves_tx: bool` (a operação roda fora da transação) e `OpQuestion::saves_earlier: bool` (há trabalho aberto que ela gravaria); os dois em `SessionEvent::ConfirmOp`.
- `Policy::for_target`: `read_only` → `ReadOnly`; `agent` → `AgentProduction` em produção, senão `Agent`; o resto igual.

- [ ] **Step 1:** testes: `the_agents_table` (as doze células da decisão 12, e as políticas antigas sem mudança para os dois valores de `outside`); `a_read_only_agent_only_reads`; `the_agent_asks_before_leaving_the_transaction` (`createIndex`, `aggregate([... $out])`, `insertOne` e `bulkWrite` numa capped → pergunta com `leaves_tx: true`, nada enviado antes do sim; o não deixa a transação aberta); `the_agent_writes_without_asking_inside` (`insertOne`, `deleteMany({})` fora de produção); `the_agent_asks_to_empty_a_production_collection`; `an_admin_command_of_the_agent_asks` (`runCommand({shutdown: 1})` nunca chega ao falso sem o sim).
- [ ] **Step 2:** ver falharem.
- [ ] **Step 3:** implementar. A recusa continua antes da conversão em `WriteOp`; a pergunta vem depois dela, quando se sabe se a operação fica dentro. A consulta do tipo da coleção que falha é uma pergunta com `leaves_tx: true`. `manual_tx` da Task 2 aceita as políticas novas. `src/headless/error.rs` nomeia as três políticas novas em vez de cair no `_`.
- [ ] **Step 4:** gate e commit `feat(mongo): policies for the AI agent`.

### Task 8: o agente numa conexão Mongo

**Files:** `src/ai/{guard,prompt,tools,conversation}.rs`, `src/app/ai/{mod,session,free,calls}.rs`, `src/ui/{modal,ai_panel}.rs`, `src/i18n.rs`; `tests/ai_flow.rs`.

**Interfaces:**
- Consumes: Task 7; `SessionEvent::{ConfirmOp, Log, TxNotice}`.
- Produces: `guard::check_script(src: &str) -> Result<(), Rejection>` (`Empty`, `Several`); `Rejection::message(self, lang: Language)`; `tools::specs(lang: Language)`; `prompt::system_prompt(cx)` com `PromptContext::language`; `mode_message(mode, lang)`; `AiConfirmKind::MongoOp { class: OpClass, leaves_tx: bool }`; `SqlRun::{question: Option<AskedOp>, log: String, waited: Duration}`. `AskedOp { id: u64, detail: String, class: OpClass, leaves_tx: bool, saves_earlier: bool }` são dados: o canal da resposta fica no worker. Some `Msg::AiMongoLater` e `AiBlocker::Unsupported`.

- [ ] **Step 1:** testes em `tests/ai_flow.rs`: `mongo_agent_reads` (`run_query` com `db.c.find()` → linhas para o modelo); `mongo_agent_cannot_write_in_read_only` (nada no falso; o modelo recebe a recusa); `mongo_agent_hears_what_was_printed` (`print` e a resposta de `insertOne`); `mongo_free_mode_writes_in_the_users_transaction` (F7 grava, F8 desfaz); `mongo_agent_question_waits_without_timing_out` (limite de 1 s, resposta depois de 2 s, a operação roda); `mongo_agent_question_declined` (o modelo sabe e a transação segue); `mongo_free_mode_on_a_standalone_says_why`; `mongo_expired_transaction_reaches_the_model`, também depois de um sim a uma operação de fora; `an_outside_write_leaves_no_agent_transaction` (um `createIndex` aprovado sem nada aberto: o painel não mostra transação e F8 diz `NoTransaction`); `a_long_read_keeps_the_agents_writes` (uma escrita, um `find` de mais de `max_rows` documentos, F7 grava); `an_agent_error_discards_its_writes_and_says_so`; `run_sql_is_accepted_as_run_query`.
  Unidade: `mongo_prompt_lists_the_methods` (todo nome de `methods.rs`, nenhuma menção a SQL, `SELECT` ou `LIMIT`), `sql_prompt_is_unchanged`, `sql_tools_are_unchanged`.
- [ ] **Step 2:** ver falharem; ajustar a parte do agente em `sql_features_answer_cleanly_on_a_mongo_tab`.
- [ ] **Step 3:** implementar. O prompt do Mongo diz: JavaScript do shell, um statement por chamada; a lista de métodos; `limit()` e `countDocuments` antes de trazer documentos; no modo Livre, a transação dura cerca de 60 s, então a escrita vai num statement só e o modelo pede à pessoa que confirme logo; qualquer erro desfaz o que ainda não foi confirmado; mudança de estrutura não entra na transação e pergunta antes. O diálogo com `leaves_tx` diz en `This runs outside the transaction and cannot be rolled back.`, pt-BR `Isto roda fora da transação e não pode ser desfeito.`; com `saves_earlier`, soma en `It also saves what the agent wrote before it.`, pt-BR `Também salva o que o agente escreveu antes.` Um sim marca `implicit_commit`, para o fim da transação não virar "perdida", e a marca sai quando o statement termina. Ao passar de `max_rows` com transação aberta, o app não manda `Cancel`: a página fica pendente e o próximo comando a solta (`DrainOnly`). O diálogo usa a regra de silêncio do `Modal::ConfirmOp`, sem copiar o código dela. No Mongo, só o `TxState` diz se há transação: `writes` conta pelo `kind`, também sem `rows_affected`, e não conta com o estado `Idle`.
- [ ] **Step 4:** gate e commit `feat(ai): the agent on MongoDB`.

### Task 9: autocomplete dentro dos argumentos

**Files:** criar `src/mongo/operators.rs`; modificar `src/mongo/{mod,complete}.rs`; testes no módulo.

**Interfaces:**
- Produces:
  - `operators.rs`: `STAGES`, `QUERY` (`$eq`, `$gt`, ...), `QUERY_TOP` (`$and`, `$or`, `$nor`, `$expr`, `$text`, `$comment`, `$jsonSchema`), `UPDATE`, `ACCUMULATORS`, `EXPRESSIONS`: `&[&str]` em ordem alfabética, do servidor 8.0.
  - `Want::Argument { coll: CollRef, place: Place }`, com `CollRef { database: Option<String>, name: String }` e `pub enum Place { Filter, FilterValue, Fields, UpdateTop, Stage, StageKeys(String), GroupValue, Expression, FieldPath, FieldName, CollectionName }`, mais `Context::{quoted: bool, extra_fields: Vec<String>, source_fields: bool}`.
  - `Context::collection(&self) -> Option<&CollRef>`: a coleção cujos campos a posição pede.

| Posição | Place | Oferece |
|---|---|---|
| chave do filtro (`find`, `findOne`, `countDocuments`, `update*`, `delete*`, `replaceOne`, `findOneAnd*`, `$match`) e de um item de `$and`/`$or`/`$nor` | `Filter` | campos, `QUERY_TOP` |
| chave de `{campo: {` | `FilterValue` | `QUERY` |
| chaves de projeção, `sort`, `createIndex`, `insertOne`, de um operador de update, `$project`, `$addFields`, `$set`, `$sort`, `$unset` | `Fields` | campos |
| chave do segundo argumento de `update*`/`findOneAndUpdate` | `UpdateTop` | `UPDATE` |
| chave de um item do pipeline | `Stage` | `STAGES` |
| chave de `$group` e valor de um campo dele | `StageKeys`, `GroupValue` | `_id`; `ACCUMULATORS` |
| chave de `$lookup`, `$unwind`, `$merge` | `StageKeys` | as opções do estágio |
| `{` como valor em `$project`/`$addFields`/`$expr` | `Expression` | `EXPRESSIONS` |
| string que começa com `$` num pipeline | `FieldPath` | campos com `$` |
| string de `distinct(`, `localField`, `path` | `FieldName` | campos |
| string de `from`, `into`, `$out`, `getCollection(` | `CollectionName` | coleções |

- [ ] **Step 1:** testes por tabela: `argument_places` (uma linha por linha da tabela acima, com `|` no cursor, e as formas `db.getCollection("a b").find({|`, `db.c.find({"en|`, `db.c.find({a: 1, |`, `db.c.aggregate([{$match: {}}, {|`); `reshaping_stages_replace_the_fields` (decisão 16); `unknown_places_offer_nothing_new` (dentro de uma função, de um objeto solto, de um método que não é da lista: o resultado de hoje); `dotted_fields_insert_quoted` (`endereco.cidade` entra como `"endereco.cidade"`; já entre aspas, sem repetir as aspas; `itens[].sku` entra como `"itens.sku"`); `operator_lists_are_sorted`. O teste `any_cursor_is_read_without_panicking` cobre os textos novos.
- [ ] **Step 2:** ver falharem.
- [ ] **Step 3:** implementar: a análise anda para trás até o `(` da chamada, com o caminho de chaves e índices, no limite de `MAX_CHAIN` níveis. Campos vêm antes dos operadores; com o prefixo `$`, só operadores. O detalhe de um campo é o tipo da amostra. `ItemKind::Column` para campos.
- [ ] **Step 4:** gate e commit `feat(mongo): complete fields and operators inside arguments`.

### Task 10: os campos no app

**Files:** `src/app/completion/{keys,meta}.rs`, `src/metadata.rs`; `tests/completion_flow.rs`; snapshot novo do popup.

**Interfaces:**
- Consumes: `Context::collection`, `MetadataRequest::Table`.
- Produces: `Catalog::fields(&self, database: &str, collection: &str) -> Option<&'a [ColumnInfo]>` (de `TableDetail`); `MetadataCache::{detail_state, set_detail_state}` por coleção.

- [ ] **Step 1:** testes: `fields_are_asked_once_and_only_for_a_listed_collection` (nome pela metade ou inexistente → nenhum `$sample`; coleção listada → um só, em várias teclas e em duas abas); `operators_show_while_the_fields_load` (e o popup se completa quando chegam); `a_failed_sample_is_not_retried_on_each_key`; `ddl_and_refresh_ask_again`; `the_tree_and_completion_share_the_fields`; snapshot `mongo_field_popup_80x24`. `mongo_completion_loads_names_only` continua valendo fora de argumentos.
- [ ] **Step 2:** ver falharem; implementar; ajustar o comentário de `ask_schema`.
- [ ] **Step 3:** gate e commit `feat(tui): field completion on MongoDB`.

### Task 11: servidor real

**Files:** `tests/net_mongo.rs`.

- [ ] **Step 1:** em `mongo80-rs`: `tui_transaction_commits_and_rolls_back`; `a_commit_with_a_page_pending`; `an_expired_transaction_is_noticed` (o teste baixa `transactionLifetimeLimitSeconds` para 3 e restaura no fim, também se falhar; os outros testes de transação não rodam ao mesmo tempo); `the_agents_session_leaves_the_transaction_only_with_a_yes`. Em 6.0 e 8.0: `explain_converts_real_plans` (as quatro consultas da Task 6, com e sem medidas, sem `Unreadable`); `explain_analyze_changes_nothing`; `a_standalone_has_no_manual_mode`; `every_stage_and_operator_offered_exists` (cada nome de `operators.rs` contra o servidor 8.0: nenhum responde "unknown operator" ou "unrecognized pipeline stage").
- [ ] **Step 2:** `DBTUI_IT=1 scripts/it.sh --down mongo60 mongo80 mongo80-rs` sai com 0. Commit `test(mongo): transactions, explain and operators on real servers`.

### Task 12: documentação e verificação final

- [ ] **Step 1:** `docs/{en,pt-BR}`: `guides/mongodb.md` (transações, prazo de 60 s, explain, agente, autocomplete), `reference/limitations.md`, `guides/{transactions,autocomplete-snippets,production-safety,ai-agent,explain}.md`, `reference/config.md` (`sample_size` também no autocomplete), `overview.md`; README nos dois idiomas; `docs/ARCHITECTURE.md`; `CHANGELOG.md`; site (`i18n.ts`, `i18n/landing.ts`, `data/features.ts`). Procurar o que ainda diz que o MongoDB não tem agente, explain ou transações.
- [ ] **Step 2:** spec: emendas em §7.7, §7.8, §7.11, §7.12 (a frase "o Mongo executaria a escrita" está errada: o explain não aplica nada; a recusa fica, pela decisão 8), §7.13 e §12, com as decisões 1 a 17.
- [ ] **Step 3:** gate completo, `cargo test --test docs_links`, `npm run check` e `npm run build` no site. Commit `docs(mongo): transactions, explain, agent and completion`.

## Deixado para depois

- Etapa 5: SQL→Mongo.
- Sem etapa: snippets no Mongo; formatador de JavaScript; explain de escrita e de `findOne`; variáveis (`$$ROOT`, `let`) no autocomplete; campos de documentos dentro de `$facet`.

## Revisão do plano

- **Cobertura:** §5 linha 4: transações (1–4), explain (5, 6), agente (7, 8), autocomplete (9, 10). §7.11: 1–4 e a frase do modo Livre (2, 8). §7.12: 5, 6. §7.13: 8. §10: 11. §11: 12. Pendências da etapa 3 para esta: a pergunta no modo Livre (7, 8) e as opções ignoradas (5).
- **Tipos entre tasks:** `OpensOn`, `TxControl::state` (1 → 2, 3); `manual_tx` (2 → 4, 7, 8); `tx_limit` (3 → 4); `MongoTxExpired` (3 → 4, 8); `PlanFormat::MongoJson` (5 → 6); `leaves_tx` (7 → 8); `Context::collection` (9 → 10); `operators.rs` (9 → 11).
- **Review Focus:** 1 → 1, 3, 4 e 11; 2 → 2 e 11; 3 → 1; 4 → 7; 5 → 10.

## Revisão independente do plano

A revisão deu "não está pronto": 2 críticos, 12 importantes e 6 menores, vários medidos em
MongoDB 6.0 e 8.0 reais. Todos foram aceitos e estão no texto acima:

- **Críticos:** o app diria "confirmado" sobre uma transação que a própria sessão, ou o servidor, já
  tinha desfeito (decisão 2, Tasks 1, 3 e 4); uma escrita do agente fora da transação apareceria como
  algo que F8 desfaz (Task 8).
- **Importantes:** a leitura longa do agente que cancelava a própria transação; o `Failed` do agente, que
  o app já desfaz; as leituras antes do explain dentro da transação da pessoa; o explain que falha e
  responde `ok`; as formas de plano que o conversor não alcançava; onde vão `maxTimeMS`, `comment` e
  `limit` negativo; o limite de tempo da checagem; a operação cancelada que o `TxControl` não via;
  dados que não chegavam ao app; listas de arquivos; `bulkWrite` numa coleção capped; a marca de
  commit implícito que escondia uma perda.
- **Menores:** o atraso da varredura do servidor, `getParameter` sem privilégio, mensagens do CLI e do
  MCP, o texto da pergunta, o aviso em produção standalone e a doc de `TxState::Failed`.
