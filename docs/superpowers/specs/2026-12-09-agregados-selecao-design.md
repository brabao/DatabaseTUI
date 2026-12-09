# Agregados da seleção na grade de resultados — design

Status: aprovado (2026-12-09). O usuário escolheu a abordagem e delegou o resto
("Siga com seus processos, sem me perguntar").

## Intenção

Ao selecionar células da grade (arrastando, `Shift`+setas, `Ctrl+A` ou clicando no
cabeçalho de uma coluna), o rodapé mostra na hora a soma, a média, o mínimo, o máximo e
a contagem dos valores. Serve para conferir totais e valores sem escrever um `SUM()`.

## Metas, não-metas, anti-metas

- Meta: soma exata de `DECIMAL`/`NUMERIC` (centavos certos), instantânea.
- Meta: selecionar uma coluna inteira com um clique no cabeçalho (e `Shift`+clique para
  um intervalo de colunas), e pelo teclado.
- Não-meta: buscar linhas ainda não carregadas, ou rodar `SUM()` no banco.
- Anti-meta: travar a interface numa seleção grande; mostrar uma soma parcial como se
  fosse o total.

## Abordagens

1. **Agregar só as linhas carregadas e marcar como parcial** — escolhida pelo usuário.
   Instantâneo; rolar até o fim completa o resultado.
2. Buscar todas as linhas antes de somar — exato, mas lento e pesado em memória em
   tabelas grandes.
3. Rodar `SUM/AVG/MIN/MAX` no banco sobre a consulta — exato e leve, mas executa SQL
   reescrito, o que o usuário já recusou em outros recursos.

## Design

- **Onde**: lado esquerdo da barra de status, depois do resumo do resultado
  (`✓ 500+ linhas · 14 ms   Soma 1234.50 · Média 123.45 · Mín 1 · Máx 999 · Qtd 10`).
  Só com o painel Result visível, a aba ativa sendo uma grade, e a seleção cobrindo mais
  de uma célula. Rótulos em cor apagada, valores em cor de texto.
- **O que conta**: `Int`, `Float` e `Decimal` são números; `NULL` é ignorado; os demais
  valores (texto, datas…) entram só na contagem. Sem nenhum número, só `Qtd N`.
  `Decimal` que não seja número (`NaN`, `Infinity`) e `Float` não finito não contam como
  número.
- **Exatidão**: inteiros e decimais somam em decimal exato (`i128` com escala). Se
  aparecer algum `Float`, a conta é feita em `f64`. Se o decimal exato estourar `i128`
  (ou a escala passar de 30), a conta cai para `f64` e a soma e a média ganham `≈`.
- **Média**: soma ÷ quantidade de números, com até 4 casas além da escala dos dados,
  arredondada (meio para longe do zero), sem zeros finais além da escala dos dados.
- **Formato**: o mesmo da grade (ponto decimal, sem separador de milhar), para bater com
  o que se vê nas células. `f64`: até 10 casas, sem zeros finais.
- **Parcial**: quando o resultado ainda tem linhas no banco e a seleção chega à última
  linha carregada, o texto termina com `· parcial: só linhas carregadas`.
- **Coluna inteira**: clique no cabeçalho seleciona a coluna em todas as linhas
  carregadas (cursor na primeira linha, âncora na última); `Shift`+clique estende às
  colunas entre a atual e a clicada. Nova ação `select_column` (`Ctrl+Space`) faz o mesmo
  com as colunas da seleção atual.
- **Desempenho**: o cálculo fica em cache na aba de resultado, chaveado pela seleção e
  pelo número de linhas e colunas carregadas; só refaz quando isso muda. Medido: 1 milhão
  de células em ~27 ms (release), então não há limite de tamanho da seleção.
- **Enquanto pagina**: um resultado que espera a próxima página mantém o rodapé em
  "Executando… N s"; os agregados aparecem depois disso também.

## Decisões do Claude (não revisadas pelo usuário)

- Formato sem separador de milhar; `Ctrl+Space` como tecla; sem limite de tamanho; rótulos `Soma/Média/Mín/Máx/Qtd` (`Sum/Avg/Min/Max/Count`); o aviso de parcial.
