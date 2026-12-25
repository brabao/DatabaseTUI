---
title: Editor
description: "O editor SQL: abas, execução de statements, parâmetros na query, buscar e substituir, paleta de comandos."
---

O editor guarda seus arquivos SQL e consoles como abas. Esta página cobre abas e consoles, parâmetros na query, como cada execução é marcada ao lado dos números de linha, buscar e substituir, a paleta de comandos, como a sessão e os rascunhos são salvos e de onde vêm os ajustes de indentação.

![Editando SQL em abas](../../media/editor.gif)

## Abas e consoles

Cada arquivo aberto e cada console é uma aba do editor. `Ctrl+T` abre um novo console, `Ctrl+W` fecha a aba (uma aba com alterações não salvas pergunta antes), `Ctrl+PgDn` e `Ctrl+PgUp` trocam de aba e `Ctrl+S` salva; num console sem arquivo o `Ctrl+S` abre "Salvar como". Cada aba tem a própria conexão, escolhida com `F6`; um arquivo lembra a que você escolheu para ele. Todas as teclas estão em [Atalhos](../reference/shortcuts.md#globais).

## Parâmetros na query

Código copiado para o editor costuma trazer marcadores: `${userId}` de uma template string do
TypeScript, `:id` do TypeORM ou do Knex, `$1` do node-postgres, `?` do mysql2, `#{id}` do
MyBatis. O editor os colore, e executar um statement que tenha algum (`F5` e as teclas de
EXPLAIN) abre antes o diálogo **Parâmetros**, com um campo por parâmetro. `Enter` executa com
os valores no lugar; o texto no editor continua como você colou.

```sql
select * from orders where status = ${status} order by ${column}
```

O valor entra na query exatamente como digitado: digite `'pago'` com as aspas para uma
string, `criado_em` para uma coluna, `1, 2, 3` para uma lista. Um parâmetro que aparece mais
de uma vez, num statement ou em vários da seleção, é pedido uma vez só; cada `?` sozinho é um
campo próprio (`? #1`, `? #2`). O diálogo oferece os últimos valores digitados (guardados só
enquanto o app está aberto). `Tab`, `Shift+Tab`, `↑` e `↓` trocam de campo, `Ctrl+U` limpa um
campo e `Esc` não executa nada.

| Formato | Onde | Não é parâmetro |
|---|---|---|
| `${expr}` | em qualquer lugar, também dentro de aspas (`'%${q}%'`) | em comentários e em corpos entre dólares |
| `#{nome}` | todos os bancos, menos MySQL e MariaDB | MySQL e MariaDB, onde `#` começa um comentário |
| `:nome`, `:...nome` | todos os bancos | logo depois de um nome, um dígito, `)`, `]`, aspas ou `:` (`x::int`, `a[1:2]`), ou antes de `=` (`:=`) |
| `$1`, `$2` | todos os bancos | dentro de strings e de corpos de função |
| `?`, `?1` | todos os bancos, menos PostgreSQL | PostgreSQL, onde `?` é um operador de JSON |

`[parameters]` no `config.toml` escolhe os formatos, para todos os bancos ou por banco (veja
[Configuração](../reference/config.md#parameters)). O histórico registra o statement que
rodou, com os valores, então o "ir para o erro" da Saída não o encontra no editor; a linha e a
coluna de um erro na barra de status apontam para o texto como foi escrito.

## Executar parte do statement

Com o cursor dentro de uma subquery ou do corpo de um CTE, `F5` (e as teclas de EXPLAIN)
pergunta o que executar: a parte mais interna em volta do cursor, cada uma
das que a envolvem e, por último, o statement inteiro. A parte em foco fica destacada no
editor; `↑`/`↓` (ou `k`/`j`) escolhem, `Enter` executa e `Esc` não executa nada. Com uma
seleção, ou com o cursor fora de qualquer subquery ou CTE, nada muda: executa a seleção ou o statement.

```sql
with ativos as (select id from clientes where ativo),
     pedidos as (select * from pedidos where cliente_id in (select id from ativos))
select count(*) from pedidos
```

Com o cursor em `select id from ativos`, a lista oferece essa subquery, o corpo de
`pedidos` e o statement inteiro. Uma parte é um `( … )` que começa com `SELECT`, `WITH` ou
`VALUES`, ou o corpo de um CTE (com o cursor também no nome dele); `IN (1, 2)` e chamadas
de função não contam. O cursor conta como dentro de cima do `(` até em cima do `)`; logo
depois do `)` está fora, e em cima do último `)` do statement também, então uma query digitada
até o último `)` executa inteira (também no modo vim).

A parte executa exatamente como está escrita. Um CTE que usa outro, como `pedidos` acima,
ou uma subquery que usa colunas da query de fora, dá erro no banco: o app não completa nem
reescreve o texto. Parâmetros dentro da parte são pedidos como sempre, e as confirmações de
produção e de ANALYZE valem para a parte. `[execution]` no `config.toml` escolhe o
comportamento (veja [Configuração](../reference/config.md#execution)): `"ask"` pergunta,
`"smallest"` executa sempre a parte mais interna e `"largest"` executa sempre o statement
inteiro, o que desliga o recurso.

## Marcas de execução ao lado dos números de linha

Depois de uma execução, cada statement executado ganha uma marca ao lado do número da sua linha:
`✓` quando deu certo, `✗` quando o banco devolveu um erro, `⊘` quando foi cancelado e um
spinner enquanto ainda está executando. Uma seleção com vários statements marca cada um, então
um `UPDATE` ou `DELETE` que não devolve linhas mostra como foi sem precisar abrir o Output.
Quando dois statements começam na mesma linha, a linha mostra o pior dos dois.

As marcas mostram só a última execução da aba: uma nova execução as substitui. Elas ficam
enquanto você move o cursor, seleciona ou rola o texto, e somem assim que o texto muda
(digitar, apagar, colar, desfazer). Elas não são salvas com a aba.

## Buscar e substituir

`Ctrl+F` abre a barra de busca na base do editor (uma seleção de uma linha vira o termo);
`Ctrl+H` mostra também a substituição. `Enter`/`↓` próxima ocorrência, `↑` anterior, `Tab`
alterna para a substituição (`Enter` ali substitui a ocorrência atual), `Alt+A` substitui
tudo (um único passo de undo), `Alt+C` / `Alt+W` / `Alt+R` alternam maiúsculas, palavra
inteira e regex (com regex ligado, `$1` e `${nome}` na substituição expandem grupos), `Esc`
fecha. Com a barra aberta, `Ctrl+C` / `Ctrl+X` / `Ctrl+V` copiam, recortam e colam no campo
ativo e `Delete` não faz nada, para nunca editarem o SQL atrás da barra. No máximo 10.000
ocorrências são destacadas.

![Buscar e substituir no editor](../../media/find-replace.gif)

## Paleta de comandos

`Ctrl+P` abre uma lista com busca aproximada das ações; `Enter` executa a escolhida. Algumas
dependem da conexão da aba: "Mostrar o JavaScript gerado" só está lá no
[MongoDB](mongodb-sql.md#ver-o-javascript-de-um-select). Digitar `exp` acha "Exportar…", por
exemplo. Com a [lista do autocomplete](autocomplete-snippets.md) aberta, `Ctrl+P` anda nela, e
no modo inserção do vim ele abre a lista: aperte `Esc` antes para chegar à paleta. "Recarregar
metadados" e "Recarregar snippets" também estão na paleta.

![Usando a paleta de comandos](../../media/palette.gif)

## Sessão e rascunhos

O databasetui grava `session.toml` a cada 5 segundos quando algo mudou e ao sair: abas abertas
(arquivos pelo caminho no workspace, consoles com o texto), a conexão de cada aba,
cursores, a aba ativa e os painéis visíveis. Ao reabrir, tudo volta; um arquivo que sumiu
é descartado com um aviso. Como os consoles são salvos com a sessão, sair só pede
confirmação quando uma aba de arquivo tem alterações não salvas. Um `session.toml`
corrompido é renomeado para `session.toml.bak` e o databasetui abre com um console vazio e um
aviso.

![Restaurando a sessão e os rascunhos](../../media/session.gif)

A cada 5 segundos, cada aba suja cujo texto mudou também é gravada em
`drafts/<chave da aba>.sql`. Salvar ou fechar a aba apaga o rascunho, e sair normalmente
também. Depois de uma queda, um rascunho substitui o texto da aba restaurada com a mesma
chave (um passo de undo; a aba continua suja); um rascunho sem aba abre como console. Uma
mensagem na barra de status avisa quando isso acontece.

Só um databasetui por vez salva a sessão e os rascunhos de uma pasta de dados (ele trava o
`instance.lock` dela). Outro databasetui aberto sobre a mesma pasta avisa que a sessão e os
rascunhos dele não serão salvos: abre com um console vazio, nunca mexe nos arquivos do
primeiro e pede confirmação ao sair com consoles não salvos.

Um arquivo lembra a conexão escolhida para ele (`file-connections.toml`, indexado pelo
caminho no workspace); renomear ou apagar no painel Arquivos atualiza esse índice.

## Indentação e .editorconfig

Para arquivos do workspace valem os `.editorconfig` dentro da pasta do workspace; consoles e arquivos sem regras usam o `[editor]` do `config.toml`. Salvar aplica os ajustes como um único passo de undo. As chaves estão em [`.editorconfig`](../reference/config.md#editorconfig) e [`[editor]`](../reference/config.md#editor).
