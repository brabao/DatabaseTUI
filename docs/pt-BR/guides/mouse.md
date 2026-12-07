---
title: Mouse
description: O que o mouse faz nos painéis e no editor.
---

Cliques, cliques duplos, arrastos e a roda funcionam nos painéis, nas abas, nas divisórias, nos diálogos e no editor. Esta página os lista por lugar, para os dois teclados, e diz como deixar a seleção de texto com o terminal.

![Usando o mouse](../../media/mouse.gif)

## Nos painéis, abas e diálogos

Com `mouse = true` (o padrão) o mouse funciona nos painéis, nas abas, nas divisórias e nos
diálogos. Um clique é apertar e soltar no mesmo lugar; um duplo clique são dois cliques em
até 400 ms na mesma célula; a roda anda 3 linhas.

| Onde | Clique | Duplo clique | Arrastar | Roda |
|---|---|---|---|---|
| Qualquer painel | foca e age como abaixo | | | rola o painel sob o ponteiro, sem mudar o foco |
| Abas do editor | ativa (o botão do meio fecha, com as confirmações de sempre) | | | troca de aba |
| `‹` / `›` da barra de abas | ativa a aba escondida vizinha | | | |
| Títulos `Result` / `Saída` e abas de resultado | troca de aba | | | |
| Arquivos / Bancos | seleciona; no `▸` / `▾` abre ou fecha | `Enter` (abre o arquivo, expande) | | rola |
| Grade de resultado | seleciona a célula; `Shift`+clique estende | abre o valor da célula | seleciona o intervalo | rola; `Shift`+roda ou roda horizontal anda nas colunas |
| Saída | seleciona a entrada | `Enter` (vai ao erro ou reabre) | | rola |
| Plano | seleciona o nó; no marcador recolhe ou expande | recolhe ou expande | | rola (árvore e texto bruto) |
| Divisórias entre painéis | | volta ao tamanho padrão | redimensiona | |
| Diálogos com lista (paleta, seletores, ajuda) | escolhe o item sem confirmar | confirma, como `Enter` | | rola a lista |
| Fora de um diálogo aberto | ignorado | ignorado | ignorado | ignorado |

Com um diálogo aberto, só o diálogo responde ao mouse.

## Botões

Com `mouse = true` os painéis também desenham pequenos botões nas bordas e na barra de
status. Um botão é um clique num rótulo como `[Executar F5]`; faz o que a sua tecla faz, e
o rótulo mostra a tecla que você definiu para ele. Desligue-os com `buttons = false` no
`config.toml`, ou só na sessão com "Mostrar/ocultar botões" na paleta de comandos. Quando o
painel é estreito, os botões menos importantes (como Salvar, Buscar e Substituir no editor)
somem primeiro, para que os outros mantenham rótulo e tecla; depois os rótulos encolhem por
etapas: só o rótulo, só o ícone; e só então os demais botões somem. Um botão que não pode
agir agora fica apagado e não responde a cliques; num painel vazio ele é omitido. Um duplo
clique num botão conta como um clique só. Na barra de status a mensagem vem primeiro:
enquanto há uma, os botões dali encolhem até o ícone se ela precisar do espaço.

O `[■ Parar]` do editor para o que roda na aba, inclusive a resposta da IA (com o foco
no editor, a tecla de cancelar, `F9`, deixa uma resposta da IA em andamento seguir).

| Onde | Botões |
|---|---|
| Editor, borda inferior | Executar, Parar, Explain, Explain Analyze, Formatar, Commit, Rollback, Salvar, Buscar, Substituir |
| Editor, cabeçalho | `[conexão/banco]` abre o seletor de conexão; a marca `TX` / `MANUAL` alterna o modo de transação; sem conexão, `[Escolher conexão]` |
| Barra de abas | `×` em cada aba a fecha (mesmas confirmações de `Ctrl+W`); `+` abre um novo console |
| Barra de busca | `[↑]` `[↓]`, `[Aa]` `[W]` `[.*]`, Substituir, Substituir tudo, `×` |
| Arquivos, borda inferior | `+` novo arquivo, `+/` nova pasta, `✎` renomear, `✗` excluir, `⌕` filtrar |
| Bancos, borda inferior | `+` nova conexão, `✎` editar, `✗` excluir, `↻` recarregar, `⌕` filtrar |
| Grade do resultado, borda inferior | `◂` `▸` (abas de resultado), Copiar, Copiar como, Exportar, Ver valor, Selecionar tudo, Buscar, `↑` `↓` durante a busca |
| Plano, borda inferior | Árvore/Texto, Detalhes, Expandir, Copiar plano |
| Result vazio | `[▶ Executar]` |
| Saída, borda inferior | Filtrar, Buscar, Ir ao erro, Abrir em console, Ver SQL, Copiar SQL |
| IA, borda inferior | Enviar, Parar, Nova conversa, modo, Commit e Rollback enquanto a transação do agente está aberta, Chave da API; na chamada selecionada: Expandir, Copiar SQL, Abrir em console; bloqueada: Escolher conexão ou Definir chave |
| Barra de status | `[Arquivos]` `[Bancos]` `[Result]` `[Saída]` `[IA]` mostram ou ocultam um painel (um oculto é mostrado e recebe o foco); `[Max]`; `[≡ Comandos]`, `[? Ajuda]` |
| Diálogos | a dica da borda inferior vira botões com as mesmas teclas; `×` no canto superior direito é `Esc` |
| Campos de formulário | um clique num campo do formulário de conexão o foca; em Exportar e Copiar como, `◀` / o valor / `▶` mudam o formato como `←` `→`, o valor do alcance alterna e `[x]` alterna os cabeçalhos |

Os campos de formulário clicáveis funcionam sempre que o mouse está ligado, mesmo com `buttons = false`.

## Mouse no editor

O mouse nunca muda o texto: ele move o cursor e seleciona. Um clique fecha a lista do
autocomplete; enquanto um snippet é preenchido, um clique fora do placeholder atual o encerra
(um clique dentro dele, não), assim como um giro da roda que tire o cursor dele. Sobre a
própria lista do autocomplete, um clique seleciona um item, um duplo clique o aceita (como o
`Enter`) e a roda move a seleção; o texto sob a lista nunca é tocado.

No esquema padrão:

| Ação | Efeito |
|---|---|
| Clique | põe o cursor no caractere sob o ponteiro (ou no fim da linha) e desfaz a seleção |
| `Shift`+clique | estende a seleção até ali |
| Arrastar | seleciona de onde o botão foi apertado até o ponteiro; acima ou abaixo do texto a vista rola uma linha por movimento |
| Duplo clique | seleciona a palavra (as mesmas palavras de `Ctrl+←` / `Ctrl+→`) |
| Triplo clique | seleciona a linha inteira |
| Roda | rola a vista; o cursor só se move quando sairia da tela |

No esquema vim o mouse funciona como no vim com `mouse=a`:

| Ação | Efeito |
|---|---|
| Clique no normal | move o cursor, nunca além do último caractere da linha |
| Clique no insert | move o cursor e continua no insert |
| Clique no visual | sai do visual e move o cursor |
| `Shift`+clique | estende a seleção até ali: no visual, move a ponta do cursor; fora dele, começa uma seleção visual por caractere a partir do cursor (a partir do insert, o insert termina como com `Esc`) |
| Arrastar | seleção visual por caractere a partir de onde o botão foi apertado (de qualquer modo; a partir do insert, o insert termina como com `Esc`) |
| Duplo clique | seleciona a palavra em visual (`viw`) |
| Triplo clique | seleciona a linha (`V`) |
| Roda | rola como no esquema padrão, sem mudar o modo |

Um clique é um movimento: o `.` nunca o repete e o `u` nunca o desfaz, e ele cancela uma
contagem ou um operador pendente (`3d`) como o `Esc`. No insert, ele encerra o texto digitado
até ali, como as setas fazem no vim: o `.` repete o que foi digitado depois do último clique, e
o `u` desfaz as duas partes uma de cada vez. Um giro da roda que mova o cursor no insert faz o
mesmo. O `gv` seleciona de novo a última seleção feita com o mouse.

## Selecionar texto com o terminal

O app pede ao terminal os cliques e os movimentos com um botão apertado; por isso o terminal
deixa de selecionar texto sozinho. Para selecionar texto com o terminal mesmo assim, segure
`Shift` ao arrastar (`Option` na maioria dos terminais do macOS). Dentro do tmux, os eventos do
mouse só chegam com `set -g mouse on`. Para deixar o mouse com o terminal de vez, use
`mouse = false` no `config.toml`.
