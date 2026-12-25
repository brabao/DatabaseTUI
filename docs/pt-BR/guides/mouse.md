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
| Grade de resultado | seleciona a célula; `Shift`+clique estende; o cabeçalho de uma coluna seleciona a coluna inteira (`Shift`+clique: as colunas até ela) | abre o valor da célula | seleciona o intervalo | rola; `Shift`+roda ou roda horizontal anda nas colunas |
| Saída | seleciona a entrada | `Enter` (vai ao erro ou reabre) | | rola |
| Plano | seleciona o nó; no marcador recolhe ou expande | recolhe ou expande | | rola (árvore e texto bruto) |
| Divisórias entre painéis | | volta ao tamanho padrão | redimensiona | |
| Diálogos com lista (paleta, seletores, ajuda) | escolhe o item sem confirmar | confirma, como `Enter` | | rola a lista |
| Fora de um diálogo aberto | ignorado | ignorado | ignorado | ignorado |

Com um diálogo aberto, só o diálogo responde ao mouse.

## Botões

Com `mouse = true` os painéis também desenham pequenos botões de ícone nas bordas de cima e
à direita da barra de status; as bordas de baixo ficam limpas. Um botão faz o que a sua
tecla faz. Pare o ponteiro sobre um deles por 300 ms e aparece um tooltip com o ícone, o
nome, a tecla que você definiu para ele e uma linha sobre o que ele faz; o tooltip some
quando o ponteiro sai do botão, numa tecla, num clique, num giro da roda, num
redimensionamento ou quando um diálogo abre. Os tooltips de uma borda de cima abrem para
baixo; os da barra de status, para cima.

Desligue os botões com `buttons = false` no `config.toml`, ou só na sessão com
"Mostrar/ocultar botões" na paleta de comandos; os ícones das árvores e das abas continuam
(eles seguem `icons`, veja [Configuração](../reference/config.md)). Quando uma borda é
estreita demais, os botões menos importantes saem primeiro. Um botão que não pode agir
agora fica apagado e não responde ao clique (o tooltip ainda aparece, com o nome apagado);
num painel vazio ele sai. Um botão ligado, como o filtro do Output ou o modo Free da IA,
aparece cheio ou em negrito. Um clique duplo num botão conta como um clique.

O `■` do editor para o que está rodando na aba, a resposta da IA incluída (com o foco no
editor, a tecla de cancelar, `F9`, não mexe numa resposta da IA em andamento).

Os ícones abaixo são os de `icons = "emoji"` e `"none"`; com `"nerd"` os botões usam
glifos da Nerd Font.

| Onde | Botões |
|---|---|
| Editor, cabeçalho | o ícone do banco e `conexão/banco` abrem o seletor de conexão (`F6`); a marca `TX` / `MANUAL` troca o modo de transação; sem conexão, "Escolher conexão"; depois `▶` Executar, `■` Parar, `◇` Explain, `◆` Explain Analyze, `≡` Formatar, `✓` Commit, `↺` Rollback, `⌕` Buscar |
| Barra de abas | o `●` de uma aba não salva a salva; o `×` de cada aba a fecha (com as mesmas confirmações do `Ctrl+W`); o `+` abre um console novo |
| Barra de busca | `Aa` maiúsculas, `W` palavra inteira, `.*` regex, `↑` `↓` ocorrência anterior e próxima, `×` fecha; na linha de substituir, Substituir e Substituir tudo |
| Arquivos, borda de cima | `+` arquivo novo, `+/` pasta nova, `✎` renomear, `✗` excluir, `⌕` filtrar |
| Bancos, borda de cima | `+` conexão nova, `❯` console novo na conexão selecionada, `✎` editar, `✗` remover, `↻` recarregar, `⌕` filtrar |
| Grade do Result, borda de cima | `◂` `▸` (abas de resultado), `¶` grade/texto, `⧉` copiar, `⎘` copiar como, `⌕` buscar (`↑` `↓` durante a busca), `⊡` ver valor, `⬚` selecionar tudo, `⤓` exportar |
| Plano, borda de cima | `¶` árvore/texto, `⊡` detalhes, `⇕` expandir, `⧉` copiar plano |
| Result vazio | `▶` Executar |
| Output, borda de cima | `▽` filtro (`▼` quando ligado; o tooltip diz qual), `⌕` buscar, `↯` ir para o erro, `↗` abrir no console, `⊡` ver SQL, `⧉` copiar SQL |
| IA, borda de cima | `➤` enviar, `■` parar, `✚` conversa nova, `◐` modo, `✓` `↺` commit e rollback enquanto a transação do agente está aberta; na chamada selecionada, `⇕` expandir, `⧉` copiar SQL, `↗` abrir no console; `❖` modelo; `⚿` chave da API; com um bloqueio, só os botões que o resolvem (escolher conexão, ou definir a chave e escolher outro modelo) |
| Dock, à direita da borda de cima | `Result │ Output │ AI` trocam a aba; com o dock mais estreito que 70 colunas só aparece o nome da aba ativa, e um clique nele passa para a próxima (também com `buttons = false`) |
| Barra de status, à direita | `▤` Arquivos, `⛁` Bancos, `▦` Result, `▭` Output, `✦` IA mostram ou escondem um painel (um escondido aparece e ganha o foco; os visíveis ficam em destaque, os escondidos apagados); `⤢` maximizar; `≡` paleta de comandos; `?` ajuda |
| Diálogos | a dica da borda de baixo vira botões de texto com as mesmas teclas, como `[Salvar]`; o `×` no canto de cima à direita é o `Esc` |
| Campos de formulário | um clique num campo do formulário de conexão o foca; em Exportar e Copiar como, `◀` / o valor / `▶` trocam o formato como `←` `→`, o valor do escopo alterna, e o `[x]` liga ou desliga os cabeçalhos |

Os campos de formulário clicáveis funcionam sempre que o mouse está ligado, mesmo com
`buttons = false`.

## Barra de status

A esquerda da barra de status mostra o que importa agora, nesta ordem: o selo do modo vim
(com `keymap = "vim"`) e, depois, o primeiro destes: uma mensagem (some na próxima tecla), o
que a aba ativa está fazendo ("Executando… 3 s", ou a conexão sendo aberta), o resumo do
seu resultado (linhas e tempo, ou o erro), ou uma lista curta de teclas. Enquanto o agente
tem uma transação aberta na aba, vem em seguida "● transação aberta (N alterações)   F7
Commit   F8 Rollback". Quando não cabe, o texto é cortado com `…`; os botões da direita
ficam.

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
mouse só chegam com `set -g mouse on`. Os tooltips precisam que o terminal informe cada
movimento do ponteiro (modo 1003), que o app só pede enquanto os botões estão ligados; o
tmux e alguns terminais não repassam esses eventos, e neles os tooltips não aparecem, mas
os cliques funcionam como sempre. Para deixar o mouse com o terminal de vez, use
`mouse = false` no `config.toml`.
