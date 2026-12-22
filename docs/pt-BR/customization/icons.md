---
title: Ícones
description: Escolha emoji, glifos de Nerd Font ou nenhum ícone para as árvores, as abas e os botões.
---

A chave `icons` do `config.toml` escolhe os glifos que o databasetui desenha. É uma chave de
primeiro nível, como `mouse` e `buttons` (veja a [referência de configuração](../reference/config.md)):

```toml
icons = "emoji"   # o padrão; ou "nerd", ou "none"
```

| Valor | Árvores, abas e cabeçalho do editor | Botões |
|---|---|---|
| `"emoji"` (padrão) | Emoji: 🐘 PostgreSQL, 🐬 MySQL, 🦭 MariaDB, ⚡ ClickHouse, 🪶 SQLite, 🛢️ bancos, 📁/📂 schemas e pastas, 📄 arquivos e abas | Símbolos Unicode simples (`▶ ■ ◇ ≡ ⌕ ⧉ ⤓ …`) |
| `"nerd"` | Glifos de Nerd Font, com o logotipo de cada banco | Glifos de Nerd Font |
| `"none"` | Nenhum ícone | Símbolos Unicode simples |

- **`emoji`** funciona na maioria dos terminais sem fontes extras. As tabelas não têm ícone
  na árvore Bancos.
- **`nerd`** precisa de uma [Nerd Font](https://www.nerdfonts.com) (versão 3) como fonte do
  terminal. Via SSH, vale a fonte do terminal em que você digita, não a do servidor. Sem ela,
  os ícones aparecem como quadrados vazios.
- **`none`** é para terminais que discordam do databasetui sobre a largura de um emoji: um
  ícone que parece cortado, invade o vizinho ou deixa um buraco. Os botões continuam com os
  símbolos Unicode simples, em cuja largura todo terminal concorda.

Os botões só aparecem com `mouse = true` e `buttons = true`; o que cada um faz, e a sua dica,
estão em [Mouse](../guides/mouse.md). A configuração é lida ao abrir: reinicie o databasetui
depois de mudá-la.

No primeiro início, a [tela de boas-vindas](../getting-started/first-steps.md#a-tela-de-boas-vindas)
desenha os três conjuntos lado a lado e grava no `config.toml` o que você escolher.

Um valor desconhecido (`icons = "emojis"`, por exemplo) torna o arquivo inválido, como
qualquer outro valor errado: o databasetui abre com os padrões e um aviso na barra de status.
Se os ícones parecerem errados, veja o [FAQ](../faq.md).
