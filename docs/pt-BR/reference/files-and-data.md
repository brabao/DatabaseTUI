---
title: Arquivos e dados
description: Onde o databasetui guarda configurações, conexões, workspace, histórico e sessão.
---

| Caminho | Conteúdo |
|---|---|
| `~/.config/databasetui/config.toml` | configurações, criadas pela tela de boas-vindas no primeiro início (`language`, `clipboard`, `keymap`, `connect_timeout_secs`, `[editor]`, `[completion]`, `[format]`, `[theme]`, `[keys]`, `mouse`) |
| `~/.config/databasetui/snippets.toml` | seus snippets (opcional; veja [Autocomplete e snippets](../guides/autocomplete-snippets.md)) |
| `~/.config/databasetui/connections.toml` | conexões salvas (veja [Conexões](../guides/connections.md#senhas); nunca contém senhas; elas vão para o keyring do sistema; `ai_notice_accepted = true` marca uma conexão cujo [aviso da IA](../guides/ai-agent.md#o-que-vai-para-o-provedor) foi aceito) |
| `~/.local/share/databasetui/workspace/` | seus arquivos SQL (veja o [Editor](../guides/editor.md); e seus `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | histórico de execução (veja [Saída e histórico](../guides/output-history.md)), com a database e a posição do erro de cada entrada (modo 0600, últimas 5.000 entradas) |
| `~/.local/share/databasetui/session.toml` | abas abertas, conexões e databases, cursores, painéis e o modelo de IA escolhido na tela (modo 0600) |
| `~/.local/share/databasetui/file-connections.toml` | a conexão e a database que cada arquivo do workspace lembra |
| `~/.local/share/databasetui/update.json` | quando a TUI verificou pela última vez se há versão nova (veja [Atualizações](../getting-started/installation.md#atualizações)) |
| `~/.local/share/databasetui/drafts/` | rascunhos de abas sujas, apagados ao sair normalmente (pasta 0700, arquivos 0600) |
| `~/.local/share/databasetui/instance.lock` | travado pelo databasetui dono da sessão e dos rascunhos (modo 0600) |

Os caminhos acima são os do Linux (`$XDG_CONFIG_HOME` e `$XDG_DATA_HOME` os movem). No
macOS as duas pastas são `~/Library/Application Support/databasetui` (configuração e dados
lado a lado); no Windows são `%APPDATA%\databasetui\config` e `\data`. `databasetui --help`
mostra as pastas em uso.

O keyring do sistema também guarda as chaves de API do [agente de IA](../guides/ai-agent.md#configurar-a-chave-de-api), uma por provedor, com ids como `ai-provider:anthropic` (a variável de ambiente do provedor, como `ANTHROPIC_API_KEY`, vale mais do que ele). As conversas com o agente não são salvas.

Defina `DATABASETUI_HOME=<dir>` para usar `<dir>/config` e `<dir>/data`.

Veja a [referência de configuração](config.md) para o conteúdo do `config.toml`.
