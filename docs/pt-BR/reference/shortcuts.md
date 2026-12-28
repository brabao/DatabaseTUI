---
title: Atalhos de teclado
description: Todas as teclas padrão, por painel, com as teclas do vim e do autocomplete.
---

As tabelas abaixo reproduzem o que a ajuda (`F12`) mostra; um teste confere que elas
batem com a tabela de atalhos em `src/app/keys.rs`. Na ajuda, uma tecla de digitação que só
vale fora do editor (como o `?` de `F12 / ?`) leva um `*`. São as teclas padrão: qualquer uma
pode ser trocada no `config.toml` (veja [Remapear teclas](../customization/remapping-keys.md)).

## Globais

| Tecla | Ação |
|---|---|
| `F5 / Ctrl+Enter` | Executar |
| `Ctrl+E` | Explain |
| `Alt+E` | Explain analyze |
| `Ctrl+Alt+L / Alt+Shift+F` | Formatar SQL |
| `F9` | Cancelar execução |
| `F7` | Commit |
| `F8` | Rollback |
| `F6` | Escolher conexão |
| `Ctrl+T` | Novo console |
| `Ctrl+W` | Fechar aba |
| `Ctrl+PgDn` | Próxima aba |
| `Ctrl+PgUp` | Aba anterior |
| `Ctrl+S` | Salvar |
| `Ctrl+Q` | Sair |
| `Ctrl+P` | Paleta de comandos |
| `Ctrl+F` | Buscar |
| `Ctrl+H` | Substituir |
| `F12 / ?` | Ajuda (`?` só fora do editor) |
| `F1 / Alt+1` | Arquivos: mostrar, focar, ocultar |
| `F2 / Alt+2` | Bancos: mostrar, focar, ocultar |
| `F3 / Alt+3` | Resultado: mostrar, focar, ocultar |
| `F4 / Alt+4` | Saída: mostrar, focar, ocultar |
| `Alt+5` | IA: mostrar, focar, ocultar |
| `F11 / Alt+M` | Editor em tela cheia |
| `Tab / Shift+Tab` | Mudar foco (fora do editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Mover foco |
| `Alt+Shift+←` | Mover divisória para a esquerda |
| `Alt+Shift+→` | Mover divisória para a direita |
| `Alt+Shift+↑` | Mover divisória para cima |
| `Alt+Shift+↓` | Mover divisória para baixo |
| `Esc` | Voltar ao editor (fora do editor; só no teclado padrão) |

`F1`–`F4` (ou `Alt+1`–`Alt+5`) mostram e focam um painel oculto, focam um painel visível e
ocultam o painel quando ele já está em foco. Resultado, Saída e IA dividem o painel inferior.

**Redimensionar.** `Alt+Shift+←→↑↓` movem a divisória mais próxima (2 colunas ou 1 linha por
toque): `←`/`→` movem a borda da coluna esquerda; `↑`/`↓` movem a borda entre Arquivos e
Bancos quando um deles está em foco, e a borda acima do painel inferior quando o foco está no
editor ou embaixo. Os tamanhos são porcentagens do terminal, ficam na sessão e param nos
mínimos (a coluna esquerda a partir de 16 colunas, deixando 40 para o editor; Arquivos e
Bancos com 3 linhas cada). "Restaurar tamanhos dos painéis" na paleta volta aos padrões
(22% / 40% / 40%). Quando a barra de abas não comporta todas, `‹` e `›` marcam as abas
escondidas de cada lado.

`Ctrl+Alt+L` bloqueia a tela em vários desktops Linux (KDE, Xfce, Cinnamon); por isso
`Alt+Shift+F` também formata. A formatação vale para as linhas selecionadas ou para o
arquivo inteiro, só muda espaços e a caixa das palavras-chave, num único passo de undo
(veja [Configuração](config.md)).

## Arquivos (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Abrir arquivo / expandir pasta |
| `a` | Novo arquivo |
| `A` | Nova pasta |
| `r` | Renomear (só a caixa, `a.sql` para `A.sql`, funciona também em sistemas de arquivos sem distinção de caixa) |
| `d` | Excluir arquivo (ou pasta) |
| `/` | Filtrar árvore |

## Bancos (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Expandir / recolher nó |
| `a` | Nova conexão |
| `e` | Editar conexão |
| `d` | Excluir conexão |
| `n` | Novo console nesta conexão |
| `R` | Recarregar metadados |
| `/` | Filtrar árvore |

## Resultado (painel em foco)

| Tecla | Ação |
|---|---|
| `[` | Resultado anterior |
| `]` | Próximo resultado |
| `Enter` | Ver valor |
| `y / Ctrl+C` | Copiar seleção |
| `Y` | Copiar como… |
| `e` | Exportar… |
| `Ctrl+A` | Selecionar tudo |
| `Ctrl+Space` | Selecionar coluna inteira |
| `/` | Buscar na grade |
| `n` | Próxima ocorrência |
| `N` | Ocorrência anterior |
| `t` | Resultado: grade ou texto |

`Shift` com uma tecla de movimento estende a seleção para um intervalo; `Ctrl+A`
seleciona tudo o que já foi carregado, e `Ctrl+Space` as colunas inteiras da seleção. Com
várias células selecionadas, a barra de status mostra soma, média, mínimo, máximo e
quantidade (veja [Resultados](../guides/results.md#totais-da-seleção)).

`t` mostra o resultado como texto: o que o statement imprimiu e depois cada linha carregada
como JSON indentado (documentos do MongoDB em Extended JSON relaxado). As teclas de
movimento rolam o texto (`Home`/`End` e `←`/`→` para os lados), rolar além do fim carrega
mais linhas como na grade, e `y` copia o texto inteiro; `t` de novo volta para a grade. Um
statement que só imprime, ou que falha depois de imprimir algo, já abre em texto.

Com o teclado vim, a grade também tem modos visuais, mostrados na barra de status:

| Tecla | Ação |
|---|---|
| `v / V / Ctrl+v` | Selecionar células / linhas / colunas inteiras |
| `o` | Ir para o outro canto da seleção |
| `Esc` | Sair do modo visual |

Num modo visual, toda tecla de movimento estende a seleção (contagens também), um salto
da busca (`n` / `N`) também a estende, e `y` copia e volta ao modo normal. A mesma tecla de
novo sai do modo; outra tecla visual troca para ela. Sair do painel mantém o modo e a
seleção para quando você voltar.

## Plano (painel em foco, numa aba de resultado que mostra um plano)

| Tecla | Ação |
|---|---|
| `[` | Resultado anterior |
| `]` | Próximo resultado |
| `Enter` | Expandir / recolher nó do plano |
| `←` / `h` | Recolher nó / ir ao pai (bruto: rolar ←) |
| `→` / `l` | Expandir nó do plano (bruto: rolar →) |
| `v` | Detalhes do nó do plano |
| `r` | Plano: árvore / texto bruto |
| `y` | Copiar texto do plano |

A árvore, o texto bruto e a lista de nós andam com as teclas de navegação abaixo (`↑`
`↓`, `PgUp` `PgDn`, `Home` `End` e, com vim, `j` `k` `gg` `G`).

## Saída (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Ir para o erro (nas outras entradas: abrir SQL em novo console) |
| `o` | Abrir SQL em novo console |
| `f` | Filtro: todas / aba / conexão da aba |
| `/` | Pesquisar no histórico |
| `v` | Ver SQL completo |
| `y` | Copiar SQL |

## IA (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | IA: enviar a pergunta |
| `Ctrl+N` | IA: nova conversa |
| `Ctrl+L` | IA: alternar modo Leitura / Livre |
| `Space` | IA: expandir / recolher a chamada (chamada selecionada) |
| `y` | IA: copiar o SQL da chamada (chamada selecionada) |
| `o` | IA: abrir o SQL da chamada num console novo (chamada selecionada) |

A digitação vai para a linha de pergunta, embaixo da aba; por isso `Space`, `y` e `o`
digitam ali, assim como o texto colado, com as quebras de linha trocadas por espaços. Com a linha vazia, `↑` seleciona a última chamada que o agente fez e `↑`/`↓`
passam de uma chamada a outra; as teclas marcadas "chamada selecionada" agem sobre ela.
`Esc`, ou digitar um caractere, volta para a linha de pergunta. `PgUp`/`PgDn` rolam a
conversa. `F9` interrompe a resposta do agente; "IA: escolher o modelo" e "IA: configurar a chave de API" ficam na
paleta de comandos.

## Navegação (Arquivos, Bancos, Resultado e Saída)

| Tecla | Ação |
|---|---|
| `↑` / `k` | Para cima |
| `↓` / `j` | Para baixo |
| `←` / `h` | Esquerda / recolher / ir ao pai |
| `→` / `l` | Direita / expandir / abrir arquivo |
| `PgUp` / `Ctrl+u` | Página acima |
| `PgDn` / `Ctrl+d` | Página abaixo |
| `Home` / `0` | Primeiro item (grade: primeira coluna) |
| `End` / `$` | Último item (grade: última coluna) |
| `Ctrl+Home` / `gg` | Primeira linha (grade: primeira célula) |
| `Ctrl+End` / `G` | Última linha (grade: última célula carregada) |

Com o teclado vim, cada tecla aparece também com o equivalente vim (`^` também é `0`;
`Ctrl+u` / `Ctrl+d` andam meia página). Contadores funcionam (`5j`, `3G`, `12gg`, até
99999); `gg` e `G` mantêm a coluna na grade de resultado, e `{n}G` além das linhas
carregadas vai à última linha carregada enquanto busca mais linhas. As setas sempre
funcionam.

## Autocomplete (editor, nos dois teclados; no vim, no modo inserção)

| Tecla | Ação |
|---|---|
| `Ctrl+Space / Ctrl+@` | Abrir a lista agora |
| `Enter / Ctrl+Y` | Aceitar a sugestão |
| `Tab` | Aceitar e substituir o resto da palavra |
| `↑ / ↓ / Ctrl+N / Ctrl+P` | Mover na lista |
| `Esc / Ctrl+E` | Fechar só a lista |
| `prefix+Tab` | Expandir o prefixo de snippet |
| `Tab / Shift+Tab` | Campo seguinte / anterior do snippet |

`Ctrl+P` é a paleta de comandos enquanto a lista está fechada; com a lista aberta ele
sobe. Com o teclado vim, `Ctrl+N` / `Ctrl+P` no modo inserção abrem a lista, como no
próprio vim, então a paleta se alcança com `Esc` e depois `Ctrl+P`. Veja
[Autocomplete e snippets](../guides/autocomplete-snippets.md).

## Vim (teclado vim)

| Tecla | Ação |
|---|---|
| `i a I A o O` | Entrar no modo de inserção |
| `v / V / Ctrl+v` | Visual, visual de linha e visual de bloco |
| `u / Ctrl+r` | Desfazer / refazer |
| `.` | Repetir a última mudança |
| `gv` | Selecionar de novo |
| `/ ? n N * #` | Buscar no texto |
| `<Space>r` | Executar a consulta |
| `<Space>e` | EXPLAIN da consulta |
| `<Space>E` | EXPLAIN ANALYZE da consulta |
| `<Space>f` | Formatar SQL (o arquivo ou a seleção) |
| `={motion} / == / =` | Formatar linhas (movimento, linha, seleção) |
| `:w` | Salvar o arquivo |
| `:q` | Fechar a aba (ou sair) |
| `:q!` | Fechar descartando mudanças |
| `:wq` | Salvar e fechar |
| `:e {file}` | Abrir um arquivo |
| `:{N}` | Ir à linha N |
| `:s/a/b/g` | Substituir por padrão |
| `:noh` | Limpar o destaque da busca |

A ajuda só mostra esta seção com o teclado vim ligado; veja o [Modo vim](../guides/vim-mode.md) para
tudo o que ele suporta. Com o teclado vim, `Esc` num painel só cancela um contador,
filtro ou busca pendente e mantém o foco; saia do painel com `F1`–`F4`, `Alt`+setas ou
`Tab`.

No teclado padrão, `Ctrl+V` cola do clipboard do sistema quando há um (senão, do
clipboard interno do databasetui); colar pelo terminal continua funcionando como antes. No vim,
`Ctrl+v` começa um visual de bloco e `p` / `P` colam.
