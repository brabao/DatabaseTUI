---
title: Modo vim
description: O teclado vim e o que ele suporta.
---

Um teclado vim opcional para o editor, mais navegação vim nos painéis. Esta página cobre como ligá-lo, os modos, comandos, busca, comandos `:`, visual de bloco e formatação; a tabela de teclas do vim está em [Atalhos](../reference/shortcuts.md#vim-teclado-vim).

![Editando no modo Vim](../../media/vim.gif)

Ative com `keymap = "vim"` no `config.toml` (o padrão é `"standard"`), ou só para a
execução atual com "Alternar teclado padrão/vim" na paleta de comandos (`Ctrl+P`; não há
atalho). A troca pela paleta não é gravada: o databasetui nunca escreve o `config.toml`.
Trocar de teclado põe todas as abas no modo normal (ou de volta no editor padrão), fecha
um insert em andamento como um passo de undo e descarta as seleções visuais. No modo
inserção `Ctrl+N` e `Ctrl+P` abrem e andam na lista do autocomplete, como no próprio vim,
então a paleta é `Esc` e depois `Ctrl+P` (no modo normal `Ctrl+P` a abre direto).

## Modos

Normal, inserção, visual, visual de linha e visual de bloco. O modo aparece à
esquerda da barra de status, seguido das teclas digitadas até então em notação vim
(`2d`, `g`, `<Space>`), e à direita da borda superior do editor. O cursor é um bloco no
normal e no visual, uma barra na inserção e nas linhas de entrada, e um sublinhado
enquanto um operador ou um char (`r`, `f`, `t`, …) está pendente; o teclado padrão e a
saída do app devolvem ao terminal o formato de cursor dele. No normal, `Esc` (ou
`Ctrl+C`) só cancela teclas pendentes.

Levar o foco para um painel, ou trocar de aba, encerra uma inserção na aba que você deixa
como o `Esc` encerra: um contador ou uma inserção em bloco é aplicado e o comando inteiro
é um passo de desfazer (que o `.` repete). Um modo visual continua, com a seleção, e
ainda está lá quando você volta; enquanto isso, rodar (`F5`) e o contexto do editor da IA
usam essa seleção. Um comando pendente ou a linha `:` são descartados. Abrir um diálogo
(a paleta, a ajuda, "Salvar como") mantém o modo, inserção incluída. Com um painel em
foco, a barra de status mostra o modo desse painel.

## Comandos

O que não está na lista é ignorado em silêncio no normal, como o vim sem
bipe.

- Movimentos: `h j k l w b e W B E 0 ^ $ gg G f F t T ; , % { }`, `Ctrl+d` / `Ctrl+u`
  (meia altura do editor; contador ignorado), `n N * #`, `/` e `?`; também as setas,
  `Home`, `End`, `PgUp` e `PgDn`. Contadores vão até 99999 (`3w`, `5j`, `12G`, `12gg`);
  dígitos além disso são ignorados.
- Operadores `d c y =` com movimento ou text object (`d2w`, `2dw`, `ci(`, `d/from<CR>`,
  `=ip`); `dd cc yy == D C x X s S Y J r ~ p P o O i a I A`; `u`, `Ctrl+r` e `.`; `gv`;
  `v V Ctrl+v`; `:`; `<Space>r`, `<Space>e`, `<Space>E` e `<Space>f`.
- Text objects: ``iw aw iW aW i" a" i' a' i` a` i( a( ib ab i) a) i[ a[ i] a] i{ a{ iB
  aB ip ap`` (contador em text object é ignorado). Os de aspas pegam o par na linha do
  cursor, ou o primeiro à frente nela; aspa dobrada dentro (`'it''s'`) é escape, como no
  SQL, e a barra invertida não é especial. Parênteses, colchetes e chaves atravessam
  linhas.
- Nos modos visuais: movimentos, text objects, `d x c s y p P r ~ u U J o O $ : =`,
  `<Space>r`, `<Space>e`, `<Space>E`, `<Space>f` e `F5`; `I` e `A` só no visual de bloco
  (onde `O` vai ao outro canto na mesma linha).
- Fora: macros, registradores nomeados, marcas além de `'<` e `'>`, `>` e `<`,
  `gu` / `gU`, modo de substituição (`R`), `Ctrl+a` / `Ctrl+x`, `H M L`, `zz`.

A inserção digita chars, `Enter` (mantendo a indentação), `Backspace`, `Delete` e `Tab`
(indenta conforme o `.editorconfig`); as setas, `Home`, `End`, `PgUp` e `PgDn` movem sem
sair dela (e o `.` as repete). `Esc` ou `Ctrl+C` volta ao normal com o cursor um char à
esquerda. Os acordes do insert do vim (`Ctrl+W`, `Ctrl+U`, `Ctrl+R`, `Ctrl+O`) não
existem. Colar pelo terminal digita o texto na inserção; no normal e no visual ele entra
no cursor como um `P` de chars (um passo de undo, continuando no normal).

## Atalhos globais vêm primeiro

Todo atalho da [tabela Globais](../reference/shortcuts.md#globais) funciona em qualquer modo
do vim, inclusive na inserção, e no meio de um comando pendente: `Ctrl+W` fecha a aba,
`Ctrl+H` abre o substituir, `Ctrl+F` a busca e `Ctrl+T` um console novo, como no teclado
padrão. O vim só usa acordes que a tabela deixa livres: `Ctrl+r`, `Ctrl+v`, `Ctrl+d`,
`Ctrl+u` e `Ctrl+c` (que é o `Esc`). A barra de busca (`Ctrl+F`, `Ctrl+H`) funciona como
sempre. A leader (`<Space>`) e as teclas depois dela podem ser trocadas no `[keys.vim]`
(veja [Remapear teclas](../customization/remapping-keys.md)). Por exemplo, com `,` de leader e `x` para o
EXPLAIN:

```toml
[keys.vim]
leader = ","
run = "r"        # ,r executa
explain = "x"    # ,x faz o EXPLAIN
explain_analyze = "X"
```

## Registrador e clipboard

Há um registrador só, o padrão. Todo yank, delete e change
grava nele e também copia o texto para o clipboard (OSC 52 e, quando existe, o clipboard
do sistema — como o vim com `clipboard=unnamedplus`; valem os limites de
[Copiar e exportar](results.md#copiar-e-exportar)). `p` / `P` leem o clipboard, então texto
copiado em outro lugar (uma célula da grade com `y`, outro programa) também cola: se for
o próprio texto do registrador, mantém o tipo dele (chars, linhas ou bloco); senão cola
como linhas se terminar em quebra de linha e como chars se não. Uma colagem cujo texto
chega do clipboard do sistema depois que o buffer mudou é descartada com uma mensagem.
Colar ou repetir um insert com mais de 10.000.000 chars é recusado (`Contador grande
demais`).

## Desfazer e repetir

Uma mudança é um passo de undo: o comando e o insert que ele
abriu, um `.`, um `:s`, um insert em bloco com as cópias. `u` põe o cursor no início da
mudança. `.` repete a última mudança; `{n}.` troca o contador dela (depois de `d3w`,
`2.` apaga duas palavras). Uma mudança feita no visual se repete numa região do mesmo
formato a partir do cursor. Movimentos, yanks, `u` / `Ctrl+r` e comandos `:` não são
repetidos.

## Busca

`/` (para frente) e `?` (para trás) recebem um padrão na
[sintaxe do crate `regex`](https://docs.rs/regex/latest/regex/#syntax), mais `\<` e `\>`
(limites de palavra, os dois viram `\b`) e `\c` / `\C` em qualquer ponto (sem / com
diferença de maiúsculas; `\c` ganha se aparecerem os dois). A busca diferencia
maiúsculas por padrão. `n` / `N` vão à próxima / anterior; depois do fim a busca volta
ao início com uma mensagem. Um padrão vazio (`/<CR>`) repete o último, e `/` e `?` também
funcionam depois de um operador (`d/from<CR>`). Enquanto você digita, as ocorrências do
que já foi digitado ficam destacadas (um padrão inválido não destaca nada e só dá erro
no `Enter`); depois do `Enter` elas continuam destacadas até o `:noh`, e uma busca nova
liga o destaque de novo. `*` / `#` buscam a palavra sob o cursor como palavra inteira,
diferenciando maiúsculas.

## Comandos `:`

A linha de comando ocupa a última linha do editor. Ela aceita chars,
`Backspace` (na linha vazia, fecha), `Ctrl+U` (limpa), `Enter` e `Esc`; não há
histórico. Os atalhos globais continuam funcionando com ela aberta.

- `:w` salva o arquivo; num console sem arquivo abre o "Salvar como", como o `Ctrl+S`.
  `:w!` é igual.
- `:w {arquivo}` (ou `:w! {arquivo}`) salva como `{arquivo}`, um caminho relativo à raiz
  do workspace que precisa ficar dentro dela. Como o "Salvar como", cria um arquivo novo
  (com `.sql` quando o nome não tem extensão) e nunca sobrescreve um existente; dar o
  nome do próprio arquivo da aba só salva.
- `:q` fecha a aba como o `Ctrl+W` (uma aba com alterações não salvas pergunta antes); na
  última aba, sai como o `Ctrl+Q`. `:q!` fecha a aba descartando as alterações sem
  perguntar e, na última aba, sai.
- `:wq` e `:x` salvam a aba se ela tem alterações e só a fecham se ficou limpa: num
  console sem arquivo abrem o "Salvar como" e mantêm a aba, e uma falha ao salvar também
  a mantém.
- `:e {arquivo}` abre um arquivo existente do workspace (ou vai à aba dele). Arquivo
  inexistente ou fora do workspace é erro e nada é criado; `:e` sem arquivo também é
  erro.
- `:{N}` vai à linha N (limitada ao texto), no primeiro char não branco.
- `:[intervalo]s/padrão/substituto/[flags]` substitui, linha a linha. O intervalo é `%`
  ou um ou dois endereços `a,b`, cada um `N`, `.`, `$`, `'<` ou `'>` com `+N` / `-N`
  opcionais; sem intervalo, a linha do cursor. Qualquer pontuação serve de delimitador,
  menos `\`, `"` e `|` (`:s#a#b#`). Flags: `g` (todas as ocorrências da linha), `i` / `I`
  (sem / com diferença de maiúsculas). O padrão usa a sintaxe da busca acima, e um padrão
  vazio é a última busca. No substituto, `&` e `\0` são a ocorrência, `\1`–`\9` os
  grupos, `\r` e `\n` uma quebra de linha, `\t` um tab, e `\&`, `\\` e a barra invertida
  antes do delimitador valem o próprio char. Tudo vira um passo de undo e a última busca
  (destacada), e a barra de status diz `{n} substituições em {lines} linhas`; sem
  ocorrência é erro.
- `:noh` (ou `:nohlsearch`) apaga o destaque da busca.

`:` no visual abre a linha já com `'<,'>`, e um contador antes do `:` vira intervalo
(`3:` abre `:.,.+2`). Os comandos também aceitam os nomes completos ou abreviados do vim
(`:write`, `:quit`, `:xit`, `:edit`, `:sub`, `:nohl`).

## Visual de bloco

`Ctrl+v` seleciona um retângulo. `I` insere antes do bloco em cada
linha que alcança a coluna esquerda dele (linhas mais curtas ficam como estão); `A`
acrescenta depois do bloco, completando com espaços as linhas curtas, e depois de `$`
acrescenta no fim de cada linha; `c` apaga o bloco e insere como o `I`. O texto digitado
aparece nas outras linhas quando você sai da inserção com `Esc`; se ele tiver quebra de
linha, só a primeira linha o recebe. `y` copia o bloco (as linhas unidas por quebras de
linha) e `p` / `P` colam um bloco copiado como bloco. As colunas são chars, como no resto
do editor: com tabs ou caracteres largos o bloco destacado pode parecer irregular, mas é
exatamente o que será editado.

Por exemplo, para transformar uma lista de valores em literais SQL:

```text
10       '10',
20   →   '20',
300      '300',
```

digite `gg<C-v>GI'<Esc>gv$A',<Esc>`: `gg` vai à primeira linha, `Ctrl+v` começa um
bloco, `G` o estica até a última linha, `I'<Esc>` põe `'` antes de cada linha, `gv`
seleciona o bloco de novo, `$` o estende até o fim de cada linha e `A',<Esc>` acrescenta
`',` em cada uma. Depois, `G$x` tira a última vírgula.

## Executar

`<Space>r`, `F5` e `Ctrl+Enter` executam o statement sob o cursor; no
visual executam o texto selecionado (no bloco, o texto que o `y` copiaria) e a seleção
continua. `<Space>e` e `<Space>E` fazem o EXPLAIN e o EXPLAIN ANALYZE do mesmo texto, como
`Ctrl+E` e `Alt+E`. O leader é o `Space`, sem tempo limite; o leader seguido de qualquer
tecla que não seja `r`, `e`, `E` ou `f` não faz nada.

## Formatar

`=` é um operador, como `d` e `y`, e sempre age em linhas inteiras: `=ip`
formata o parágrafo (que costuma ser o statement), `==` a linha do cursor (`3==`, três
linhas), `=G` até o fim e `=gg` até o começo; nos modos visuais `=` formata as linhas que
a seleção toca (no bloco, as linhas do bloco). O `.` repete e o `u` desfaz num passo só.
`<Space>f` formata o arquivo inteiro, ou as linhas selecionadas no visual, como o
`Ctrl+Alt+L`, e o `.` não o repete. O cursor fica sobre o mesmo token.

## Painéis

Em Arquivos, Bancos, Resultado e Saída o teclado vim acrescenta `h j k l`,
`gg`, `G`, `{n}G`, `{n}gg`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u` e contadores às setas
(veja a [tabela Navegação](../reference/shortcuts.md#navegação-arquivos-bancos-resultado-e-saída)): `h` / `l` recolhem e expandem nas árvores (`l` num arquivo o
abre) e andam entre colunas na grade. O contador pendente aparece na barra de status.
`Esc` num painel cancela um contador, filtro ou busca pendente e nunca tira o foco do
painel; saia dele com `F1`–`F4`, `Alt`+setas ou `Tab`.

A grade de resultado começa no normal, em que as teclas só movem. `v` seleciona um
intervalo de células, `V` linhas inteiras e `Ctrl+v` colunas inteiras (todas as linhas
carregadas, crescendo conforme chegam mais); a barra de status mostra VISUAL, VISUAL DE
LINHA ou VISUAL DE BLOCO. Num modo visual, todo movimento estende a seleção, `o` vai para
o outro canto, `y` copia e volta ao normal, e `Esc` ou a mesma tecla de novo saem dele.
Sair do painel mantém o modo visual e a seleção para quando você voltar.
Veja a [tabela Resultado](../reference/shortcuts.md#resultado-painel-em-foco).
