---
title: EXPLAIN
description: Planos de consulta como árvore.
---

`Ctrl+E` mostra o plano de um statement sem executá-lo, e `Alt+E` o executa com `EXPLAIN ANALYZE`, sempre desfeito. Esta página cobre o que cada banco executa, a garantia do rollback e a aba Plan.

![Lendo um plano EXPLAIN](../../media/explain.gif)

`Ctrl+E` (`<Space>e` no vim) mostra o plano do statement sob o cursor, ou dos statements
selecionados, sem executá-lo. `Alt+E` (`<Space>E`) o executa com `EXPLAIN ANALYZE`, e o
plano passa a mostrar também as linhas, os loops e os tempos reais. As duas ações também
estão na paleta de comandos. Um statement que já começa com `EXPLAIN` (ou `DESCRIBE`, ou
`ANALYZE` no MariaDB) não é explicado de novo: a barra de status manda rodá-lo com `F5`.

Um explain é uma execução como as outras: substitui as abas de resultado da aba do editor
(uma aba **Plan** por statement), o `F9` cancela, uma aba sem conexão pede uma, e cada
statement vira uma entrada na Saída (o resultado diz `plano`). Um erro do banco aponta para o
seu statement, não para o texto `EXPLAIN …` que o databasetui enviou.

| Banco | Plano estimado | `Alt+E` |
|---|---|---|
| PostgreSQL 13+ | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| MySQL 8.0.18+ | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| MySQL 8.0.16–8.0.17 | `EXPLAIN FORMAT=TREE` | o plano estimado, com uma nota |
| MySQL antes do 8.0.16 | `EXPLAIN FORMAT=JSON`: só o texto bruto | o mesmo, com uma nota |
| MariaDB 10.6+ | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| SQLite | `EXPLAIN QUERY PLAN` | o plano estimado, com uma nota (o SQLite não mede) |
| ClickHouse 23.8+ | `EXPLAIN json = 1, header = 1, indexes = 1` | `EXPLAIN ANALYZE …` em JSON onde o servidor tem; nos outros, o plano estimado, com uma nota |

## O `EXPLAIN ANALYZE` sempre é desfeito

Ele executa o statement de verdade, então o databasetui
o envolve numa transação (ou, quando a aba tem uma transação aberta, num savepoint) que é
desfeita em qualquer saída: sucesso, erro e `F9`. Isso vale também para um `SELECT` simples,
porque um `SELECT` pode chamar funções que escrevem. Antes de um `Alt+E` em qualquer coisa
que não seja um `SELECT` somente de leitura, um diálogo avisa que o statement vai rodar de
verdade e será desfeito; numa conexão de produção é o diálogo de produção. O `Ctrl+E` simples
nunca pergunta, porque não executa nada. A exceção são as **tabelas não transacionais do
MySQL e do MariaDB (MyISAM, MEMORY)**: as escritas nelas não podem ser desfeitas, e o diálogo
avisa. No ClickHouse, que não tem transações, `Alt+E` em qualquer coisa que não seja um `SELECT`
somente de leitura é recusado, e um servidor sem `EXPLAIN ANALYZE` em JSON responde o plano
estimado com uma nota. Uma transação aberta continua como estava; só o savepoint `dbtui_explain`
vem e vai.

**A aba Plan** mostra as operações como uma árvore, com o objeto, o custo, as linhas
(estimadas, e reais com o `Alt+E`), os loops, o tempo e a parcela de cada nó. O título diz
`estimado`, `ANALYZE` (uma consulta: nada foi escrito) ou `ANALYZE desfeito` (um statement
que escreve) e, quando o banco informa, os tempos de planejamento e de execução. O nó mais
caro (pelo tempo próprio com ANALYZE, senão pelo custo próprio) fica destacado, e uma
contagem de linhas errada por 10× ou mais é marcada. Em painéis estreitos somem primeiro as
colunas de loops, objeto e custo. As teclas estão na tabela do Plano em [Atalhos](../reference/shortcuts.md#plano-painel-em-foco-numa-aba-de-resultado-que-mostra-um-plano): `Enter`, `←`/`→`
recolhem e expandem a árvore, `v` mostra todos os atributos de um nó (inclusive as condições
de filtro e de índice), `r` alterna para o texto bruto que o banco devolveu (JSON indentado,
o texto TREE ou a árvore do SQLite; role-o, inclusive de lado, com as teclas de navegação e
`←`/`→` ou `h`/`l`) e `y` o copia. O texto bruto não tem busca: copie-o com `y` para
procurar em outro lugar. Se o databasetui não consegue ler um plano (uma versão nova do
servidor), a aba mostra o texto bruto com uma nota.
