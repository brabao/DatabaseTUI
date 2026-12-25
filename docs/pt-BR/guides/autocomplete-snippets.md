---
title: Autocomplete e snippets
description: Sugestões de autocomplete e snippets.
---

A lista de sugestões abre sozinha enquanto você digita e acompanha subconsultas, CTEs e aliases. Esta página cobre o que ela sugere, como abrir e fechar, os snippets (embutidos e os seus), como os metadados são carregados e os ajustes.

![Sugestões de autocompletar durante a digitação](../../media/autocomplete.gif)

A lista de sugestões aparece sozinha enquanto você digita, abaixo do cursor, e funciona
igual nos teclados padrão e vim (no modo inserção). Cada linha mostra uma letra do tipo
(`k` palavra-chave, `f` função, `s` schema, `t` tabela, `v` view, `c` coluna, `a` alias,
`j` cláusula JOIN, `+` snippet), o nome com as letras encontradas em destaque e, à
direita, o detalhe (tipo e tabela de uma coluna, schema de uma tabela, argumentos de uma
função). O rodapé mostra a posição (`1/3`) e, quando há o que dizer, o estado dos
metadados (`carregando…`, `metadados: Ctrl+Space para conectar`, `metadados: erro`).
Aparecem no máximo 10 linhas por vez, e 200 são mantidas.

## O que sugere

O analisador lê o statement em volta do cursor token a token, então
acompanha subconsultas, CTEs e aliases e continua funcionando com o statement incompleto:

- depois de `FROM`, `JOIN`, `UPDATE`, `INSERT INTO` e semelhantes: schemas e tabelas
  (views incluídas; as partições de uma tabela particionada do PostgreSQL ficam de
  fora);
- depois de `JOIN`: primeiro a cláusula inteira montada com as chaves estrangeiras entre
  as tabelas que já estão na consulta (`customers c ON c.id = o.customer_id`), depois as
  tabelas;
- depois de `alias.` ou `tabela.`: as colunas da tabela, com o tipo;
- depois de `schema.`: as tabelas do schema (ele carrega quando você digita o ponto);
- em `SELECT`, `WHERE`, `ON`, `GROUP BY` e afins: as colunas das tabelas da consulta,
  aliases, funções e palavras-chave;
- no início de um statement: snippets e palavras-chave.

A ordem é: cláusulas `JOIN` por chave estrangeira, aliases e colunas das tabelas da
consulta, tabelas do search path, snippets, funções, palavras-chave e, por último,
colunas de outras tabelas. Essas colunas só aparecem a partir de 2 caracteres digitados
(1 depois de `Ctrl+Space`) e casam no início de uma palavra. A busca é aproximada,
ignora maiúsculas e acentos e trata as corcovas do camelCase como início de palavra. Uma
coluna que existe em várias tabelas da consulta é inserida como `alias.coluna`. Um nome
que precisa de aspas (maiúsculas e minúsculas misturadas, espaço, palavra reservada) é
citado conforme o dialeto (`"…"` no PostgreSQL e no SQLite, crases no MySQL e no
MariaDB), e digitar `"Ped` completa `"Pedido"`. `keyword_case` (abaixo) define a caixa
das palavras-chave.

### MongoDB

Numa conexão MongoDB a lista segue o shell: depois de `db.`, as coleções do banco da aba e os
métodos de banco; depois de uma coleção, os métodos dela; depois de `find(...)`,
`aggregate(...)` e dos métodos de cursor que encadeiam (`sort`, `limit`, ...), os métodos do
cursor; depois de `use `, os bancos; no começo de um statement, `db`, `use`, `show` e as
funções do shell (`ObjectId`, `ISODate`, `print`, ...). Uma coleção cujo nome não é um nome
simples de JavaScript (`itens-pedido`, ou um nome de método, como `stats`) é escrita como
`db.getCollection("itens-pedido")`. O MongoDB ainda não tem snippets, nem num `SELECT`.

Num [`SELECT`](mongodb-sql.md) a lista é a do SQL, com o que é traduzido ali: as palavras, as
funções, as coleções e os campos delas. Ela não sugere a cláusula `JOIN … ON`, porque uma coleção
não tem chaves estrangeiras.

Dentro dos argumentos a lista traz os campos da coleção, com os tipos, e os operadores `$` que
cabem onde está o cursor: em filtros, atualizações, estágios de pipeline, acumuladores e
expressões.

```js
db.orders.find({status: "paid", "customer.city": {$in: ["Recife", "Natal"]}})
db.orders.aggregate([{$match: {status: "paid"}}, {$group: {_id: "$customer.id", n: {$sum: 1}}}])
```

- Uma letra, `$` ou aspas abrem a lista; `{` e `,` não, e `Ctrl+Space` sempre abre. Um nome com
  ponto, como `customer.city`, entra com as aspas.
- Depois de um estágio que monta documentos novos (`$group`, `$count`, `$replaceRoot`…), só os
  campos nomeados desse estágio em diante são sugeridos.
- Os campos vêm de uma amostra dos documentos da coleção (`sample_size` em
  [`[mongodb]`](../reference/config.md#mongodb)), então um campo que poucos documentos têm pode
  faltar. Cada coleção é amostrada na primeira vez que os campos dela são necessários, e a
  árvore de Bancos usa a mesma amostra. Os operadores aparecem mesmo quando os campos não podem
  ser lidos.
- Depois de um `createCollection`, um `drop` ou outra mudança de estrutura, ou de recarregar (`R`
  no painel Bancos, ou "Recarregar metadados"), os campos são lidos de novo quando forem
  necessários.
- Se a amostra falha, o rodapé diz `metadados: erro` e a Saída traz o motivo. `Ctrl+Space`
  tenta de novo. Digitar só tenta quando a conexão tinha caído e voltou.
- Estágios que só o Atlas (`$search`, `$vectorSearch`…) ou um cluster shardado
  (`$shardedDataDistribution`) tem não são sugeridos. Digitados à mão, rodam num servidor que os
  tenha.

## Abrir e fechar

A lista abre sozinha 60 ms depois da última tecla quando há algo a
oferecer, ou quando o schema que você digitou carrega (`auto_open_delay_ms`;
`auto_open = false` desliga). Colar, desfazer e mover o cursor nunca a abrem.
`Ctrl+Space` (`Ctrl+@` é a mesma tecla em muitos terminais) abre na hora e mostra
`nenhuma sugestão` por um instante quando nada serve (enquanto os metadados carregam ela
fica, com `carregando…`). As teclas estão na
tabela de [Autocomplete](../reference/shortcuts.md#autocomplete-editor-nos-dois-teclados-no-vim-no-modo-inserção). `Enter` ou `Ctrl+Y` substituem o que
você digitou do nome; `Tab` substitui também o resto da palavra sob o cursor. `Esc` ou
`Ctrl+E` só fecham a lista (no vim você continua no modo inserção; o próximo `Esc` sai
dele). Digitar um caractere que não faz parte de um nome fecha a lista e o digita. Com o
teclado vim, aceitar um item faz parte do insert: `.` repete o texto inserido e `u`
desfaz o insert inteiro.

## Snippets

Um snippet é uma abreviação que expande para SQL com campos a preencher.
Escolha um na lista (`Tab` ou `Enter`) ou digite o prefixo e aperte `Tab` com a lista
fechada. Isso só vale onde snippets são oferecidos,
no início de um statement e em posições de palavra-chave, nunca dentro do nome de uma
coluna ou tabela, onde `Tab` continua indentando. Depois da expansão o primeiro campo
fica selecionado: digite para substituí-lo, `Tab` vai ao próximo campo, `Shift+Tab` ao
anterior, e o último `Tab` (ou `Esc`) encerra a sessão com o cursor em `$0`. Um campo que
aparece duas vezes (`$1` usado em dois lugares) é um espelho: copia o que você digita no
primeiro. Com o teclado vim, `u` e `.` tratam o snippet inteiro, com o que foi digitado
nele, como uma edição só. Os snippets embutidos:

![Expandindo um snippet](../../media/snippets.gif)

| Prefixo | Expande para |
|---|---|
| `sel` | `SELECT * FROM tabela` |
| `selw` | `SELECT … FROM tabela WHERE condição` |
| `selc` | `SELECT count(*) FROM tabela` |
| `cnt` | `SELECT count(*) FROM tabela WHERE condição` |
| `ins` | `INSERT INTO tabela (colunas) VALUES (valores)` |
| `upd` | `UPDATE tabela SET coluna = valor WHERE condição` |
| `del` | `DELETE FROM tabela WHERE condição` |
| `cte` | `WITH nome AS (…) SELECT … FROM nome` |
| `join` | `JOIN tabela t ON t.id = outra` |
| `ljoin` | `LEFT JOIN tabela t ON t.id = outra` |
| `grp` | `SELECT coluna, count(*) FROM tabela GROUP BY coluna` |
| `ord` | `ORDER BY coluna DESC` |
| `case` | `CASE WHEN … THEN … ELSE … END` |

### Os seus snippets

Os seus snippets ficam em `snippets.toml` na pasta de configuração, ao lado do
`config.toml` (`~/.config/databasetui/snippets.toml`):

```toml
[[snippet]]
prefix = "selw"                  # o que você digita antes do Tab
description = "SELECT … WHERE"   # opcional, aparece na lista
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
dialects = ["postgres", "mysql"] # opcional: postgres, mysql, sqlite (o mariadb usa mysql)
```

Num corpo, `$N`, `${N}` e `${N:padrão}` são campos (o padrão pode conter outros campos),
`$0` é onde o cursor termina (o fim do snippet quando falta), `\$`, `\}` e `\\` são
escapes, e um tab no corpo vira a indentação da aba. Numa string TOML `"""` a barra
invertida precisa ser dobrada (`\\$`; uma string `'''` a mantém como está). As linhas
depois da primeira mantêm a indentação da linha onde o snippet expande. Um snippet com o
mesmo prefixo de um embutido o substitui, só nos dialetos que ele lista (em todos, sem
`dialects`). O arquivo é lido quando o databasetui abre e por "Recarregar snippets" na paleta
de comandos. Um erro de sintaxe ou de TOML ignora o arquivo inteiro, mantém os
embutidos e escreve um aviso com a linha na Saída (`f` mostra entre "todas" as
entradas). As descrições dos embutidos são traduzidas quando o databasetui abre; o idioma não
muda enquanto ele roda.

## Metadados

As sugestões vêm do mesmo cache do painel Bancos, carregado em segundo
plano numa conexão própria, então digitar nunca espera pela rede. O que vale saber:

- O carregamento para o autocomplete nunca pergunta nada. Ele só usa um túnel SSH que já
  esteja aberto, e quando uma conexão precisa de uma senha que não está no keyring (ou
  ainda não foi digitada) o rodapé da lista diz `metadados: Ctrl+Space para conectar`.
  Ler o keyring ao abrir o app faz parte de um carregamento silencioso, então um keyring
  bloqueado pode mostrar o pedido de desbloqueio do seu sistema.
- `Ctrl+Space` e "Recarregar metadados" na paleta de comandos são explícitos: podem
  pedir a senha, a passphrase ou a chave do host, e uma falha de conexão é escrita uma
  vez na Saída como aviso.
- "Recarregar metadados" é uma só ação da paleta. Pelo editor, recarrega os metadados da
  aba ativa sem mexer na árvore; pelo painel Bancos (`R` também), recarrega o nó
  selecionado.
- Depois que um DDL tem sucesso os metadados recarregam sozinhos: na hora no MySQL, no
  MariaDB e no MongoDB (o DDL é salvo na hora lá) e, no modo de transação manual, depois do
  Commit, inclusive um `COMMIT` ou `END` digitado.
- No PostgreSQL e no SQLite os schemas pesquisados são o `search_path` do servidor (SQLite:
  `main` e os bancos anexados). No MySQL, no MariaDB e no MongoDB é a database da aba (o
  rótulo `[conexão/database]`), ou a database padrão da conexão antes de a aba escolher ou
  usar uma; sem nenhuma das duas, as databases são sugeridas (no MongoDB, a database é
  `test`, como no mongosh).
- Uma conexão usada só pelo autocomplete é fechada quando nenhuma aba aberta a usa.

## Configuração

No `config.toml`:

```toml
[completion]
auto_open = true            # abre sozinha enquanto digita
auto_open_delay_ms = 60     # de 0 a 1000
keyword_case = "preserve"   # "preserve" (como digitado), "upper" ou "lower"
```
