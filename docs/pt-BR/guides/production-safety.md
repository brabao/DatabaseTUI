---
title: Segurança em produção
description: Marcar conexões como de produção e ver onde os erros aconteceram.
---

Conexões de produção ganham um marcador vermelho, começam no modo manual e pedem confirmação antes de statements destrutivos. Esta página também explica como um statement que falha informa linha e coluna e como a Saída leva você até ele.

![Proteção de produção pedindo confirmação](../../media/production.gif)

## Conexões de produção

Marque Produção no formulário de uma conexão e o databasetui:

- mostra um `●` vermelho antes do nome dela na árvore;
- mostra um `●` vermelho antes de cada aba dela, com o nome do arquivo em vermelho, para que
  uma aba de produção chame atenção mesmo quando não é a ativa;
- mostra o `●` vermelho e `conexão/banco` em vermelho e negrito no cabeçalho do editor
  enquanto uma aba dela está ativa;
- abre as abas dela no modo manual (a não ser que o campo Transações diga `auto`);
- confere cada execução antes de enviá-la (`F5`, `Ctrl+Enter`, `<Space>r`, uma seleção)
  e, quando há um statement destrutivo, lista os statements perigosos e o motivo num
  diálogo "Conexão de produção": `Enter` executa tudo, `Esc` cancela tudo.

Destrutivo é `DELETE` ou `UPDATE` sem `WHERE` no próprio nível (um `WHERE` só dentro de
uma subquery não conta), também dentro de uma CTE (`WITH x AS (DELETE …)`) ou na forma
multi-tabela do MySQL; `DROP` de qualquer coisa; e `TRUNCATE`. `EXPLAIN ANALYZE` conta como
o statement que ele executa. Commit e rollback nunca perguntam.

## Erros e posições

Quando um statement falha e o banco diz onde, a barra de status mostra
`Linha L, coluna C: mensagem`; o cursor fica onde estava. Na Saída, `Enter` numa entrada
de erro vai até o erro: ativa a aba e põe o cursor no erro quando o statement ainda está
no mesmo lugar do editor, o encontra em outro ponto do texto quando ele mudou de lugar e,
senão, avisa que o statement não está mais no editor. Nas outras entradas `Enter` abre o
SQL num console novo, e `o` faz isso em qualquer entrada.

O PostgreSQL dá o caractere exato; MySQL e MariaDB dão uma linha (`at line N`), então o
cursor vai para o começo daquela linha do statement; a posição do SQLite é de melhor
esforço.
