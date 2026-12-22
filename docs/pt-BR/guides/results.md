---
title: Resultados
description: Abas de resultado, copiar e exportar.
---

Todo statement que devolve linhas ganha a própria aba de resultado. Esta página cobre as abas de resultado, os totais da seleção, copiar e exportar, o clipboard, e filtrar as árvores e buscar na grade.

![Navegando pelos resultados](../../media/results.gif)

## Abas de resultado

Cada statement que devolve linhas ganha a sua aba de resultado, e um statement que falha
também (com o erro). Um statement sem linhas só mantém a aba (o resumo) se for o último e
nenhuma outra aba sobrar. Uma execução nova substitui todas as abas de resultado da aba de
editor; as abas de resultado não são salvas na sessão.

`t` no painel Result (ou o botão `¶` Texto na borda de cima) alterna uma aba de resultado
entre a grade e uma visão de texto: o que o statement imprimiu e depois cada linha carregada
como JSON indentado (documentos do MongoDB em Extended JSON relaxado). Um statement que
imprimiu algo e depois falhou já abre em texto, no final: o que ele imprimiu, seguido do
erro. Rolar além do fim carrega mais linhas, como na grade, e `y` copia o texto inteiro; `t`
de novo volta para a grade. Um statement do MongoDB que só imprime, ou cujo valor é a
resposta de uma escrita (`insertOne`, `updateMany`…), já abre em texto; o nome que o
`createIndex` devolve e o `true` do `drop` ficam na grade. As ações próprias da grade
(busca, seleção, Copiar como, Ver valor, os modos visuais do vim) só dizem qual tecla volta
para a grade, e mostrar o texto encerra um modo visual.

## Totais da seleção

Selecione várias células (arrastando, com `Shift`+clique ou `Shift` mais as setas,
`Ctrl+A`), ou uma coluna inteira clicando no cabeçalho (`Shift`+clique em outro cabeçalho
pega as colunas no meio; `Ctrl+Space` faz o mesmo pelo teclado; com o teclado vim,
também `v`, `V` e `Ctrl+v`, veja o [Modo vim](vim-mode.md#painéis)), e a barra de status
mostra, depois do resumo do resultado:

```
✓ 20 linhas · 3 ms   Soma 210 · Média 10.5 · Mín 1 · Máx 20 · Qtd 20
```

- Inteiros e valores `DECIMAL`/`NUMERIC` somam de forma exata, então dinheiro mantém os
  centavos; um valor de ponto flutuante faz as contas em ponto flutuante. Uma soma grande
  demais para ficar exata aparece com `≈`.
- `NULL` é ignorado, assim como texto, datas e outros valores que não são números: `Qtd`
  é quantos números entraram na conta. Sem nenhum número selecionado, aparece só `Qtd`,
  contando as células que não são `NULL`.
- Os números são escritos como a grade escreve: ponto antes das casas decimais, sem
  separador de milhar. A média guarda até quatro casas a mais que os dados.
- Só as linhas carregadas contam. Quando a seleção chega à última linha carregada e o
  resultado ainda tem linhas no banco, os totais terminam com
  `parcial: só linhas carregadas`; rolar até o fim carrega o resto.

## Copiar e exportar

- `y` / `Ctrl+C` copia a seleção: uma célula copia o valor completo (`NULL` vira o texto
  `NULL`); um intervalo copia no formato de cópia atual (TSV com cabeçalho, por padrão).
  `Y` abre "Copiar como…" para trocar o formato e o cabeçalho, e a escolha vale para as
  próximas cópias da execução.
- `Enter` numa célula abre um visualizador com o valor completo (`w` quebra linhas, `y`
  copia). Valores JSON aparecem reindentados, mas a cópia entrega o texto original.
- `e` exporta o resultado para um arquivo. Formatos: CSV, TSV, JSON, JSON Lines,
  Markdown, SQL INSERT, HTML e texto alinhado. Em CSV e TSV um `NULL` vira campo vazio, em
  JSON e JSON Lines vira `null`, em SQL vira `NULL`, e em Markdown, HTML e texto alinhado
  vira o texto `NULL`; bytes saem completos em hexadecimal (`0x…`).
- O caminho padrão é `~/{nome da aba sem extensão}.{extensão}`; trocar o formato troca a
  extensão até você editar o caminho. Um arquivo existente pede confirmação. A gravação usa
  um temporário oculto `.{nome}.part` na mesma pasta e o renomeia no fim; falha ou
  cancelamento o apagam.
- Quando o resultado não está completo (há mais páginas), "todas as linhas" executa a
  consulta da aba de novo numa conexão nova e grava todas as linhas em streaming. Por ser
  outra conexão, ela não vê o que a aba mudou e ainda não confirmou (modo manual ou
  transação aberta). Ela usa
  a conexão que produziu o resultado, mesmo que a aba tenha trocado de conexão depois; se
  essa conexão foi apagada, a exportação falha com um erro. Ela conecta com a mesma senha
  e o mesmo limite de tempo da aba: enquanto conecta, o diálogo mostra `Conectando…` e
  `Esc` cancela. `F9` cancela uma consulta em execução; sem execução, cancela a exportação
  em andamento.

![Exportando resultados](../../media/export.gif)

### Clipboard

Copiar sempre grava no clipboard interno do databasetui e envia uma sequência
OSC 52 ao terminal (funciona por SSH). Com um desktop local (macOS fora de SSH; Linux com
`DISPLAY` ou `WAYLAND_DISPLAY` e fora de SSH) também grava no clipboard do sistema.
Use `clipboard = "auto"` (padrão), `"osc52"` ou `"system"` no `config.toml`. O OSC 52 é
limitado a 1.000.000 bytes de base64; uma cópia maior não é enviada ao terminal e aparece
um aviso. No tmux, habilite com `set -g set-clipboard on`.

## Filtrar as árvores e buscar na grade

Valem nos dois teclados.

- `/` em Arquivos filtra o workspace inteiro (até 10.000 entradas; acima disso um aviso
  diz que o filtro foi limitado) e em Bancos os nós já carregados. Um nome casa quando
  contém o texto, sem diferenciar maiúsculas nem acentos; as pastas acima de uma
  ocorrência continuam visíveis. O título do painel mostra `/{texto}`. `Enter` encerra a
  digitação e mantém o filtro (outro `Enter` abre ou expande a seleção), `Esc` o apaga; a
  entrada selecionada continua selecionada (em Arquivos, com as pastas dela expandidas).
- `/` na grade de Resultado busca nas células carregadas do mesmo jeito; `Enter` vai à
  primeira ocorrência a partir do cursor, `n` / `N` à próxima / anterior (voltando ao
  início, com uma mensagem), e as células na tela que casam ficam destacadas. `Esc` apaga
  a busca.
- No teclado padrão, o primeiro `Esc` apaga um filtro ou busca aplicado e o seguinte
  volta ao editor; no vim, `Esc` nunca sai do painel.
