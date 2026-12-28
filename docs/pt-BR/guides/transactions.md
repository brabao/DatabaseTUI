---
title: Transações
description: Modos autocommit e manual, commit, rollback e fechar com transação aberta.
---

Cada aba roda em modo autocommit ou manual. Esta página explica como trocar de modo, fazer commit e rollback, ler o estado da transação no rótulo da aba e o que acontece ao fechar uma aba com transação aberta.

![Executando comandos dentro de uma transação](../../media/transactions.gif)

Cada aba roda em modo **autocommit** (o padrão) ou **manual**. O campo Transações da
conexão define o modo inicial (`padrão` é manual em conexões de produção e autocommit nas
outras), e "Alternar autocommit/manual" na paleta de comandos (`Ctrl+P`; não tem atalho)
troca o da aba atual. Voltar para autocommit com uma transação aberta pede commit ou
rollback antes. As abas do MongoDB têm os mesmos dois modos e as mesmas teclas, com regras
próprias: veja [MongoDB](#mongodb).

- No modo manual a transação abre sozinha: PostgreSQL e SQLite recebem um `BEGIN` antes
  do primeiro statement de uma execução quando não há transação aberta, e MySQL e MariaDB
  rodam com `SET autocommit = 0`. Os seus próprios `BEGIN`, `COMMIT`, `ROLLBACK` e
  savepoints valem nos dois modos, e `SET autocommit = …` no MySQL ou no MariaDB troca o
  modo da aba.
- No SQLite em modo rollback journal (não WAL), o `BEGIN` do modo manual antes de um
  `SELECT` mantém um lock de leitura no arquivo até o commit ou o rollback, e outros
  processos não conseguem gravar no banco enquanto isso. Conexões de produção começam no
  modo manual: encerre a transação com `F7` ou `F8` depois de ler, ou use autocommit.
- `F7` faz commit e `F8` faz rollback da transação da aba (os dois também estão na
  paleta).
- No PostgreSQL, statements que não rodam dentro de transação (`VACUUM`,
  `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`, `ALTER SYSTEM` e afins) rodam sozinhos
  no modo manual quando não há transação aberta. Com uma aberta, o databasetui os recusa antes
  de enviá-los, para que um erro previsível nunca aborte o seu trabalho.
- O rótulo da aba e a borda do editor mostram o estado: `TX` (há uma transação aberta),
  `TX!` (ela falhou: no PostgreSQL um erro dentro de uma transação faz com que ela só
  aceite rollback, e `F7` então faz rollback e avisa), `TX?` (desconhecido, por exemplo
  depois de um `CALL` no MySQL, cuja procedure pode fazer commit) e `MANUAL` (modo
  manual, sem transação aberta).
- O SQLite informa o estado real. Nos bancos de rede o databasetui acompanha os statements que
  executa e, no MySQL e no MariaDB, consulta o servidor depois de `CALL`,
  `SET … autocommit` e `USE`.

## MongoDB

Num replica set ou num cluster shardado (como são os clusters do Atlas), uma aba do MongoDB no
modo manual guarda o que você escreve numa transação até você teclar `F7` para o commit ou
`F8` para o rollback. Uma conexão de produção já começa assim, como nos outros bancos.

- **Quando ela abre.** A primeira escrita abre a transação, e a barra de status avisa:
  `Transação aberta por cerca de 60 s: F7 confirma, F8 desfaz.` Uma leitura antes disso não
  abre nada; as leituras depois dela ficam na transação e veem o que ela escreveu.
- **Ela não espera muito.** O servidor encerra uma transação cerca de 60 segundos depois que
  ela abre, faça você o que fizer nela, a não ser que o administrador tenha escolhido outro
  limite. O databasetui percebe sozinho um pouco depois e diz `O servidor encerrou a transação
  (60 s por padrão): nada dela foi salvo.` Quando é de outra aba, o nome dela vem antes. A
  barra de status perde isso na próxima tecla, então a [Saída](output-history.md) também
  recebe uma linha: os statements que escreveram naquela transação continuam lá sem erro.
- **Quando algo falha.** Não há savepoints. Se o statement que abriu a transação falha ou você
  o cancela, o databasetui desfaz a transação sozinho. Se ela já guardava o trabalho de
  statements anteriores, o rótulo vira `TX!` e nada dela pode mais ser salvo: tecle `F8` (o
  `F7` também faz rollback, e diz por quê). Isso acontece quando qualquer operação da
  transação falha, até uma leitura ou um erro que o script captura, e quando você cancela um
  statement que escreveu nela. Um erro do próprio script (um `throw`, um argumento errado),
  uma operação que você recusou e uma que falhou fora da transação a deixam aberta, com o que o
  statement já tinha escrito nela, mas só quando um statement anterior a tinha aberto: uma que
  esse mesmo statement abriu é desfeita, como acima.
- **O que não cabe nela.** Mudanças de estrutura (`createIndex`, `createIndexes`, `dropIndex`,
  `dropIndexes`, `createCollection`, `createView`, `drop`, `dropDatabase`, `renameCollection`),
  `$out`, `$merge`, comandos administrativos, escritas em coleções capped ou time-series e
  escritas em `admin`, `config`, `local` ou numa coleção `system.*` rodam fora. **Antes, elas
  fazem o commit do que a transação guarda**, e o `F8` não desfaz mais isso. Numa conexão de
  produção o databasetui pergunta antes, seja qual for a operação (veja
  [Segurança em produção](production-safety.md#mongodb)). Quando havia algo para confirmar, a
  Saída recebe uma linha: `db.orders.createIndex salvou o que foi escrito antes: não pode rodar
  em uma transação.`
- **Leituras que ficam fora.** `estimatedDocumentCount`, `getIndexes`, `stats`, `runCommand`,
  `db.aggregate`, estágios como `$unionWith` ou `$collStats`, e o `distinct` num cluster
  shardado podem não ver o que a transação escreveu. Uma leitura dentro da transação não aceita
  `readConcern`.
- **Cursores.** Um cursor guardado numa variável termina junto com a transação em que era
  lido: leia-o inteiro antes, com `toArray()`.
- **Um commit sem resposta.** Se o servidor não confirma, o databasetui diz que o que estava
  na transação pode ter sido salvo: confira os dados antes de rodar de novo. Se ele diz que a
  confirmação não foi enviada, a transação continua aberta: tecle `F7` de novo, ou `F8`.

Um servidor standalone não tem transações: a aba fica em autocommit, e cada operação é salva na
hora. O databasetui avisa quando uma aba que deveria ficar no modo manual conecta, e quando você
pede esse modo: `MongoDB standalone: sem transações, cada escrita é salva na hora.` Numa conexão
de produção o cabeçalho do editor então mostra `AUTO`. Antes da primeira conexão ele ainda mostra
`MANUAL`, porque o tipo do servidor não é conhecido.

A linha de comando e o MCP rodam um script inteiro numa transação só: veja
[Escrevendo no MongoDB](cli.md#escrevendo-no-mongodb).

## Fechar com transação aberta

Fechar a aba, `:q`, escolher outra conexão ou database para ela, editar ou excluir a conexão
dela, trocar o modo e sair do app perguntam antes quando a transação dela está aberta (`TX`,
`TX!` ou `TX?`): `C` faz commit, `R` faz rollback, `Esc` cancela. Sair pergunta uma vez por
aba, na ordem das abas. A ação só continua depois que o commit ou o rollback dá certo (10
segundos no máximo); um commit que falha mantém a aba aberta e mostra o erro, e o mesmo vale
para uma transação do MongoDB que o servidor encerrou nesse meio-tempo. Se um script do
MongoDB que ainda está rodando salva a transação antes de a sua resposta valer, a aba também
continua aberta, e a barra de status diz qual operação fez isso. `:q!` faz rollback
sem perguntar (é o "descartar" do vim). Fechar o terminal não pergunta: a conexão cai e o
servidor desfaz a transação (o MongoDB, no máximo quando o limite de tempo dela passa).
