---
title: MongoDB
description: Conecte ao MongoDB, rode scripts no estilo do mongosh, leia documentos em grade ou em texto e consulte pela linha de comando e pelo MCP.
---

Uma conexão MongoDB fala o JavaScript do shell do MongoDB em vez de SQL: você digita
`db.orders.find({status: "paid"})` como no mongosh, e os documentos voltam na grade de
resultado. Esta página cobre como conectar, o editor, os resultados, o que pode rodar, e a
linha de comando e o servidor MCP. Por enquanto o MongoDB só lê: toda operação que mudaria o
banco é recusada antes de ser enviada. MongoDB 6.0 ou mais novo.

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

- **Comandos do shell:** `use <database>`, `show dbs` (ou `show databases`) e `show
  collections` (ou `show tables`).
- **Saída:** `print` e `printjson` escrevem acima do resultado, e na visão de texto.
- **Database:** `getCollection`, `getCollectionNames`, `getCollectionInfos`, `getSiblingDB`,
  `getName`, `aggregate`, `stats`, `runCommand` e `adminCommand` (só leitura).
- **Coleção:** `find`, `findOne`, `aggregate`, `countDocuments`, `estimatedDocumentCount`,
  `count`, `distinct`, `getIndexes`, `stats`, `getName` e `getFullName`; os métodos de
  escrita (`insertOne`, `updateMany`, `drop`…) existem, mas são recusados por enquanto (veja
  [Segurança](#segurança)).
- **Cursores:** `sort`, `limit`, `skip`, `project`, `batchSize`, `hint`, `maxTimeMS`,
  `toArray`, `forEach`, `map`, `hasNext`, `next`, `count` e `pretty`.
- **Valores:** `ObjectId`, `ISODate`, `NumberInt`, `NumberLong`, `NumberDecimal`, `UUID`,
  `BinData`, `Timestamp`, `MinKey` e `MaxKey`.

Os métodos recebem os argumentos do
[manual do MongoDB](https://www.mongodb.com/docs/manual/reference/method/). Chamar um nome
que não é método dá um erro com a lista dos que existem. O autocomplete sugere coleções,
métodos e databases (veja [Autocomplete](autocomplete-snippets.md#mongodb)). `F9` cancela
um statement em execução, inclusive um laço que nunca termina: o motor para, e o servidor
para a operação quando a conexão fecha. Um script que passa do limite de memória ou de
pilha falha e a aba continua (veja [Configurações](#configurações)).

## Resultados

Um statement que termina num cursor, num documento ou num array de documentos preenche a
grade: uma coluna por chave de primeiro nível, `_id` primeiro, e uma chave vista pela
primeira vez num lote seguinte entra como coluna nova. Um documento sem um campo mostra a
célula vazia e apagada, o que não é `null` (`NULL`). Datas aparecem em ISO 8601, em UTC; um
ObjectId como `ObjectId("…")`; documentos e arrays aninhados como JSON compacto, que o
visualizador de valor abre indentado. Qualquer outro valor vira uma coluna `result`, e um
statement que só imprime já abre em texto.

`t` no painel Result alterna entre a grade e a visão de texto: o que o statement imprimiu e
depois cada documento carregado em Extended JSON relaxado, indentado (veja
[Resultados](results.md)). Copiar ou exportar como JSON ou JSON Lines escreve os documentos
em Extended JSON relaxado (`{"$oid": …}`, `{"$date": …}`), na ordem das suas chaves e sem os
campos que eles não têm; os outros formatos escrevem o texto da grade.

## Segurança

Toda chamada que chega ao servidor é classificada antes de qualquer coisa ser enviada:

| Classe | Exemplos |
|---|---|
| Leitura | `find`, `aggregate` sem `$out`/`$merge`, `countDocuments`, `distinct`, `getIndexes`, `stats`, e `runCommand` de um comando de leitura (`ping`, `dbStats`, `collStats`, `listCollections`, `find`…) |
| Escrita | `insertOne`, `insertMany`, `updateOne`, `replaceOne`, `deleteOne`, `updateMany` e `deleteMany` com filtro, `findOneAnd…`, `bulkWrite`, `aggregate` com `$out`/`$merge`, `createIndex`, `createCollection` |
| Destrutiva | `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, …)` |
| Administrativa | qualquer outro `runCommand` ou `adminCommand`: usuários, papéis, configurações do servidor, `killOp` |

Nesta versão só leituras rodam. O resto é recusado antes de chegar ao servidor, na TUI, na
linha de comando e no servidor MCP, e a mensagem diz qual operação e por quê. A recusa
encerra o statement mesmo dentro de `try`/`catch`.

A garantia completa continua sendo um usuário do banco que não pode escrever. Para as
conexões que você navega com o databasetui, crie um com o papel `read`, no mongosh:

```js
db.getSiblingDB("admin").createUser({
  user: "reader",
  pwd: passwordPrompt(),
  roles: [{role: "read", db: "shop"}]
})
```

## Linha de comando e MCP

A [linha de comando](cli.md) e o [servidor MCP](mcp.md) abrem conexões MongoDB, e ali só
leem: `--write`, `--allow-production` e a ferramenta `execute` não mudam nada, e um script
que escreve termina em `read_only`.

```sh
databasetui query -c shop "
const paid = {status: 'paid'}
print('paid:', db.orders.countDocuments(paid))
db.orders.find(paid).sort({at: -1}).limit(5)"
```

- O `query` recebe um script inteiro: os statements rodam em ordem, e o resultado é o do
  último. O que o `print` escreveu volta num array `log` (acima da grade em `table`, no
  stderr nos outros formatos de texto).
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

Os campos de uma coleção no painel Bancos vêm de uma amostra dos seus documentos, então um
campo que poucos documentos têm pode faltar. As faixas de valores estão na
[referência de configuração](../reference/config.md#mongodb).

## Limitações

O que o MongoDB ainda não faz (escrita, transações, explain, o agente de IA, autocomplete
de campos) está em [Limitações conhecidas](../reference/limitations.md#mongodb).
