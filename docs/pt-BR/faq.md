---
title: Perguntas frequentes
description: Respostas curtas sobre senhas, cores no tmux e no SSH, ícones desalinhados, Ctrl+Alt+L no KDE, uso só do teclado ou só do mouse, desinstalação, idioma e onde ficam os arquivos.
---

Cada resposta é curta e aponta para a página que cobre o assunto por inteiro.

## Onde ficam as minhas senhas?

O databasetui nunca grava uma senha em arquivo, log, histórico ou mensagem. Por padrão ele as
guarda no keyring do sistema (o Secret Service no Linux, o Keychain no macOS); sem um keyring
utilizável ele avisa uma vez e as mantém só na memória. As conexões salvas no
`connections.toml` nunca contêm senhas. Veja [Conexões](guides/connections.md#senhas) e
[Arquivos e dados](reference/files-and-data.md).

## Por que as cores ficam erradas no tmux ou no SSH?

Com `colors = "auto"`, o `COLORTERM` e o `TERM` são lidos uma vez na partida, e no SSH o
`COLORTERM` costuma não chegar. Se o seu terminal suporta truecolor, use
`colors = "truecolor"` em `[theme]`; `"256"` força a paleta de reserva. Veja
[Tema](customization/theme.md).

## Por que os ícones ficam desalinhados ou aparecem como quadrados?

Nem todo terminal concorda sobre a largura de um emoji: alguns desenham o 🛢️ da árvore de
Bancos, ou o 📄 das abas, mais estreito ou mais largo que as duas colunas que o databasetui
dá a eles, e o ícone aparece cortado, sobreposto ao vizinho ou com um espaço sobrando. Use
`icons = "none"` no `config.toml` para não desenhar ícones nas árvores e nas abas. Quadrados no lugar dos ícones indicam
`icons = "nerd"` sem uma Nerd Font no terminal: instale uma ou volte para `icons = "emoji"`.
Veja [Ícones](customization/icons.md).

## Por que o Ctrl+Alt+L não formata no KDE?

`Ctrl+Alt+L` é o atalho de bloquear a tela do KDE, do Xfce e do Cinnamon, que o engolem antes
de o terminal vê-lo. Use `Alt+Shift+F`, que também formata, ou a paleta de comandos. Veja
[Formatar SQL](guides/format-sql.md#teclas-e-alcance) e os [atalhos](reference/shortcuts.md).

## Dá para usar só o teclado, ou só o mouse?

Os atalhos estão listados em [Atalhos](reference/shortcuts.md), `F12` mostra a ajuda e
`Ctrl+P` abre a paleta de comandos com todas as ações. O mouse funciona nos painéis, nas abas, nos divisores e nos diálogos, com botões
clicáveis nas bordas e na barra de status (`buttons = false` os oculta; veja [Botões](guides/mouse.md#botões)), e
`mouse = false` o deixa para o terminal. Veja [Mouse](guides/mouse.md#selecionar-texto-com-o-terminal) e
[Remapear teclas](customization/remapping-keys.md).

## Como atualizo?

Não precisa: a TUI baixa e instala as versões novas sozinha e pede para reiniciar. O
`databasetui update` faz isso na hora, e `updates = "notify"` ou `"off"` no `config.toml`
troca por um aviso ou desliga. Veja [Atualizações](getting-started/installation.md#atualizações).

## Como desinstalo?

Apague o binário (`rm ~/.local/bin/databasetui`, ou `cargo uninstall databasetui`); suas
configurações, conexões e arquivos SQL ficam nas pastas deles até você apagá-las também. Veja
[Instalação](getting-started/installation.md#desinstalar).

## Como mudo o idioma?

Defina `language = "en"` ou `"pt-BR"` no `config.toml`; sem isso, `LANG` ou `LC_ALL`
começando com `pt` escolhe português e qualquer outro valor, inglês. Veja
[Idioma](customization/language.md).

## Onde ficam os meus arquivos?

No Linux, configurações e conexões ficam em `~/.config/databasetui/`, seus arquivos SQL em
`~/.local/share/databasetui/workspace/`; o `databasetui --help` mostra as pastas em uso. Veja
[Arquivos e dados](reference/files-and-data.md).
