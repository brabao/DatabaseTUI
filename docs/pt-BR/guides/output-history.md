---
title: Saída e histórico
description: O painel Saída registra cada execução, com contagem de linhas, filtros e busca.
---

A Saída registra cada execução, inclusive consultas grandes cuja contagem final de linhas chega depois da primeira página. Esta página cobre como as entradas são atualizadas e como filtrá-las e buscá-las.

![Navegando pelo histórico de saída](../../media/output.gif)

A Saída registra um `SELECT` grande na primeira página como `500+ linhas` e atualiza a entrada quando a consulta termina: a contagem final depois de
carregar todas as páginas (role até o fim, por exemplo com `Ctrl+End`), o erro se uma
página posterior falhar, ou as linhas carregadas até então (ainda com `+`) quando você a
interrompe. A entrada mantém o tempo até a primeira página. `f` alterna o filtro entre
todas as entradas, a aba atual e a conexão da aba; o filtro por aba também encontra
execuções de sessões anteriores de uma aba restaurada. `/` filtra as entradas carregadas
por SQL, conexão ou erro, sem diferenciar maiúsculas nem acentos.
Execuções do agente de IA aparecem marcadas `[IA]`, as da
[linha de comando](cli.md), `[CLI]`, e as do [servidor MCP](mcp.md), `[MCP]`.
