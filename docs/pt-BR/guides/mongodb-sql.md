---
title: SQL no MongoDB
description: Escreva um SELECT numa conexão MongoDB, veja o JavaScript em que ele se transforma e saiba onde a resposta não é a de um banco SQL.
---

Numa conexão [MongoDB](mongodb.md) a aba recebe JavaScript, e SQL também: um statement que começa
com `SELECT` é traduzido para um `aggregate` do shell do MongoDB e roda como qualquer outro. A
coleção é a tabela, um documento é uma linha e os campos dele são as colunas. Esta página cobre o
que um `SELECT` pode ter, como ver o JavaScript dele e o que é diferente de um banco SQL. Só o
`SELECT` é traduzido: para escrever, use JavaScript (veja [Escrita](mongodb.md#escrita)).

## Uma primeira consulta

```sql
SELECT status, COUNT(*) AS orders, SUM(total) AS total
FROM orders
WHERE created_at >= DATE '2026-01-01'
GROUP BY status
ORDER BY total DESC
LIMIT 10
```

`F5` a executa, e o resultado preenche a grade. Este é o JavaScript que rodou:

```js
db.orders.aggregate([
  {$match: {created_at: {$gte: ISODate("2026-01-01T00:00:00Z")}}},
  {$group: {_id: {k0: {$ifNull: ["$status", null]}}, a0: {$sum: 1}, a1: {$sum: "$total"}}},
  {$sort: {a1: -1}},
  {$limit: 10},
  {$project: {_id: 0, status: "$_id.k0", orders: "$a0", total: "$a1"}}
])
```

Cada linha dentro do `[…]` é um estágio, que recebe os documentos do anterior:

- O `$match` é o `WHERE`. Ele vem primeiro, para o servidor poder usar um índice em `created_at`.
- O `$group` é o `GROUP BY`, com um `$sum` para o `COUNT(*)` e outro para o `SUM`. O `$ifNull` põe
  os pedidos sem `status` no mesmo grupo dos que têm `null` nele.
- O `$sort` e o `$limit` são o `ORDER BY` e o `LIMIT`.
- O `$project` é a lista depois do `SELECT`: dá o nome e a ordem das colunas.

## Ver o JavaScript de um SELECT

Com o cursor num `SELECT`, abra a paleta de comandos (`Ctrl+P`) e escolha "Mostrar o JavaScript
gerado". Abre uma aba nova com o SQL em comentários e o `aggregate` abaixo dele. Nada roda, então
é um jeito de aprender o shell, ou um ponto de partida para o que o SQL não faz aqui.

A aba nova é JavaScript como qualquer outro. Quando você a executa, um campo que o documento não
tem aparece como ausente em vez de `NULL`, as colunas podem vir em outra ordem (ou nem vir, quando
nenhum documento as tem), e os avisos sobre uma [resposta
vazia](#um-agregado-sem-group-by) ou [errada](#datas) não aparecem. O texto também roda no mongosh: nos nossos
testes, 20 SELECTs diferentes (com `JOIN`, grupos, datas e `LIKE`) deram os mesmos documentos lá,
no MongoDB 6.0 e no 8.0.

## O que um SELECT pode ter

| Parte | O que ela aceita |
|---|---|
| Colunas | `*`, campos, expressões, `AS`, `DISTINCT` |
| `FROM` | uma coleção, com apelido ou sem |
| `JOIN` | `JOIN` e `LEFT JOIN`, um ou mais, com um `ON` (veja [JOIN](#join)) |
| `WHERE`, `HAVING` | `=`, `<>`, `<`, `<=`, `>`, `>=`, `IN`, `BETWEEN`, `LIKE`, `ILIKE`, `IS NULL`, `AND`, `OR`, `NOT` |
| `GROUP BY` | campos, expressões, o nome de uma coluna ou a posição dela |
| Agregados | `COUNT(*)`, `COUNT(x)`, `COUNT(DISTINCT x)`, `SUM`, `AVG`, `MIN`, `MAX` |
| `ORDER BY` | campos, expressões, o nome de uma coluna ou a posição dela, `ASC` e `DESC` |
| `LIMIT`, `OFFSET` | `LIMIT 10 OFFSET 20`, ou `LIMIT 20, 10` |
| Expressões | `+`, `-`, `*`, `/`, `%`, `\|\|`, `CASE`, uma data `+` ou `-` um `INTERVAL` |
| Textos | `LOWER`, `UPPER`, `LENGTH`, `TRIM`, `SUBSTRING` (ou `SUBSTR`), `CONCAT` |
| Números | `ABS`, `ROUND`, `CEIL`, `FLOOR` |
| Datas | `NOW`, `CURRENT_DATE`, `CURRENT_TIMESTAMP`, `YEAR`, `MONTH`, `DAY`, `HOUR`, `EXTRACT`, `DATE`, `DATE_TRUNC` |
| Qualquer valor | `COALESCE`, `IFNULL`, `NULLIF`, `CAST` |

Um campo dentro de um documento é escrito como um caminho, e a coluna fica com o nome da última
parte dele:

```sql
SELECT name, address.city, UPPER(address.state) AS state
FROM customers
WHERE address.city IN ('Recife', 'Natal') AND name LIKE 'A%'
ORDER BY name
```

Os pontos num `FROM` são parte do nome: `FROM app.logs` lê a coleção `app.logs` do database da
aba. Para outro database, rode `use outro` antes.

O [autocomplete](autocomplete-snippets.md#mongodb) sugere num `SELECT` as coleções, os campos
delas e as palavras e funções aceitas aqui, e `Ctrl+E` e `Alt+E` mostram o
[plano](explain.md#mongodb) dele. Um `SELECT` que não pode ser traduzido não é enviado ao servidor:
o erro diz qual parte, e a linha e a coluna dela. Num script, os comandos antes dele já rodaram.

## O que é diferente de um banco SQL

Os primeiros itens são os que mais mudam uma resposta.

### Arrays

Um campo pode guardar um array, e `SUM` e `AVG` pulam o que não é número: um array, mas também um
texto como `'10'` ou um `TRUE`. Com pedidos como
`{items: [{price: 10, quantity: 2}, {price: 5, quantity: 1}]}`, isto responde 0:

```sql
SELECT SUM(items.price) AS total FROM orders
```

Para calcular sobre os elementos, use JavaScript, com um `$unwind`, que faz de cada um deles um
documento:

```js
db.orders.aggregate([
  {$unwind: "$items"},
  {$group: {_id: null, total: {$sum: "$items.price"}}}
])
```

Num `WHERE`, um campo comparado com um valor é verdadeiro quando algum elemento é, e muitas vezes
é isso que se quer. Isto acha os pedidos com a tag `gift` que têm um item de mais de 100:

```sql
SELECT _id FROM orders WHERE tags = 'gift' AND items.price > 100
```

`tags <> 'gift'` pede que nenhum elemento seja `gift`. Como basta um elemento, `items.price < 10` e
`NOT (items.price < 10)` podem achar o mesmo pedido.

### Datas

Uma data no MongoDB é uma data, e não um texto: escreva `DATE '2026-01-31'` ou
`TIMESTAMP '2026-01-31 10:30:00'`. As duas são UTC.

```sql
SELECT _id, created_at FROM orders
WHERE created_at >= DATE '2026-01-01' AND created_at < DATE '2026-01-01' + INTERVAL '1 month'
```

Comparada com um texto, uma data nunca é igual, maior ou menor, então isto não acha nada, e um
aviso abaixo da grade diz para escrever `DATE '…'`:

```sql
SELECT _id FROM orders WHERE created_at >= '2026-01-01'
```

Com `<>`, num `OR`, num `NOT`, num `CASE` ou num `NULLIF`, no `ON` de um `LEFT JOIN` e num `HAVING`,
podem vir linhas mesmo assim, e elas podem estar erradas. Ali o aviso aparece também com linhas:

```sql
SELECT CASE WHEN created_at >= '2026-01-01' THEN 'new' ELSE 'old' END AS age, COUNT(*) AS orders
FROM orders
GROUP BY 1
```

Aqui todo pedido é `old`. Se o campo guarda mesmo textos, a resposta está certa, e o aviso, que diz
"Se é uma data", não é para você.

Para mover uma data use `INTERVAL` (`NOW() - INTERVAL '7 days'`, de segundos a anos): um número
somado a um campo que é uma data conta milissegundos.

### ObjectId

O `_id` que o MongoDB cria é um `ObjectId`, e não um texto, e os campos que apontam para ele
também. Escreva `ObjectId('…')`:

```sql
SELECT * FROM orders WHERE customer_id = ObjectId('65a1b2c3d4e5f60718293a4b')
```

Só com o texto, `customer_id = '65a1b2c3d4e5f60718293a4b'`, nada é achado, e um aviso diz isso.
Para um `_id` que é um UUID, escreva `UUID('…')`.

### Aspas e nomes

Aspas simples fazem um texto, e aspas duplas (ou crases) fazem um nome. Um nome precisa delas
quando é uma palavra do SQL, ou tem um espaço ou um hífen (letras com acento não precisam):

```sql
SELECT "order", "delivery note" FROM shipments WHERE carrier = 'mail'
```

Por isso `WHERE carrier = "mail"` compara o campo `carrier` com um campo `mail`, e um aviso diz isso
nos mesmos lugares que o das datas. Sem as aspas, `SELECT delivery-note` é a subtração de dois
campos, e mostra `NULL` sem nenhum aviso. Os nomes diferenciam maiúsculas: `Status` e `status` são
dois campos. Um nome que nenhum documento tem não é um erro: a coluna fica `NULL`, e uma coleção que
não existe não tem linhas.

### LIKE

O `LIKE` diferencia maiúsculas, e o `ILIKE` não. Só um texto casa com eles: um número passa num
`NOT LIKE`. No padrão, `\%` e `\_` são os próprios caracteres.

Um padrão com um `%` entre duas partes, como no próximo exemplo, é lento em textos muito grandes:
com 100 KB ou mais, um texto que tem a primeira parte muitas vezes e não tem a segunda pode levar de
1 a 30 segundos. Ponha ao lado dele uma condição em outro campo que tenha um índice, para poucos
documentos serem lidos:

```sql
SELECT _id FROM logs
WHERE created_at >= DATE '2026-01-31' AND message LIKE '%timeout%retry%'
```

Num padrão assim, o `LIKE` só acha a segunda parte até cerca de 200.000 caracteres depois da
primeira; a partir daí, vale o `NOT LIKE`. Num `CASE`, ou sobre uma função
(`LOWER(message) LIKE '%timeout%retry%'`), a consulta falha.

### JOIN

```sql
SELECT o.created_at, o.total, c.name
FROM orders o
JOIN customers c ON c._id = o.customer_id
WHERE c.address.state = 'PE'
ORDER BY o.created_at DESC
LIMIT 20
```

- **A coleção que entra precisa de um índice** no campo do `ON`. Sem ele, o servidor a lê inteira
  para cada linha, e a consulta fica lenta. Um `_id` sempre tem um; para outro campo, crie:
  `db.customers.createIndex({email: 1})`.
- **Todo campo precisa do apelido.** Uma coleção não tem uma lista de colunas que diga de quem é o
  `total`, então com um `JOIN` um nome sozinho é um erro, que mostra o que escrever. A exceção é o
  nome de uma coluna, num `GROUP BY` ou num `ORDER BY`.
- **O `ON` precisa de uma igualdade** entre um campo da coleção nova e um de uma coleção anterior.
  Outras condições podem vir depois, com `AND`.
- **`SELECT *` mostra uma coluna por coleção**, com o documento dentro. Para ter os campos lado a
  lado, cite cada um, ou abra uma das coleções: `SELECT o.*, c.name`.

### Um agregado sem GROUP BY

Como em SQL, ele sempre tem uma linha, também quando nada foi achado: o `COUNT` é 0 e o `MAX` é
`NULL`. Já o `SUM` de nada é 0 aqui, e `NULL` em SQL.

```sql
SELECT COUNT(*) AS orders, SUM(total) AS total, MAX(total) AS largest
FROM orders
WHERE created_at >= '2026-01-01'
```

É de novo um texto comparado com uma data, então a linha é `0`, `0` e `NULL`, e um aviso abaixo da
grade diz por quê. Num `WHERE` como este, os avisos aparecem quando um `SELECT` não tem linhas, ou
quando cada coluna dessa linha única é o que uma coleção vazia daria. Os documentos achados também
podem somar 0, ou só ter `NULL`: aí o aviso aparece abaixo de uma resposta certa. Com um `COUNT(*)`
nas colunas, uma contagem que não é 0 o evita.

### SQL e JavaScript na mesma aba

Uma aba, um arquivo ou um comando pode ter os dois. Um `SELECT` vai até um `;` ou uma linha em
branco, como em toda aba SQL, então ponha um `;` entre ele e o JavaScript da linha seguinte:

```js
SELECT status, COUNT(*) AS orders FROM orders GROUP BY status;
db.orders.find({status: "paid"}).limit(5)
```

- A palavra `SELECT` precisa de um espaço ou de uma quebra de linha depois dela: `SELECT(total)` é a
  chamada de uma função do JavaScript.
- Onde um statement pode começar, `--` e um espaço começam um comentário, no JavaScript também.
- Um `SELECT` não vê as variáveis de um script, e não aceita parâmetros (`:name`).

### NULL e campos ausentes

Um campo que o documento não tem é `NULL`, como um que é `null`, e as condições seguem a lógica do
SQL: `status <> 'paid'` deixa de fora os pedidos sem `status`.

- **Ordem:** `NULL` vem primeiro num `ORDER BY` crescente, e por último com `DESC`. O MySQL e o SQLite
  fazem o mesmo, e o PostgreSQL, o contrário.
- **`CONCAT`** com um `NULL` é `NULL`, como no MySQL e como com `||`. O PostgreSQL e o SQLite pulam o
  `NULL`: para fazer isso aqui, use `COALESCE`:

```sql
SELECT CONCAT(name, ' ', COALESCE(surname, '')) AS name FROM customers
```

### Números e tipos

- Valores de tipos diferentes nunca são iguais: `'10'` não é 10. Um valor de outro tipo não está nem
  em `total < 5` nem em `NOT (total < 5)`. Entre dois campos de tipos diferentes, `<` e `>` seguem a
  ordem de tipos do MongoDB, e `MIN`, `MAX` e `ORDER BY` também.
- Uma função que recebe um tipo que ela não aceita, como o `LENGTH` ou o `CONCAT` de um número, faz a
  consulta inteira falhar, e não só aquela linha: escreva `CONCAT(status, CAST(total AS TEXT))`. Já
  `LOWER`, `UPPER` e `SUBSTRING` aceitam um número ou uma data, como texto.
- Uma divisão por zero, também com `%`, faz a consulta inteira falhar, e uma de números escritos
  (`1 / 0`) até numa parte de um `CASE` a que nenhuma linha chega.
- Um número com decimais como 19.9 não é igual a um `Decimal128` de 19.9: compare com
  `CAST(19.9 AS DECIMAL)`.
- `/` mantém os decimais. `ROUND(2.5)` é 2, o par mais próximo, e `CAST(3.7 AS INT)` é 3.
- Um número inteiro que passa de 64 bits numa conta ou num `SUM` vira um com decimais, e perde os
  últimos dígitos.
- Um `NaN` não é achado por `total < 5`, mas num `CASE`, entre dois campos e num `MIN` ou `MAX` ele é
  menor que qualquer número.

### Textos

- Os textos ficam na ordem dos bytes: `Z` vem antes de `a`, e `é` depois de `z`.
- `LENGTH` conta caracteres: `LENGTH('ação')` é 4, como no PostgreSQL e no SQLite. O MySQL conta
  bytes, e dá 6.
- `LOWER` e `UPPER` só mudam letras sem acento.
- `CAST(x AS TEXT)` escreve como o servidor: uma data é `2026-01-31T00:00:00.000Z`, e `5.0` é `5`.

### Mais sobre arrays, datas, grupos e nomes

- Entre dois campos, com uma expressão (`tags = LOWER('GIFT')`), numa função e num `CASE`, um array é
  comparado inteiro. Um `ORDER BY` usa o menor elemento dele, ou o maior com `DESC`. Num `GROUP BY`,
  num `DISTINCT` e num `COUNT`, um array é um valor só: `[1, 2]` e `[2, 1]` são dois grupos. Dois
  documentos com os mesmos campos em outra ordem também são.
- Na igualdade de um `ON`, um campo dentro de um array de documentos junta por qualquer um deles,
  menos quando, na coleção nova, algum deles não tem esse campo ou tem `null` nele. Outra condição do `ON` que cita uma
  coleção anterior compara o array inteiro.
- As duas pontas de um `BETWEEN` podem valer por elementos diferentes de um array, e um `null` dentro
  de um array faz o `IS NULL` valer.
- Uma data menos outra é um número de milissegundos, e o `CAST` entre datas e números também os
  conta. O número tem que ser um `BIGINT`: com um `INT`, ou um inteiro pequeno como 1000, a consulta
  falha. Escreva `CAST(created_at AS BIGINT)` e `CAST(CAST(n AS BIGINT) AS DATE)`.
- `EXTRACT(SECOND FROM x)` não tem fração.
- Os valores de um `COUNT(DISTINCT x)` ficam na memória do servidor: acima de 100 MB num grupo, a
  consulta falha.
- `SELECT *, LOWER(name) AS name` muda o campo `name` do documento que mostra.
- Num `ORDER BY`, um nome dentro de uma expressão é a coluna, quando há uma com esse nome, e em SQL é
  o campo. Com `-total AS total`, `ORDER BY total * 2` dá a ordem contrária. Com o apelido,
  `ORDER BY o.total * 2`, é sempre o campo.
- Com um `JOIN`, uma função no `WHERE` sobre a primeira coleção também é calculada para os documentos
  que não têm par, e por isso pode falhar num deles.

## O que não é aceito

| Em SQL | Aqui |
|---|---|
| `INSERT`, `UPDATE`, `DELETE`, `CREATE TABLE`… | os métodos do shell: `insertOne`, `updateMany`, `deleteMany`… (veja [Escrita](mongodb.md#escrita)) |
| `EXPLAIN SELECT …` | `Ctrl+E` ou `Alt+E` no `SELECT` |
| `WITH`, `UNION`, um `SELECT` dentro de outro | um `JOIN`, ou JavaScript |
| `RIGHT JOIN` | troque a ordem das coleções e use `LEFT JOIN` |
| `FULL JOIN`, `CROSS JOIN`, `NATURAL JOIN`, `USING`, `FROM a, b` | `JOIN` ou `LEFT JOIN` com um `ON` |
| `HAVING n > 1`, em que `n` é o nome de uma coluna | o agregado de novo: `HAVING COUNT(*) > 1` |
| `SELECT DISTINCT *` | os nomes das colunas |
| `SUM(DISTINCT x)`, `COUNT(DISTINCT x, y)` | JavaScript: só o `COUNT` aceita um `DISTINCT`, de um valor |
| `SELECT TOP 10 *` | `LIMIT 10` |
| `REGEXP`, `~` | `LIKE`, ou `$regex` em JavaScript |
| `SUM(x) OVER (…)` | `$setWindowFields`, em JavaScript |
| `WHERE active` | `WHERE active = TRUE` |
| `WHERE total = NULL` | `WHERE total IS NULL` |
| `SELECT total > 100 FROM orders` | `CASE WHEN total > 100 THEN TRUE ELSE FALSE END` |
| `items[0]` | `$arrayElemAt`, em JavaScript |
| `total::text`, `CAST(total AS DECIMAL(10,2))` | `CAST(total AS TEXT)`, `ROUND(total, 2)` |
| `NULLS LAST` com `ASC`, `NULLS FIRST` com `DESC` | a ordem do `NULL` não muda |
| `SELECT 1` | um `SELECT` precisa de um `FROM` |

Para uma função de outro banco, como `ISNULL`, `LEFT` ou `DATE_ADD`, o erro diz o que escrever aqui.
Não há `information_schema`: `show collections` lista as coleções.

O [Formatar SQL](format-sql.md) não formata um `SELECT` numa conexão MongoDB.

## Linha de comando, MCP e agente de IA

A [linha de comando](cli.md) e o [servidor MCP](mcp.md) recebem um `SELECT` onde recebem um script:

```sh
databasetui query -c shop "SELECT status, COUNT(*) AS orders FROM orders GROUP BY status"
```

Ele só lê, então não precisa de `--write`. O [agente de IA](ai-agent.md#mongodb) escreve
JavaScript, e um `SELECT` dele também roda.
