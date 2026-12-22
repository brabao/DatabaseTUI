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
rollback antes. As abas do MongoDB por enquanto rodam sempre em autocommit: `F7`, `F8` e esse
comando não têm o que fazer nelas (a linha de comando e o MCP, sim, rodam um script do MongoDB
numa transação, veja [Escrevendo no MongoDB](cli.md#escrevendo-no-mongodb)).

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

## Fechar com transação aberta

Fechar a aba, `:q`, escolher outra conexão ou database
para ela, editar ou excluir a conexão dela, trocar o modo e sair do app perguntam antes
quando a transação dela está aberta (`TX`, `TX!` ou `TX?`): `C` faz commit, `R` faz
rollback, `Esc` cancela. Sair pergunta uma vez por aba, na ordem das abas. A ação só
continua depois que o commit ou o rollback dá certo (10 segundos no máximo); um commit
que falha mantém a aba aberta e mostra o erro. `:q!` faz rollback sem perguntar (é o
"descartar" do vim). Fechar o terminal não pergunta: a conexão cai e o servidor desfaz a
transação.
