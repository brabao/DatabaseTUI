---
title: Linha de comando e agentes de IA
description: Liste conexões, explore tabelas e rode SQL pelo terminal ou por um agente de IA, só leitura por padrão.
---

O mesmo binário `databasetui` funciona como ferramenta de linha de comando, no estilo do
curl: lista as conexões salvas, explora schemas e tabelas e roda uma instrução SQL,
imprimindo o resultado no terminal. Sem argumentos, continua abrindo a TUI. A CLI foi
feita para scripts e para agentes de IA com terminal (Claude Code, Codex, Grok CLI e
outros): o agente lê o `databasetui --help` e passa a saber usar os seus bancos. Ela é só
leitura, a menos que você permita escrita.

## Comandos

```sh
databasetui connections                      # as conexões salvas
databasetui schemas  -c vendas               # schemas (bancos no MySQL/MariaDB/MongoDB)
databasetui tables   -c vendas [schema]      # tabelas e views
databasetui describe -c vendas public.pedidos  # colunas, chaves, índices
databasetui query    -c vendas "select * from pedidos where id = 42"
databasetui query    -c vendas --file relatorio.sql
echo "select 1" | databasetui query -c vendas -
databasetui <comando> --help
```

`-c` recebe uma conexão salva pelo nome (sem diferenciar maiúsculas) ou pelo id; `-d`
escolhe outro banco dessa conexão. O `query` roda exatamente uma instrução; mande várias
em chamadas separadas.

Numa conexão MongoDB, o `query` recebe um script no estilo do mongosh: os statements rodam
em ordem, e o resultado é o do último; o que o `print` escreveu volta como `log`. Cada
chamada começa com um contexto JavaScript novo, então uma variável ou um `use` não passa
para a próxima. O `schemas` lista os databases, o `tables` as coleções e o `describe` os
campos e índices de uma coleção: ele recebe o nome inteiro da coleção (`a.b` é a coleção
`a.b`, nunca a `b` de um database `a`), e o `-d` escolhe o database. Um `SELECT` também
roda, traduzido para o JavaScript do shell (veja [SQL no MongoDB](mongodb-sql.md)).

```sh
databasetui query -c eventos -d loja "
const pagos = {status: 'pago'}
print('pedidos pagos:', db.pedidos.countDocuments(pagos))
db.pedidos.find(pagos, {total: 1}).sort({_id: -1}).limit(2)"
```

```json
{
  "columns": [{"name": "_id", "type": "objectId"}, {"name": "total", "type": "double"}],
  "rows": [
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "total": 120.5},
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a4a"}, "total": 89.9}
  ],
  "row_count": 2,
  "truncated": false,
  "rows_affected": null,
  "elapsed_ms": 18,
  "log": ["pedidos pagos: 1532"]
}
```

## Regras de acesso

| Comando | Conexão normal | Conexão de produção |
|---|---|---|
| sem flag | só leitura: só consultas, e a própria sessão é somente leitura, então o banco também recusa escrita | igual |
| `--write` | escrita permitida | recusado: acrescente `--allow-production` |
| `--write --allow-production` | escrita permitida | escrita permitida, menos instruções destrutivas |

Destrutivas são as que a TUI pede para confirmar em produção: `DROP`, `TRUNCATE` e
`DELETE`/`UPDATE` sem `WHERE`. Na CLI não há quem confirme, então em produção elas são
recusadas; rode-as pela TUI. Cada `query` de SQL roda numa transação própria: confirmada se der
certo, desfeita em caso de erro, tempo esgotado ou `Ctrl+C`. Controle de transação
(`BEGIN`, `COMMIT`), instruções que não rodam em transação (como `CREATE INDEX
CONCURRENTLY` ou `VACUUM`) e mudanças de configuração da sessão são recusados. No MySQL e
no MariaDB, DDL faz commit sozinho; roda com `--write`, e a saída avisa que não pôde ser
desfeito.

### Escrevendo no MongoDB

As mesmas flags valem nas conexões MongoDB. Sem `--write`, um script que escreve
(`insertOne`, `updateMany`, `drop` e afins, mesmo dentro de `try`/`catch`) é recusado antes
de a escrita chegar ao servidor, com o código `read_only`; numa conexão de produção,
`--write` sozinho termina em `production`. Com as flags:

| Operação | Conexão normal, `--write` | Produção, `--write --allow-production` |
|---|---|---|
| inserções, atualizações, substituições, remoções, `createCollection`, `createView`, `createIndex`, `$out`, `$merge` | permitido | permitido |
| destrutivas: `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, …)`, um `bulkWrite` com uma das duas últimas | permitido | recusado: `destructive` |
| administrativas: qualquer `runCommand` ou `adminCommand` que não seja leitura, e escritas em `admin`, `config`, `local` ou numa coleção `system.*` | recusado: `rejected` | recusado: `rejected` |

Uma recusa termina com o código de saída 3 e para o script ali.

```sh
databasetui query -c eventos -d loja --write '
db.pedidos.updateOne({_id: 1}, {$set: {status: "pago"}})
db.auditoria.insertOne({pedido: 1, em: new Date()})'
```

Coloque o script entre aspas simples: entre aspas duplas, o shell expandiria o `$set`.

Num replica set ou num cluster shardado, o script inteiro roda numa transação, confirmada
no final: um erro, o tempo esgotado ou `Ctrl+C` desfazem o que ele escreveu. O servidor
limita quanto tempo uma transação dura (60 segundos, se não for configurado de outro jeito).
Um comando encerrado por qualquer outro sinal deixa a transação aberta até esse limite; nada
dela fica. Algumas coisas rodam sem transação:

- toda escrita num servidor standalone, que não tem transações;
- `createCollection`, `createView`, `createIndex`, `createIndexes`, `drop`, `dropIndex`,
  `dropIndexes`, `dropDatabase`, `renameCollection`, `$out` e `$merge`;
- escritas em coleções capped e time-series.

O que o script escreveu antes de uma dessas é confirmado primeiro, então um script que as
mistura com inserções deixa de ser tudo ou nada. Na transação:

- Qualquer operação que falha a encerra de vez, mesmo que o script capture o erro: o que vem
  depois falha também, e nada do que ela escreveu fica. Para seguir depois de uma chave
  duplicada, procure o documento antes. Um erro num argumento, ou numa operação fora da
  transação (um `dropIndex` de um índice que não existe), não encerra nada.
- `estimatedDocumentCount`, `getIndexes`, `stats`, `runCommand`, `db.aggregate`, estágios
  como `$unionWith` ou `$collStats`, e o `distinct` num cluster shardado leem fora dela, e
  podem não ver o que o script acabou de escrever.
- Um cursor não continua depois de um commit no meio: antes de um `drop`, leia-o inteiro com
  `toArray()`.
- Um `writeConcern` numa operação falha; o das opções da conexão é usado no commit. Um que o
  servidor não consegue cumprir (`w=3` num set de dois) termina como um commit sem resposta,
  abaixo.
- `readConcernLevel=linearizable` ou `available` nas opções da conexão faz um script com
  `--write` falhar na primeira operação que iria na transação, mesmo uma leitura, porque
  transações não os aceitam. O que roda fora dela (`createIndex`, `drop`) continua rodando.

Um script que tentou escrever diz qual foi o caso em `atomic`:

```json
{
  "columns": [],
  "rows": [],
  "row_count": 0,
  "truncated": false,
  "rows_affected": 1,
  "atomic": false,
  "elapsed_ms": 9,
  "log": ["{\n  \"acknowledged\": true,\n  \"insertedId\": null,\n  \"matchedCount\": 1,\n  \"modifiedCount\": 1,\n  \"upsertedCount\": 0\n}"]
}
```

`true` quer dizer que tudo rodou na transação. Num erro, `true` quer dizer que nada ficou e
`false`, que algo pode ter ficado:

```json
{"error": {"code": "database", "message": "…E11000 duplicate key…", "log": ["…", "Write operations completed before the error: 1. What they wrote stays."], "atomic": false}}
```

A contagem é de operações completas. Quando um `updateMany`, um `deleteMany`, um `$out` ou
um `$merge` falha fora de uma transação e o script termina em erro, o `log` termina com mais
uma linha:
`The operation that failed may have changed some documents before the error.`

`atomic` não aparece quando o script não enviou nenhuma escrita, quando um commit ficou sem
resposta (a mensagem então diz que as escritas podem ter sido aplicadas) e no SQL. Nos
outros formatos, `false` vira uma nota: abaixo do resultado no `table` e no stderr nos
demais, para que um pipe receba só os dados. Um erro com `atomic` igual a `true` vem seguido
de `Nothing the script wrote was kept.` Um com `atomic` igual a `false` vem seguido de `Some
of what the script wrote before the error may have stayed.`, mas só quando algo pode ter
ficado: um script cuja única escrita falhou antes de mudar alguma coisa não traz essa linha.

Para ver como o servidor roda uma consulta, termine o script com `cursor.explain()` (veja
[EXPLAIN](explain.md#mongodb)). Ele lê, então não precisa de `--write`. Com `--write`, não o
ponha depois de um `aggregate` com `$out` ou `$merge`: o pipeline escreve primeiro, o `explain`
então termina em erro, e o `atomic` é `false` porque o que ele escreveu fica.

Todo `query` que chega ao banco fica registrado no Output da TUI, marcado `[CLI]`.

## Conexões e senhas

As conexões salvas vêm do `connections.toml` da pasta de configuração (veja
[Arquivos e dados](../reference/files-and-data.md)). O arquivo não guarda senhas, então
você pode copiá-lo para um servidor ou para a CI e apontar o `DATABASETUI_HOME` para a
pasta dele. Para uma conexão que não está salva, use `--url`:

```sh
databasetui query --url postgres://app@db.interno:5432/vendas "select 1"
databasetui query --url "mysql://app@10.0.0.5/loja?ssl-mode=require" "select 1"
databasetui tables --url sqlite:./demo.db
databasetui query --url mongodb://app@mongo.interno/loja "db.pedidos.countDocuments()"
databasetui tables --url mongodb+srv://app@cluster0.example.net/loja
```

Uma conexão `--url` conta como produção, a menos que você passe `--not-production`. Senha
dentro da URL é recusada: ela apareceria na lista de processos e no histórico do shell.

Uma URL `mongodb://` recebe um host só, na porta 27017 se ela não disser outra; um
endereço com vários hosts é recusado (dê um host só, ou um endereço `mongodb+srv://`). Sem
usuário (`mongodb://mongo.interno/loja`) nenhuma senha é usada; com usuário, a senha vem
dos lugares abaixo, como nos outros bancos. Opções como `authSource`, `replicaSet`, `tls`
e `tlsCAFile` são lidas da URL, e sem database nela a sessão começa em `test`.

A senha nunca vai na linha de comando. A CLI usa a primeira destas:

1. `--password-stdin`: a primeira linha da entrada padrão
   (`printf '%s\n' "$SENHA" | databasetui query -c vendas --password-stdin "..."`).
2. `DATABASETUI_PASSWORD_<NOME>`: `<NOME>` é o nome da conexão em maiúsculas, com cada
   sequência de caracteres que não sejam `A-Z` e `0-9` trocada por `_` ("Vendas Prod"
   vira `DATABASETUI_PASSWORD_VENDAS_PROD`). Para uma conexão num [grupo](#grupos),
   `DATABASETUI_PASSWORD_<GRUPO>_<NOME>` vem primeiro ("Vendas Prod" no grupo Acme vira
   `DATABASETUI_PASSWORD_ACME_VENDAS_PROD`), e a variável sem grupo continua valendo
   enquanto só uma conexão tiver aquele nome. Para conexões `--url`, `DATABASETUI_PASSWORD`.
3. O keyring do sistema, onde a TUI a salvou (na sua máquina não precisa configurar nada).

Sem senha, o erro diz qual variável definir. Na CI:

```yaml
- run: databasetui query -c relatorios -f csv --file mensal.sql > mensal.csv
  env:
    DATABASETUI_HOME: ./ci/databasetui
    DATABASETUI_PASSWORD_RELATORIOS: ${{ secrets.RELATORIOS_DB_PASSWORD }}
```

Túneis SSH funcionam quando nada precisa ser perguntado: uma chave no `ssh-agent` ou sem
passphrase, e um host que já está no `known_hosts` (ou `StrictHostKeyChecking accept-new`).

Uma conexão que segue um container Docker (veja
[Containers Docker](connections.md#containers-docker)) pergunta ao Docker o endereço do
container a cada comando. `connections` mostra o container numa coluna `docker`
(`projeto/serviço`, o nome do container, ou `null` no JSON). Um container que não existe,
está parado ou não publica a porta é um erro com o código `docker`.

### Grupos

As conexões salvas podem estar num grupo, como uma empresa ou um cliente (veja
[Conexões](connections.md#grupos)). `--group` restringe um comando a um grupo, em qualquer
caixa:

```sh
databasetui connections --group acme
databasetui query -c producao --group Acme "select count(*) from notas"
```

`connections` mostra os grupos numa coluna `group` (`null` no JSON para uma conexão sem
grupo). Quando dois grupos têm cada um uma conexão com o mesmo nome, `-c` sozinho é um erro
de uso que cita as duas, e `--group` (ou o id da conexão) escolhe uma. Um grupo que não
existe também é um erro. `--group` só vale para conexões salvas, não para `--url`.

`--group` é um filtro para o comando que você digita, não uma barreira: para manter um
agente de IA dentro de um grupo, inicie o [servidor MCP](mcp.md#grupos) com `--group`.

## Formatos de saída

`-f`/`--format` aceita `table`, `json`, `jsonl`, `csv`, `tsv`, `markdown`, `sql` e `html`
(os dois últimos só no `query`). Sem ele, a saída é uma tabela alinhada no terminal e
JSON quando outro programa a lê, que é o caso de um agente. O `query` em JSON:

```json
{
  "columns": [{"name": "id", "type": "int4"}],
  "rows": [{"id": 1}],
  "row_count": 1,
  "truncated": false,
  "rows_affected": null,
  "elapsed_ms": 12
}
```

`--limit` limita as linhas (padrão 200, `0` para sem limite), para que um `select *` numa
tabela grande não encha o contexto de um agente; um resultado cortado avisa
(`"truncated": true`, ou uma linha no stderr nos formatos de arquivo). `--timeout` limita
conexão mais execução (padrão 30 segundos).

No MongoDB, `json` e `jsonl` escrevem cada documento em Extended JSON relaxado
(`{"$oid": ...}`, `{"$date": ...}`, `{"$numberDecimal": ...}`), com os campos na ordem do
documento e sem os campos que ele não tem; os outros formatos escrevem o texto da grade. O
que o script imprimiu vai num array `log` depois de `elapsed_ms` no `json` (sempre
presente no MongoDB, talvez vazio; nunca no SQL), numa primeira linha `{"log": [...]}` no
`jsonl` quando há algo, acima da grade no `table` e no stderr nos outros formatos.

## Erros e códigos de saída

| Código | Significado |
|---|---|
| 0 | sucesso, inclusive resultado vazio |
| 1 | erro de banco, de conexão, de SSH, do Docker ou de senha |
| 2 | erro de uso |
| 3 | recusado pelas regras de acesso |
| 4 | tempo esgotado |
| 130 | interrompido com `Ctrl+C` |

Em JSON o erro vai para a saída padrão, para que o agente sempre leia um JSON válido:

```json
{"error": {"code": "read_only", "message": "This statement writes, and the CLI is read-only by default.", "hint": "Run it again with --write to allow writes."}}
```

Os códigos são `usage`, `read_only`, `production`, `destructive`, `rejected`,
`connection`, `password_required`, `ssh`, `docker`, `database`, `timeout` e `interrupted`. Nos
outros formatos, a mensagem e a dica vão para o stderr. As mensagens da CLI são em
inglês, para ficarem estáveis para agentes e scripts.

Quando um script MongoDB falha, o que ele imprimiu antes do erro vem num array `log`
dentro de `error` (só quando há algo), ou no stderr antes da mensagem nos outros formatos.
Quando o erro tem uma posição, a mensagem dá a linha e a coluna no script inteiro.

## Usando com um agente de IA

Um agente com terminal só precisa saber que a ferramenta existe. Acrescente isto ao
`CLAUDE.md`, `AGENTS.md` ou equivalente do seu projeto:

```markdown
## Bancos de dados
Use a CLI `databasetui` para olhar os bancos (rode `databasetui --help` primeiro).
Liste-os com `databasetui connections`, explore com `tables` e `describe` e consulte com
`databasetui query -c <nome> "<sql>"`. Ela é só leitura; não use --write a menos que eu
peça uma alteração. Em conexões MongoDB, o `query` recebe um script no estilo do mongosh.
```

Se o app do agente suporta MCP, o [servidor MCP](mcp.md) é a escolha mais segura: lá você
fixa as permissões na configuração do app, e a escrita é uma ferramenta própria, que o app
pede para você aprovar.

Tenha em mente contra o que as flags protegem: elas impedem escrita por acidente, não um
agente que decida passar `--write`. Uma senha em variável de ambiente fica fora da linha
de comando, mas um agente com shell ainda consegue ler a variável. Para um isolamento de
verdade, dê à conexão do agente um usuário de banco que só possa fazer `SELECT`.
