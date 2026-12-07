---
title: Tema
description: Escolha a paleta escura ou clara, defina o modo de cor e troque cores individuais.
---

O `[theme]` do `config.toml` escolhe uma paleta embutida (`name = "dark"`, o padrão, ou
`"light"` para terminais de fundo claro) e pode trocar cores individuais. Todas as chaves estão
na [referência de configuração](../reference/config.md).

![Alternando temas](../../media/themes.gif)

```toml
[theme]
name = "dark"          # ou "light"
colors = "auto"        # "auto", "truecolor" ou "256"
# keyword = "#7aa2f7"  # qualquer cor da lista abaixo, em "#rrggbb" ou de 0 a 255
```

- **Modo de cor.** Com `colors = "auto"`, o databasetui usa truecolor se `COLORTERM` for
  `truecolor` ou `24bit`, ou se `TERM` terminar em `-direct`; senão, a paleta de 256 cores.
  Ele lê o ambiente uma vez, na abertura, e nunca consulta o terminal. Por SSH o
  `COLORTERM` costuma não chegar, e no tmux depende da configuração
  (`set -g default-terminal "tmux-256color"` e `set -as terminal-features ",*:RGB"`);
  nesses casos use `colors = "truecolor"` se o terminal suportar, ou `"256"` para forçar
  a paleta menor.
- **Trocas.** Cada um destes nomes aceita `"#rrggbb"` ou um número de 0 a 255 (índice da
  paleta, usado como está nos dois modos): `accent`, `on_accent`, `border`,
  `border_focused`, `text`, `dim`, `keyword`, `string`, `number`, `comment`, `identifier`,
  `null`, `selection_bg`, `cursor_line_bg`, `search_bg`, `search_current_bg`,
  `placeholder_bg`, `error`, `warning`, `ok`, `production`, `tooltip_bg`. No modo 256, uma cor
  hexadecimal vira o índice mais próximo do cubo 6x6x6 ou da escala de cinzas (16 a 255).
- **Erros.** Um nome de tema desconhecido, um `colors` inválido, uma cor mal escrita ou uma
  chave desconhecida geram um aviso na barra de status e o campo fica com o padrão; o
  resto do arquivo vale.
