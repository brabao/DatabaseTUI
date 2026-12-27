---
title: Formatar SQL
description: Reorganizar o SQL sem mudar o que ele significa.
---

`Ctrl+Alt+L` ou `Alt+Shift+F` formata o arquivo ou as linhas selecionadas, mudando só espaços e a caixa das palavras-chave. Esta página cobre as teclas, o layout, o que é e o que não é formatado e os ajustes.

![Formatando SQL](../../media/format.gif)

## Teclas e alcance

`Ctrl+Alt+L` formata o arquivo inteiro, ou as linhas que uma seleção toca (a seleção é
estendida a linhas inteiras). `Alt+Shift+F` faz o mesmo: o `Ctrl+Alt+L` é o atalho de
bloqueio de tela de vários desktops Linux (KDE, Xfce, Cinnamon), que o capturam antes de o
terminal ver. Também está na paleta de comandos. No vim, `<Space>f` formata o arquivo ou a
seleção visual e `=` é um operador (`=ip`, `==`, `=G`, `=` no visual; veja [Modo vim](vim-mode.md)). A
formatação inteira é um único passo de undo e o cursor fica sobre o mesmo token. Linhas cuja
primeira começa dentro de uma string, nome entre aspas, comentário ou corpo `$$` não são
formatadas (a barra de status avisa): lido dali, o interior desse literal seria tomado por
SQL. Um trecho que termina dentro de um deles o mantém inteiro. Pedida de um painel (as
teclas são globais), a barra de status diz qual aba foi formatada: `formatado: console-1`.

Uma aba numa conexão [MongoDB](mongodb.md) fica como está, um `SELECT` nela também, e a barra
de status avisa.

## Layout

O layout é compacto: cada cláusula (`SELECT`, `FROM`, `JOIN`, `WHERE`, `GROUP BY`, …) começa
uma linha, o conteúdo fica nela quando cabe em `max_line_length` e, senão, uma lista quebra
um item por linha e uma condição quebra antes de cada `AND` / `OR`. Subqueries, chamadas de
função, `CASE` e `VALUES` seguem a mesma regra:

```sql
SELECT o.id, c.name, sum(i.total) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'
GROUP BY o.id, c.name
ORDER BY total DESC;
```

## O que muda e o que fica

O formatador só muda espaços e a caixa das palavras-chave; todo resultado é conferido contra
a entrada (os mesmos tokens, na mesma ordem) e um statement que não passa fica como estava.
Nomes (tabelas, aliases, colunas, funções, tipos) mantêm a caixa onde são nomes: no MySQL,
nomes de tabela e aliases podem diferenciar maiúsculas de minúsculas (no Linux), então o
formatador nunca muda a caixa de um nome. Uma tabela ou um alias com nome de palavra-chave
também a mantém (`FROM t1, nulls first`), assim como uma coluna com nome de palavra-chave
numa lista de colunas, num item sozinho do `SELECT` ou do `ORDER BY` e no alvo de um `SET`
(`SELECT key, next`, `CREATE TABLE t (key int)`); fora disso, um nome de coluna que também é
palavra-chave (`WHERE key = 1`) pode mudar de caixa, o que não muda seu sentido (nomes de
coluna sem aspas ignoram a caixa em todos os bancos suportados). Algumas palavras-chave são
frases cujas palavras o lexer em parte lê como nomes (`WITH TIME ZONE`, `AT TIME ZONE`,
`LOCK IN SHARE MODE`, `CURRENT ROW`, `NULLS FIRST`, `TRUE`): suas palavras mudam de caixa
juntas, e as mesmas palavras fora de uma dessas frases (`SELECT time, mode`) são nomes e
mantêm a caixa. Ele formata `SELECT`, `WITH`, `VALUES`, `TABLE`, `INSERT`, `REPLACE`,
`UPDATE`, `DELETE`, `CREATE VIEW`, `CREATE TABLE` e `CREATE INDEX`; qualquer outro statement
(`ALTER`, `CREATE FUNCTION`, o corpo de um `CREATE TRIGGER … BEGIN … END`, `DO`, `SET`,
`GRANT`, …) fica exatamente como estava, e a barra de status os conta (`formatado; 2
statements não suportados ficaram como estavam`).

## Ajustes

Os ajustes ficam no `config.toml` (veja [Configuração](../reference/config.md#format)): `keyword_case`
(`upper`, o padrão, `lower` ou `preserve`), `lines_between_statements` (de 0 a 2, padrão 1) e
`max_line_length` (de 40 a 1000, padrão 120). Num arquivo do workspace, o `.editorconfig`
vence: `indent_style`, `indent_size` e `tab_width` definem a indentação (um tab conta
`tab_width` colunas e um caractere largo conta dois) e `max_line_length` a largura (`off` é
sem limite: as cláusulas continuam em linhas próprias, mas as listas nunca quebram). Consoles
usam o `[editor]` e o `[format]` do `config.toml`.
