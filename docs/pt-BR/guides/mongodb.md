---
title: MongoDB
description: Conecte ao MongoDB, rode scripts no estilo do mongosh, leia documentos em grade ou em texto, escreva em transações, veja planos de consulta e faça o mesmo pela linha de comando e pelo MCP.
---

Uma conexão MongoDB fala o JavaScript do shell do MongoDB: você digita
`db.orders.find({status: "paid"})` como no mongosh, e os documentos voltam na grade de
resultado. Um `SELECT` em SQL também funciona (veja [SQL no MongoDB](mongodb-sql.md)). Esta página
cobre como conectar, o editor, os resultados, a escrita, as transações, os planos de consulta, o
agente de IA, o que pode rodar, e a linha de comando e o servidor MCP. MongoDB 6.0 ou mais novo.

![Uma conexão MongoDB: os campos e índices de uma coleção na árvore, um find completado e rodado na grade, os documentos em texto e uma contagem pela linha de comando](../../media/mongodb.gif)

## Conectar

No painel Bancos, `a` abre o formulário de conexão; escolha `mongodb` no Tipo (a porta passa
a 27017). O caminho mais rápido é o campo Colar URI: cole um endereço `mongodb://` ou
`mongodb+srv://` e ele preenche Host, Porta, Usuário, Database, SRV, Base de auth, Replica
set, TLS e as outras Opções. Uma senha dentro da URI vai para o keyring, ou é perguntada,
como o Modo da senha diz; ela nunca é escrita no `connections.toml`. Uma opção que guarda um
segredo, ou uma autenticação que não seja SCRAM, é recusada. De um endereço com vários hosts
o formulário guarda o primeiro, e o driver acha os outros membros a partir dele.

- **Atlas e outros endereços `mongodb+srv://`:** o SRV fica ligado, e o driver busca os
  membros e as opções do cluster no DNS. Usuário e Base de auth vêm da URI.
- **Database:** onde o `db` do shell começa. Vazio quer dizer `test`, como no mongosh; um
  `use` na aba ou o `F6` escolhe outro.
- **TLS:** `padrão` segue a regra do próprio MongoDB (TLS com SRV, sem TLS sem SRV);
  `disable`, `require` e `verify-full` funcionam como no guia de [Conexões](connections.md),
  e os certificados do sistema são aceitos, mais um arquivo de CA seu. Não há `verify-ca`: o
  nome do host é sempre conferido.
- **Túneis SSH** funcionam como nos outros bancos (veja [Túneis SSH](ssh-tunnels.md)), e o
  certificado do servidor continua conferido pelo nome através do túnel. Um endereço SRV não
  passa por túnel: desligue o SRV e use o host de um membro.
- **Docker:** um container MongoDB aparece na lista de Origem como os outros (veja
  [Containers Docker](connections.md#containers-docker)); o usuário root vem de
  `MONGO_INITDB_ROOT_USERNAME`, com `admin` como Base de auth.

`Ctrl+T` testa a conexão. Um servidor anterior ao 6.0 gera um aviso, e o databasetui conecta
assim mesmo.

## O editor

Uma aba numa conexão MongoDB recebe JavaScript no estilo do mongosh. `F5` roda o statement
sob o cursor, ou a seleção; um statement termina num `;` ou no fim de uma linha completa (uma
linha que termina em `.`, `,` ou num operador, ou uma linha seguinte que começa com `.`,
continua). As variáveis vivem enquanto a aba existe: um `const` definido numa execução está
lá na seguinte, e rodar a mesma declaração de novo funciona.

```js
use shop
const since = ISODate("2026-01-01")
db.orders.find({status: "paid", at: {$gte: since}}).sort({at: -1}).limit(20)
```

- **SQL:** um statement que começa com `SELECT` é traduzido e roda. Ele termina num `;` ou numa
  linha em branco, e "Mostrar o JavaScript gerado", na paleta de comandos, mostra em que ele se
  transforma (veja [SQL no MongoDB](mongodb-sql.md)).
- **Comandos do shell:** `use <database>`, `show dbs` (ou `show databases`) e `show
  collections` (ou `show tables`).
- **Database atual:** o `use shop` leva a aba para o `shop`, e um script que roda
  `db = db.getSiblingDB("shop")` também.
- **Saída:** `print` e `printjson` escrevem acima do resultado, e na visão de texto.
- **Promises:** um erro numa função `async` que ninguém espera também encerra o script. Um
  `catch` só conta quando é ligado no statement que criou a promise.
- **Database:** `getCollection`, `getCollectionNames`, `getCollectionInfos`, `getSiblingDB`,
  `getName`, `aggregate`, `stats`, `createCollection`, `createView`, `dropDatabase`,
  `runCommand` e `adminCommand`.
- **Coleção, leitura:** `find`, `findOne`, `aggregate`, `countDocuments`,
  `estimatedDocumentCount`, `count`, `distinct`, `getIndexes`, `stats`, `getName` e
  `getFullName`.
- **Coleção, escrita:** `insertOne`, `insertMany`, `updateOne`, `updateMany`, `replaceOne`,
  `deleteOne`, `deleteMany`, `findOneAndUpdate`, `findOneAndReplace`, `findOneAndDelete`,
  `bulkWrite`, `createIndex`, `createIndexes`, `dropIndex`, `dropIndexes`, `drop` e
  `renameCollection` (veja [Escrita](#escrita)).
- **Cursores:** `sort`, `limit`, `skip`, `project`, `batchSize`, `hint`, `maxTimeMS`,
  `toArray`, `forEach`, `map`, `hasNext`, `next`, `count`, `explain` e `pretty`.
- **Valores:** `ObjectId`, `ISODate`, `NumberInt`, `NumberLong`, `NumberDecimal`, `UUID`,
  `BinData`, `Timestamp`, `MinKey` e `MaxKey`.

Os métodos recebem os argumentos do [manual do
MongoDB](https://www.mongodb.com/docs/manual/reference/method/). Chamar um nome que não é
método dá um erro com a lista dos que existem. O autocomplete sugere databases, coleções e
métodos e, dentro dos argumentos, os campos da coleção e os operadores `$` (veja
[Autocomplete](autocomplete-snippets.md#mongodb)). `F9` cancela um statement em execução,
inclusive um laço que nunca termina: o motor para, e o databasetui pede ao servidor que
encerre a operação (`killOp`). Um script que passa do limite de memória ou de pilha falha e
a aba continua (veja [Configurações](#configurações)).

## Resultados

Um statement que termina num cursor, num documento ou num array de documentos preenche a
grade: uma coluna por chave de primeiro nível, `_id` primeiro, e uma chave vista pela
primeira vez num lote seguinte entra como coluna nova. Um documento sem um campo mostra a
célula vazia e apagada, o que não é `null` (`NULL`). Datas aparecem em ISO 8601, em UTC; um
ObjectId como `ObjectId("…")`; documentos e arrays aninhados como JSON compacto, que o
visualizador de valor abre indentado. Qualquer outro valor vira uma coluna `result`, e um
statement que só imprime já abre em texto. Também abrem em texto a resposta de uma escrita e
um statement que falha depois de imprimir algo, com o erro no final.

`t` no painel Result alterna entre a grade e a visão de texto: o que o statement imprimiu e
depois cada documento carregado em Extended JSON relaxado, indentado (veja
[Resultados](results.md)). Copiar ou exportar como JSON ou JSON Lines escreve os documentos
em Extended JSON relaxado (`{"$oid": …}`, `{"$date": …}`), na ordem das suas chaves e sem os
campos que eles não têm; os outros formatos escrevem o texto da grade.

## Escrita

Os métodos de escrita recebem o que recebem no mongosh e dão a mesma resposta, mostrada em
texto. O que não é uma resposta dessas aparece na grade: o documento do `findOneAnd…`, o
nome que o `createIndex` devolve e o `true` ou `false` do `drop`. O resumo conta os
documentos gravados.

```js
db.orders.updateMany({status: "new", at: {$lt: ISODate("2026-01-01")}}, {$set: {status: "old"}})
db.orders.createIndex({status: 1, at: -1})
```

Em autocommit cada operação é salva por si só, como no mongosh. No modo manual, que é onde as
conexões de produção começam, o que você escreve espera numa transação (veja
[Transações](#transações)). A linha de comando e o MCP rodam o script inteiro numa transação
quando o servidor as tem (veja [Linha de comando e MCP](#linha-de-comando-e-mcp)).

- **Cancelamento e erros:** fora de uma transação, o que já foi gravado fica, e o
  databasetui diz quantas operações tinham completado: `Cancelado. Operações de escrita
  completadas: 3; o que elas gravaram fica.` Se uma ainda estava rodando, ela pode ter sido
  aplicada, e a mensagem também diz isso. Um statement que falha diz o mesmo antes do erro.
  Um `updateMany` que para numa chave duplicada já mudou os documentos anteriores, e não dá
  para saber quantos: quando um `updateMany`, um `deleteMany` (também num `bulkWrite`), um
  `$out` ou um `$merge` falha e o statement termina em erro, mais uma linha diz `A operação
  que falhou pode ter mudado alguns documentos antes do erro.` Na
  [Saída](output-history.md), a entrada de um script que deixou algo gravado começa com
  `parcial:`.
- **`bulkWrite`** confere todos os itens antes de enviar o primeiro, e então os envia um a
  um. Em ordem, ele para no primeiro erro, inclusive uma falha de write concern. Com
  `{ordered: false}` ele roda os outros e informa só o primeiro erro, com quantos
  completaram: `(operações completadas: 2 de 4)`. Numa transação ele também para no primeiro
  erro, e nada dele fica.
- **`undefined` no filtro** de uma escrita é erro, porque quase sempre é um nome digitado
  errado, e como `null` ele casaria com todo documento sem o campo.
- **Uma opção desconhecida** de uma leitura ou de uma escrita de documentos é um erro que
  lista as que o método aceita, então um `limt` digitado errado não lê a coleção inteira. As
  opções de `createIndex`, `createCollection` e `createView` vão para o servidor, que as
  confere. Uma escrita com `w: 0` é recusada, porque o servidor não responderia.
- **16 MB** é o máximo que os argumentos de uma chamada podem somar: divida um `insertMany`
  grande.

## Transações

Num replica set ou num cluster shardado, "Alternar autocommit/manual" na paleta de comandos põe
a aba no modo manual; uma conexão de produção já começa nele. A primeira escrita então abre uma
transação, o `F7` faz commit e o `F8` faz rollback.

O servidor encerra uma transação cerca de 60 segundos depois que ela abre, e não há savepoints:
uma operação que falha nela perde tudo o que ela guarda. Um `createIndex`, um `drop` ou um
`$out` não cabe numa transação e antes faz o commit do que está lá, o que uma conexão de
produção pergunta antes. Um servidor standalone não
tem transações, e salva cada escrita na hora. Todas as regras estão em
[Transações](transactions.md#mongodb).

## Planos de consulta

`Ctrl+E` mostra o plano do `find` ou do `aggregate` com que o statement termina, ou de um
`SELECT`, e `Alt+E` também o mede. Nada é escrito, então nenhum dos dois pergunta nada. Num
script, `cursor.explain()` devolve o plano como documento. Veja [EXPLAIN](explain.md#mongodb).

## Agente de IA

A [aba IA](ai-agent.md) funciona em conexões MongoDB: pergunte em linguagem natural, e o agente
explora as coleções e roda scripts do shell por você. No modo Leitura ele só lê, em qualquer
servidor. No modo Livre o que ele escreve espera o seu `F7` ou `F8`, o que pede um replica set
ou um cluster shardado. Veja [O agente no MongoDB](ai-agent.md#mongodb).

## Segurança

Toda chamada que chega ao servidor é classificada antes de qualquer coisa ser enviada:

| Classe | Exemplos |
|---|---|
| Leitura | `find`, `aggregate` sem `$out`/`$merge`, `countDocuments`, `distinct`, `getIndexes`, `stats`, e `runCommand` de um comando de leitura (`ping`, `dbStats`, `collStats`, `listCollections`, `find`…) |
| Escrita | `insertOne`, `insertMany`, `updateOne`, `replaceOne`, `deleteOne`, `updateMany` e `deleteMany` com filtro, `findOneAnd…`, `bulkWrite`, `aggregate` com `$out`/`$merge`, `createIndex`, `createCollection`, `createView` |
| Destrutiva | `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, …)`, um `bulkWrite` com uma das duas últimas |
| Administrativa | qualquer outro `runCommand` ou `adminCommand` (usuários, papéis, configurações do servidor, `killOp`), e qualquer escrita em `admin`, `config`, `local` ou numa coleção `system.*` |

O que acontece então depende de onde ela roda:

| Classe | TUI | TUI, produção | `--write` | Produção, `--write --allow-production` |
|---|---|---|---|---|
| Leitura | roda | roda | roda | roda |
| Escrita | roda | roda | roda | roda |
| Destrutiva | roda | pergunta | roda | recusada |
| Administrativa | roda | pergunta | recusada | recusada |

A linha de comando e o MCP só leem sem `--write`, e em produção também sem
`--allow-production`. Uma recusa vem antes de a operação chegar ao servidor, diz qual e por
quê, e encerra o script mesmo dentro de `try`/`catch`. Em produção, uma escrita que não cabe
na transação aberta também pergunta, porque salva o que está lá. Como a TUI pergunta está em
[Segurança em produção](production-safety.md#mongodb), e o que o agente de IA pode fazer, em
[Agente de IA](ai-agent.md#mongodb).

A garantia completa continua sendo um usuário do banco que não pode escrever. Para as
conexões que você só navega com o databasetui, crie um com o papel `read`, no mongosh:

```js
db.getSiblingDB("admin").createUser({
  user: "reader",
  pwd: passwordPrompt(),
  roles: [{role: "read", db: "shop"}]
})
```

## Linha de comando e MCP

A [linha de comando](cli.md) e o [servidor MCP](mcp.md) abrem conexões MongoDB. Eles só leem,
e um script que escreve termina em `read_only`, a não ser que você permita a escrita com
`--write` (no MCP, pela ferramenta `execute`).

```sh
databasetui query -c shop "
const paid = {status: 'paid'}
print('paid:', db.orders.countDocuments(paid))
db.orders.find(paid).sort({at: -1}).limit(5)"
```

- O `query` recebe um script inteiro: os statements rodam em ordem, e o resultado é o do
  último. O que o `print` escreveu volta num array `log` (acima da grade em `table`, no
  stderr nos outros formatos de texto).
- Um `SELECT` também roda, sozinho ou entre os statements do script (veja
  [SQL no MongoDB](mongodb-sql.md)).
- Com `--write`, num replica set ou num cluster shardado, o script roda numa transação só: ou
  tudo fica ou nada fica, menos o que não pode rodar numa. O `atomic` da resposta diz qual foi
  o caso. As regras estão em [Escrevendo no MongoDB](cli.md#escrevendo-no-mongodb).
- No MCP, o script vai em `script` ou em `sql`; o `list_connections` diz
  `"language": "mongodb-shell"` para uma conexão MongoDB.
- Cada chamada começa com um contexto JavaScript novo: uma variável ou um `use` não passa
  para a chamada seguinte.
- `--format json` e `jsonl`, e as respostas do MCP, escrevem os documentos em Extended JSON
  relaxado, na ordem das suas chaves.
- O `schemas` lista os databases, o `tables` as coleções e o `describe` os campos e índices
  de uma coleção. Ele recebe o nome inteiro da coleção (`a.b` é a coleção `a.b`): escolha o
  database com `-d` (no MCP, `schema` ou `database`).
- O `--url` aceita endereços `mongodb://` e `mongodb+srv://` com um host só (veja
  [Conexões e senhas](cli.md#conexões-e-senhas)).

## Configurações

O `[mongodb]` do `config.toml` vale para a TUI, a linha de comando e o servidor MCP:

```toml
[mongodb]
sample_size = 100       # documentos da amostra que infere os campos de uma coleção
memory_limit_mb = 256   # memória que o JavaScript de uma aba pode usar
stack_limit_kb = 1024   # pilha que o JavaScript de uma aba pode usar
```

Os campos de uma coleção, no painel Bancos, no autocomplete e para o agente de IA, vêm de
uma amostra dos seus documentos, então um campo que poucos documentos têm pode faltar. As
faixas de valores estão na [referência de configuração](../reference/config.md#mongodb).

## Limitações

O que não funciona no MongoDB, ou funciona de outro jeito, está em
[Limitações conhecidas](../reference/limitations.md#mongodb).
