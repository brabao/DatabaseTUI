---
title: Servidor MCP para agentes de IA
description: Sirva as suas conexões salvas ao Claude, Codex, ChatGPT, Grok e outros clientes MCP, só leitura a menos que você permita escrita.
---

O `databasetui mcp` serve as suas conexões salvas a agentes de IA pelo
[Model Context Protocol](https://modelcontextprotocol.io). O app do agente (Claude Code,
Claude Desktop, Codex, o app do ChatGPT para desktop, Grok CLI e outros) inicia o servidor
e chama as ferramentas dele: listar as conexões, explorar schemas e tabelas e rodar SQL.
Ele faz o que a [linha de comando](cli.md) faz, com três diferenças:

- **Você fixa as permissões uma vez, na configuração do cliente.** O agente não consegue
  ampliá-las: não há flag para ele passar.
- **Escrita é uma ferramenta separada.** Os clientes pedem aprovação antes de rodar uma
  ferramenta, então você pode liberar as leituras de vez e continuar aprovando cada escrita.
- **As conexões ficam abertas entre as chamadas**, túneis SSH incluídos, e cada query não
  paga a conexão.

O servidor roda na sua máquina e conversa pela entrada e pela saída padrão; nada escuta na
rede.

## Como registrar

Claude Code:

```sh
claude mcp add databasetui -- databasetui mcp
```

Codex, e o app do ChatGPT para desktop (que lê a configuração do Codex):

```sh
codex mcp add databasetui -- databasetui mcp
```

ou em `~/.codex/config.toml`:

```toml
[mcp_servers.databasetui]
command = "databasetui"
args = ["mcp"]
```

Grok CLI:

```sh
grok mcp add databasetui -- databasetui mcp
```

Claude Desktop e outros clientes com configuração em JSON (`mcpServers`):

```json
{
  "mcpServers": {
    "databasetui": { "command": "databasetui", "args": ["mcp"] }
  }
}
```

Se o cliente não encontrar o programa, dê o caminho completo do `databasetui` (o `which
databasetui` mostra). As opções abaixo vão depois de `mcp`, como mais argumentos.

## Permissões

| Servidor iniciado com | Conexão comum | Conexão de produção |
|---|---|---|
| `databasetui mcp` | só leitura | só leitura |
| `databasetui mcp --write` | escrita permitida, pelo `execute` | só leitura |
| `databasetui mcp --write --allow-production` | escrita permitida | escrita permitida, menos as instruções destrutivas |

As leituras sempre rodam numa sessão somente leitura. No SQL o próprio banco garante a
somente leitura; um script MongoDB que escreve é recusado antes de a escrita ser enviada.
Instruções destrutivas (`DROP`, `TRUNCATE`, e `DELETE`/`UPDATE` sem `WHERE`) nunca rodam
em produção pelo MCP: rode-as pela TUI, que pede confirmação. Cada chamada SQL é uma
instrução na sua própria transação: confirmada quando dá certo, desfeita num erro, num
tempo esgotado ou num cancelamento.

Em conexões MongoDB o `query` também só lê: um script que escreve (`insertOne`,
`updateMany`, `drop` e afins, mesmo dentro de `try`/`catch`) é recusado antes de a escrita
chegar ao servidor, com o código `read_only`. O `execute` escreve, como diz a tabela acima.
Em produção, as operações destrutivas (`drop`, `dropDatabase`, `dropIndex`,
`renameCollection`, `deleteMany({})`, `updateMany({}, …)`, um `bulkWrite` com uma das duas
últimas) são recusadas com `destructive`; as administrativas (um `runCommand` que não seja
leitura, escritas em `admin`, `config`, `local` ou numa coleção `system.*`) são recusadas
com `rejected` em qualquer conexão. Nenhuma pergunta é feita. Uma recusa para o script ali.

Num replica set ou num cluster shardado um script do `execute` roda numa transação,
confirmada no fim: um erro que encerra o script, o erro de uma operação da transação (mesmo
um que o script capture), um tempo esgotado ou um cancelamento desfaz o que ele escreveu. Um
servidor standalone não tem transações, e algumas operações não rodam numa (veja
[Escrevendo no MongoDB](cli.md#escrevendo-no-mongodb), também para o que muda numa transação): o que foi
escrito fora da transação, ou confirmado antes de uma operação dessas, fica. A resposta de
um script que enviou uma escrita diz o caso em `atomic`, e o erro dele também: `true` quer
dizer que toda escrita foi na transação (num erro, nada ficou), `false` que nem todas foram
(num erro, algo pode ter ficado, então confira os dados antes de rodar o script de novo).
Quando o servidor não confirma um commit, o erro diz isso e vem sem `atomic`: as escritas
podem ter sido aplicadas.

Quando o cliente fecha a conexão, o servidor interrompe as chamadas que ainda rodam, desfaz o
que elas estavam escrevendo numa transação e termina. Um script ou um cliente seu precisa manter
a entrada aberta até as respostas chegarem: uma chamada enviada logo antes de fechá-la é
respondida como interrompida.

Outras opções:

- `--group acme,globex` — o servidor só enxerga as conexões desses [grupos](#grupos).
- `--connections vendas,estoque` — o servidor só enxerga essas conexões salvas (nomes ou
  ids; com `--group`, procuradas dentro desses grupos).
- `--max-rows N` — o máximo de linhas que uma chamada pode pedir (padrão 1000). Uma chamada
  devolve 200 linhas a menos que peça outro `limit`; um resultado acima de 64 KiB é cortado
  e diz `"truncated": true`.
- `--timeout SEGUNDOS` — o limite de cada chamada, conexão incluída (padrão 30).

Por exemplo, escrita fora de produção e só em duas conexões:

```sh
claude mcp add databasetui -- databasetui mcp --write --connections vendas,estoque
```

## Grupos

Quando suas conexões estão em [grupos](connections.md#grupos), um por empresa ou cliente,
você pode registrar um servidor por grupo. `--group` o isola: o agente só enxerga as
conexões daquele grupo, e as outras não aparecem na lista nem são encontradas pelo nome,
peça ele o que pedir.

```sh
claude mcp add databasetui-acme -- databasetui mcp --group Acme
claude mcp add databasetui-globex -- databasetui mcp --group Globex
```

A restrição segue o `connections.toml`: uma conexão que você coloca no grupo depois passa a
ser vista, uma que você tira dele deixa de ser. Um grupo que não existe impede o servidor
de iniciar, com código de saída 2.

Um servidor sem `--group` enxerga todos os grupos. Cada ferramenta aceita um `group`
opcional, e o servidor explica ao agente que grupos costumam ser empresas ou clientes, então
um pedido como "no grupo Acme, some as notas deste mês na conexão producao" chega à conexão
certa mesmo quando outro grupo tem uma conexão com o mesmo nome. `list_connections` devolve
o `group` de cada conexão e, com `group`, lista só aquele grupo.

## Ferramentas

| Ferramenta | O que faz |
|---|---|
| `list_connections` | as conexões que o servidor enxerga, com `"access": "read"` ou `"write"` e `"language": "sql"` ou `"mongodb-shell"` (o que o `query` recebe) em cada uma; `docker` diz o container que a conexão segue (veja [Containers Docker](connections.md#containers-docker)) |
| `list_schemas` | os schemas de uma conexão (os bancos, no MySQL, no MariaDB e no MongoDB) |
| `list_tables` | as tabelas e views de um schema, ou as coleções de um banco do MongoDB (padrão: o schema padrão da conexão) |
| `describe_table` | as colunas de uma tabela, as chaves estrangeiras nos dois sentidos e os índices; no MongoDB, os campos e índices de uma coleção |
| `query` | uma instrução só de leitura, ou um script MongoDB, em `sql` ou `script`; devolve as colunas e as linhas |
| `execute` | uma instrução, ou um script MongoDB, que pode escrever (só com `--write`), em `sql` ou `script`; devolve `rows_affected` |

Cada ferramenta recebe `connection` (o nome de uma conexão salva, em qualquer caixa, ou o
id), um `group` opcional (quando dois grupos têm uma conexão com esse nome) e um `database`
opcional. Os resultados são o JSON do `--format json` da linha de
comando; os erros são `{"error": {"code", "message", "hint"}}`, com os mesmos códigos. O
servidor também explica ao agente como usar as ferramentas e o que este servidor permite.

## Senhas

O servidor encontra a senha como a linha de comando, sem a entrada padrão (que é o
protocolo):

1. `DATABASETUI_PASSWORD_<NOME>`, em que `<NOME>` é o nome da conexão em maiúsculas, com
   cada sequência de caracteres fora de `A-Z` e `0-9` trocada por `_` ("Vendas Prod" vira
   `DATABASETUI_PASSWORD_VENDAS_PROD`). Para uma conexão num grupo,
   `DATABASETUI_PASSWORD_<GRUPO>_<NOME>` vem primeiro (`DATABASETUI_PASSWORD_ACME_VENDAS_PROD`);
   a variável sem grupo continua valendo enquanto só uma das conexões que o servidor enxerga
   tiver aquele nome.
2. O keyring do sistema, como a TUI salvou.

Na sua própria máquina o keyring basta: conecte uma vez pela TUI com "salvar senha" e o
servidor a encontra. Em outros lugares, defina a variável no `env` do servidor na
configuração do cliente (`claude mcp add databasetui -e DATABASETUI_PASSWORD_VENDAS=... --
databasetui mcp`, `env = { ... }` no TOML do Codex, `"env": { ... }` no JSON). Esse arquivo
passa a guardar a senha em texto puro, então prefira o keyring onde houver um.

Túneis SSH funcionam como na linha de comando: com `ssh-agent` ou uma chave sem
passphrase, e um host que já esteja no `known_hosts`. O servidor não faz perguntas.

## Histórico

As execuções de `query` e `execute` vão para o [Output](output-history.md) da TUI,
marcadas `[MCP]`. Instruções SQL recusadas pelas regras nunca chegam ao banco e não são
gravadas. Um script MongoDB só é recusado quando chega à operação, então é gravado, como
falha.

## Tenha em mente

No MongoDB, o `query` e o `execute` recebem um script no estilo do mongosh, em `script` ou
`sql`: os statements rodam em ordem, e o resultado é o do último, com o que o `print`
escreveu num array `log`. Cada chamada começa com um contexto JavaScript novo no database da
conexão, então uma variável ou um `use` não passa para a chamada seguinte. O `log` de uma
resposta guarda as primeiras linhas até 16 KiB, e depois uma linha dizendo que foi cortado
(num erro, a linha “Write operations completed before the error…” ainda pode vir depois
dela). Os documentos voltam em Extended JSON relaxado (`{"$oid": ...}`, `{"$date": ...}`),
com os campos na ordem do documento. O `describe_table` recebe o nome inteiro da coleção
(`a.b` é a coleção `a.b`, nunca a `b` de um database `a`); o database vai em `schema` ou
`database`. Para ver como o servidor roda uma consulta, o script pode terminar em
`cursor.explain()` (veja [EXPLAIN](explain.md#mongodb)). Um `SELECT` também roda, traduzido
para o JavaScript do shell (veja [SQL no MongoDB](mongodb-sql.md)).

As permissões impedem o agente de escrever onde você não deixou, e a senha guardada no
keyring ou na configuração do cliente fica fora da conversa do agente. Mas um agente que
também tem um shell consegue ler os seus arquivos e o seu ambiente. Para um isolamento de
verdade, dê às conexões do agente um usuário de banco só com os direitos de que ele
precisa, como `SELECT`.
