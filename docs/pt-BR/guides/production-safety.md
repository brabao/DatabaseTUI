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
- abre as abas dela no modo manual (a não ser que o campo Transações diga `auto`, ou que seja
  um servidor MongoDB standalone, que não tem transações);
- confere cada execução antes de enviá-la (`F5`, `Ctrl+Enter`, `<Space>r`, uma seleção)
  e, quando há um statement destrutivo, lista os statements perigosos e o motivo num
  diálogo "Conexão de produção": `Enter` executa tudo, `Esc` cancela tudo.

Destrutivo é `DELETE` ou `UPDATE` sem `WHERE` no próprio nível (um `WHERE` só dentro de
uma subquery não conta), também dentro de uma CTE (`WITH x AS (DELETE …)`) ou na forma
multi-tabela do MySQL; `DROP` de qualquer coisa; e `TRUNCATE`. `EXPLAIN ANALYZE` conta como
o statement que ele executa. Commit e rollback nunca perguntam.

### MongoDB

Não dá para saber o que um script vai fazer antes de ele rodar, então numa conexão MongoDB a
pergunta vem no meio: o script para logo antes de cada operação destrutiva ou administrativa
(veja [Segurança](mongodb.md#segurança)), e antes de qualquer operação que salvaria o que
espera na sua transação. O diálogo mostra a operação com os valores reais.

```js
for (const name of ["old_a", "old_b"]) db.getCollection(name).drop()
```

Isso pergunta duas vezes, uma por coleção. Um `drop` não pode ser desfeito, então a resposta à
segunda pergunta não muda nada na primeira.

- `y` (ou "Executar mesmo assim") roda a operação. `Enter` não faz nada aqui.
- `n`, `Esc` ou um clique fora do diálogo recusa: a operação não roda e o script termina ali,
  mesmo dentro de `try`/`catch`. Em autocommit, o que ele fez antes fica. No modo manual, uma
  transação com o trabalho de statements anteriores continua aberta para você fazer commit ou
  rollback; uma que esse mesmo statement abriu é desfeita.
- `F9` cancela o script.
- O diálogo abre sozinho, talvez enquanto você digita, então só `Esc` e `F9` valem na hora: as
  outras respostas pedem 400 ms sem nenhuma tecla, e o `y` também um segundo desde o último
  `y` digitado em qualquer lugar.
- `↑` e `↓` rolam uma operação longa. Uma com mais de 4.000 caracteres é cortada, e o diálogo
  diz `Só uma parte desta operação é mostrada.` De um `bulkWrite` ele diz quantas operações há
  de cada tipo e mostra as destrutivas por inteiro. As outras rodariam sem pergunta, então são só
  contadas, menos a primeira inserção, com os textos longos cortados. (Todas menos as inserções
  aparecem quando o `bulkWrite` inteiro roda fora da transação no modo manual, e todas mesmo
  quando ele é administrativo.)

O diálogo pode ter mais linhas:

- `Isto roda fora da transação e não pode ser desfeito.` No modo manual, para uma operação que
  não cabe numa transação.
- `Também salva o que você escreveu antes.` A transação guarda escritas anteriores, e um `y` faz
  o commit delas: o `F8` não as desfaz mais. Depois de um `n` elas continuam lá para o `F7` ou o
  `F8`.
- `MongoDB standalone: sem transações, cada escrita é salva na hora.` O que você permitir não
  pode ser desfeito.
- `Coleção capped: documentos novos apagam os mais antigos.` A operação escreve numa coleção com
  limite de tamanho, então o que ela insere pode empurrar para fora documentos mais antigos.

Quando o script está em outra aba, a barra de status diz `uma operação espera a sua
confirmação`, e o diálogo abre quando você vai para aquela aba. A espera não conta no tempo do
statement.

No modo manual, atualizações e remoções esperam na transação como qualquer outra escrita,
também depois de um `y`, e o diálogo não tem nenhuma dessas duas linhas. Um `drop` e as outras
operações que não cabem numa transação rodam fora, e antes fazem o commit do que ela guarda
(veja [Transações](transactions.md#mongodb)). Como o que espera na transação nunca é salvo sem o
seu sim, cada uma delas pergunta quando há algo para confirmar, também um `createIndex`, um `$out`, um
`$merge` ou uma inserção numa coleção capped.

Sem nada para confirmar, inserções, atualizações e remoções com filtro, `createIndex`, `$out` e
`$merge` rodam sem pergunta, menos em `admin`, `config`, `local` ou numa coleção `system.*`, onde toda escrita
pergunta. Na linha de comando e no MCP ninguém pode responder, então o que aqui pergunta lá
é recusado (veja [Escrevendo no MongoDB](cli.md#escrevendo-no-mongodb)).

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
