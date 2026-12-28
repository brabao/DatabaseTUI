---
title: Configuração
description: Todas as chaves do config.toml com tipo, padrão e valores aceitos, mais snippets.toml e connections.toml.
---

As configurações ficam no `config.toml` da pasta de configuração (`~/.config/databasetui/config.toml`
no Linux; veja [Arquivos e dados](files-and-data.md) para os outros sistemas). Todas as chaves são
opcionais. O databasetui escreve o arquivo uma única vez: no primeiro início, quando ele não
existe, a [tela de boas-vindas](../getting-started/first-steps.md#a-tela-de-boas-vindas) o cria
com o idioma, o tema, o teclado e os ícones que você escolher; depois disso ele é apenas lido.
Um arquivo inválido significa valores padrão e
um aviso na barra de status; um valor fora da faixa conta como inválido, assim como um valor do tipo
errado. As exceções são `[theme]`, `[keys]` e `[ai]`, onde uma entrada ruim gera um aviso, essa entrada fica
com o padrão e o resto do arquivo vale.

## Nível superior

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `language` | string | vem do ambiente | `"en"`, `"pt-BR"` | Idioma da interface; sem ela, `LANG`/`LC_ALL` começando com `pt` escolhe português e qualquer outro valor, inglês (veja [Idioma](../customization/language.md)) |
| `clipboard` | string | `"auto"` | `"auto"`, `"osc52"`, `"system"` | Como as cópias chegam à área de transferência do sistema: `auto` envia OSC 52 e também preenche a área de transferência do sistema quando há uma local, `osc52` só envia OSC 52 (funciona por SSH), `system` só usa a área de transferência do sistema (volta para OSC 52 quando ela não está disponível) |
| `keymap` | string | `"standard"` | `"standard"`, `"vim"` | O esquema de teclas do editor (veja [Modo vim](../guides/vim-mode.md)) |
| `mouse` | booleano | `true` | `true`, `false` | Se o mouse age no app (veja [Mouse](../guides/mouse.md)); `false` deixa o mouse com o terminal (seleção de texto) |
| `buttons` | booleano | `true` | `true`, `false` | Se os botões clicáveis aparecem (também exigem `mouse = true`); "Mostrar/ocultar botões" na paleta alterna na sessão |
| `icons` | string | `"emoji"` | `"emoji"`, `"nerd"`, `"none"` | Quais ícones a árvore, as abas e os botões usam: `emoji` desenha emoji na árvore, nas abas e no cabeçalho do editor (os botões ficam com símbolos Unicode simples), `nerd` usa glifos Nerd Font em tudo (exige uma Nerd Font no terminal), `none` não desenha ícones na árvore nem nas abas (para terminais que desenham emoji com a largura errada); veja [Ícones](../customization/icons.md) |
| `connect_timeout_secs` | inteiro | `10` | de 1 a 120 | Quanto tempo abrir uma conexão de rede pode levar, em segundos |
| `updates` | string | `"auto"` | `"auto"`, `"notify"`, `"off"` | O que a TUI faz com versões novas: `auto` baixa e instala em segundo plano por cima do binário em uso e pede para reiniciar, `notify` só avisa que há versão nova, `off` nunca verifica (veja [Atualizações](../getting-started/installation.md#atualizações)); o `databasetui update` funciona seja qual for o valor |

## `[editor]`

Padrões para consoles e para arquivos sem regras de `.editorconfig` (veja [.editorconfig](#editorconfig)).

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `indent_style` | string | `"space"` | `"space"`, `"tab"` | Se o editor indenta com espaços ou com tabs |
| `indent_size` | inteiro | `4` | um número de colunas | Largura de um nível de indentação ao indentar com espaços |
| `tab_width` | inteiro | `indent_size` | um número de colunas | Largura de exibição de um tab; o tamanho da indentação quando ausente |
| `insert_final_newline` | booleano | `false` | `true`, `false` | Garante uma quebra de linha final ao salvar |
| `trim_trailing_whitespace` | booleano | `false` | `true`, `false` | Remove espaços e tabs no fim das linhas ao salvar |

## `[completion]`

Como a lista de autocomplete se comporta (veja [Autocomplete e snippets](../guides/autocomplete-snippets.md)).

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `auto_open` | booleano | `true` | `true`, `false` | Se a lista abre sozinha enquanto você digita |
| `auto_open_delay_ms` | inteiro | `60` | de 0 a 1000 | Quanto tempo depois da última tecla a lista abre sozinha, em milissegundos |
| `keyword_case` | string | `"preserve"` | `"preserve"`, `"upper"`, `"lower"` | A caixa em que as palavras-chave são inseridas |

## `[format]`

Como o formatador de SQL organiza o texto (`Ctrl+Alt+L` / `Alt+Shift+F`; veja [Formatar SQL](../guides/format-sql.md)). A indentação vem do
`[editor]` e do `.editorconfig`.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `keyword_case` | string | `"upper"` | `"upper"`, `"lower"`, `"preserve"` | A caixa das palavras-chave (`preserve` as deixa como foram escritas) |
| `lines_between_statements` | inteiro | `1` | de 0 a 2 | Linhas em branco entre statements |
| `max_line_length` | inteiro | `120` | de 40 a 1000 | A largura em que as linhas quebram, usada quando o `.editorconfig` não tem `max_line_length` |

## `[parameters]`

Quais formatos de marcador pedem um valor quando um statement executa (veja
[Parâmetros na query](../guides/editor.md#parâmetros-na-query)). Os formatos são `"${}"`,
`"#{}"`, `":name"`, `"$1"` e `"?"`. `#{}` nunca vale para MySQL e MariaDB, nem `?` para
PostgreSQL.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `formats` | lista de strings | todos os formatos | formatos | Os formatos de todo banco sem lista própria; `[]` desliga os parâmetros |
| `postgres` | lista de strings | `formats` | formatos | Os formatos do PostgreSQL, no lugar de `formats` |
| `mysql` | lista de strings | `formats` | formatos | Os formatos do MySQL, no lugar de `formats` |
| `mariadb` | lista de strings | `formats` | formatos | Os formatos do MariaDB, no lugar de `formats` |
| `sqlite` | lista de strings | `formats` | formatos | Os formatos do SQLite, no lugar de `formats` |

## `[execution]`

O que o `F5` faz com o cursor dentro de uma subquery ou do corpo de um CTE (veja
[Executar parte do statement](../guides/editor.md#executar-parte-do-statement)). Um valor
inválido gera um aviso e fica no padrão.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `inside_statement` | string | `"ask"` | `"ask"`, `"smallest"`, `"largest"` | `ask` pergunta qual parte executar; `smallest` executa a parte mais interna; `largest` executa o statement inteiro, como antes, e desliga o recurso |

## `[mongodb]`

Conexões MongoDB. Um valor inválido gera um aviso e fica o padrão.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `sample_size` | inteiro | `100` | 1 a 10000 | Documentos amostrados de cada coleção para inferir os campos, para a árvore de Bancos, o autocomplete e o agente de IA |
| `memory_limit_mb` | inteiro | `256` | 16 a 4096 | Memória que o JavaScript de uma aba pode usar, em MB; passando dela o statement falha e a aba continua |
| `stack_limit_kb` | inteiro | `1024` | 512 a 4096 | Pilha que o JavaScript de uma aba pode usar, em KB (recursão profunda falha passando dela) |

## `[theme]`

Escolhe uma paleta embutida e pode trocar cores individuais; veja [Tema](../customization/theme.md)
para o modo de cor, a notação e os erros que ele avisa. Uma cor é `"#rrggbb"` ou um número de 0 a 255
(índice da paleta). Os padrões abaixo são os valores truecolor da paleta `dark` (a `light` tem os
seus); a paleta de 256 cores usa índices próprios.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `name` | string | `"dark"` | `"dark"`, `"light"` | A paleta embutida (`light` é para terminais de fundo claro) |
| `colors` | string | `"auto"` | `"auto"`, `"truecolor"`, `"256"` | O modo de cor; `auto` detecta por `COLORTERM` e `TERM` |
| `accent` | cor | `#56b6c2` | `"#rrggbb"` ou 0 a 255 | Cor de destaque (títulos, itens ativos) |
| `on_accent` | cor | `#16181d` | `"#rrggbb"` ou 0 a 255 | Texto desenhado sobre a cor de destaque (o rótulo do modo vim) |
| `border` | cor | `#585b63` | `"#rrggbb"` ou 0 a 255 | Borda de um painel sem foco |
| `border_focused` | cor | `#56b6c2` | `"#rrggbb"` ou 0 a 255 | Borda do painel com foco |
| `text` | cor | `#d0d4dc` | `"#rrggbb"` ou 0 a 255 | Primeiro plano padrão |
| `dim` | cor | `#8a8f9a` | `"#rrggbb"` ou 0 a 255 | Primeiro plano atenuado (margem, dicas) |
| `keyword` | cor | `#7aa2f7` | `"#rrggbb"` ou 0 a 255 | Palavras-chave do SQL |
| `string` | cor | `#9ece6a` | `"#rrggbb"` ou 0 a 255 | Literais de texto do SQL |
| `number` | cor | `#ff9e64` | `"#rrggbb"` ou 0 a 255 | Literais numéricos do SQL |
| `comment` | cor | `#7c8493` | `"#rrggbb"` ou 0 a 255 | Comentários do SQL |
| `identifier` | cor | `#b4d0f5` | `"#rrggbb"` ou 0 a 255 | Identificadores do SQL |
| `null` | cor | `#e06c9f` | `"#rrggbb"` ou 0 a 255 | Células `NULL` nas grades de resultado |
| `selection_bg` | cor | `#1f4a7a` | `"#rrggbb"` ou 0 a 255 | Fundo do texto selecionado |
| `cursor_line_bg` | cor | `#2a2d36` | `"#rrggbb"` ou 0 a 255 | Fundo da linha do cursor |
| `search_bg` | cor | `#5c5a1e` | `"#rrggbb"` ou 0 a 255 | Fundo das ocorrências da busca |
| `search_current_bg` | cor | `#b0602a` | `"#rrggbb"` ou 0 a 255 | Fundo da ocorrência atual da busca |
| `placeholder_bg` | cor | `#3d414b` | `"#rrggbb"` ou 0 a 255 | Fundo dos campos de snippet |
| `error` | cor | `#f7768e` | `"#rrggbb"` ou 0 a 255 | Mensagens de erro |
| `warning` | cor | `#e0af68` | `"#rrggbb"` ou 0 a 255 | Avisos |
| `ok` | cor | `#9ece6a` | `"#rrggbb"` ou 0 a 255 | Mensagens de sucesso |
| `production` | cor | `#d7263d` | `"#rrggbb"` ou 0 a 255 | Marcador de conexões de produção (veja [Segurança em produção](../guides/production-safety.md#conexões-de-produção)) |
| `tooltip_bg` | cor | `#1c202b` | `"#rrggbb"` ou 0 a 255 | Fundo da dica de um botão |

## `[ai]`

O provedor da aba IA e os limites do agente (veja o [guia do agente de IA](../guides/ai-agent.md)). A chave de API nunca fica no
arquivo: vem da [variável de ambiente do provedor](../guides/ai-agent.md#configurar-a-chave-de-api) ou do chaveiro do sistema. Um valor inválido gera um aviso e
fica com o padrão.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `provider` | texto | `"anthropic"` | o nome de uma entrada `[ai.providers.<nome>]` | O provedor em uso, até você [escolher um modelo](../guides/ai-agent.md#escolher-o-modelo) na tela; um nome sem entrada correspondente gera um aviso e a aba IA mostra a configuração como inválida |

## `[ai.providers.<nome>]`

Uma tabela por provedor; `anthropic`, `openai`, `xai`, `openrouter` e `ollama` existem sem precisar ser escritos. Qualquer nome serve.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `kind` | texto | o próprio nome da entrada nas cinco acima, `"anthropic"` nas outras | `"anthropic"`, `"openai"`, `"xai"`, `"openrouter"`, `"ollama"` (`"openai-compatible"` é reconhecido, mas ainda não é suportado) | Com qual serviço a entrada conversa |
| `model` | texto | `"claude-opus-5-5"`; `"gpt-6.2-sol"` na OpenAI, `"grok-4.7"` na xAI, `"anthropic/claude-opus-5.5"` no OpenRouter, nenhum no Ollama | um id de modelo | O modelo. Sem nenhum, a aba IA pede para escolher um |
| `base_url` | texto | `"http://localhost:11434"` | um endereço `http://` ou `https://` | Onde está o servidor Ollama. Só para `kind = "ollama"`: uma chave só é enviada ao provedor dela |
| `effort` | texto | `"high"` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | Quanto esforço de raciocínio o modelo gasta (`"max"` vira `"xhigh"` na xAI) |

## `[ai.agent]`

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `max_rows` | inteiro | `200` | 1 a 5000 | Linhas de resultado enviadas ao modelo por consulta |
| `max_steps` | inteiro | `30` | 1 a 200 | Chamadas de ferramenta por pergunta |
| `query_timeout` | inteiro | `60` | 1 a 3600 | Segundos permitidos para cada comando que o agente executa |

## `[keys]`

Outras teclas para qualquer ação das tabelas de atalhos e para as ações que só estão na paleta de
comandos. A notação completa, as regras sobre conflitos e a tabela de todos os nomes configuráveis
estão em [Remapear teclas](../customization/remapping-keys.md). Cada ação aceita uma tecla (`"F5"`)
ou uma lista (`["F5", "Ctrl+Enter"]`); uma lista substitui as teclas padrão da ação e `[]` a deixa
sem tecla.

| Chave | Tipo | Padrão | Valores | Significado |
|---|---|---|---|---|
| `[keys]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | Ações globais e de fora do editor |
| `[keys.ai]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | A aba IA |
| `[keys.databases]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | O painel Bancos |
| `[keys.files]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | O painel Arquivos |
| `[keys.output]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | O painel Saída |
| `[keys.plan]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | A aba Plano |
| `[keys.result]` | tabela | as teclas padrão | nome da ação = tecla ou lista de teclas | A grade de resultado |
| `[keys.vim]` | tabela | as teclas padrão | `leader` e nome da ação = tecla | Modo vim: a tecla líder e as teclas depois dela |

## Exemplo completo

Um arquivo que define todas as chaves (o tema lista só algumas das cores, e `[keys]` uma entrada):

```toml
language = "pt-BR"
clipboard = "auto"
keymap = "vim"
mouse = true
buttons = true
icons = "emoji"
connect_timeout_secs = 20
updates = "auto"

[editor]
indent_style = "space"
indent_size = 2
tab_width = 8
insert_final_newline = true
trim_trailing_whitespace = true

[completion]
auto_open = true
auto_open_delay_ms = 120
keyword_case = "upper"

[format]
keyword_case = "lower"
lines_between_statements = 2
max_line_length = 100

[parameters]
formats = ["${}", "#{}", ":name", "$1", "?"]
postgres = ["${}", ":name", "$1"]
mysql = ["${}", ":name", "?"]
mariadb = ["${}", ":name", "?"]
sqlite = ["${}", ":name", "?"]

[execution]
inside_statement = "ask"

[mongodb]
sample_size = 200
memory_limit_mb = 512
stack_limit_kb = 2048

[theme]
name = "dark"
colors = "truecolor"
accent = "#56b6c2"
keyword = "#7aa2f7"
string = 114

[ai]
provider = "anthropic"

[ai.providers.anthropic]
kind = "anthropic"
model = "claude-sonnet-5-5"
effort = "medium"

[ai.providers.openrouter]
model = "x-ai/grok-4.7"

[ai.providers.ollama]
model = "qwen3"
base_url = "http://localhost:11434"

[ai.agent]
max_rows = 100
max_steps = 20
query_timeout = 90

[keys]
run = ["F5", "Ctrl+Enter"]
```

## .editorconfig

Para arquivos do workspace valem os `.editorconfig` dentro da pasta do workspace (os de pastas acima
da raiz são ignorados): `indent_style`, `indent_size`, `tab_width`, `max_line_length` (a largura do
formatador; `off` é sem limite), `insert_final_newline` e `trim_trailing_whitespace`. Ao salvar, os
ajustes viram um único passo de undo. As regras são lidas de novo quando o "Salvar como" dá nome a
um console.

## snippets.toml

Os seus snippets ficam em `snippets.toml` na pasta de configuração, ao lado do `config.toml`
(`~/.config/databasetui/snippets.toml`). O arquivo é opcional; o comportamento dos snippets está
descrito em [Autocomplete e snippets](../guides/autocomplete-snippets.md).

```toml
[[snippet]]
prefix = "selw"                  # o que você digita antes do Tab
description = "SELECT … WHERE"   # opcional, aparece na lista
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
dialects = ["postgres", "mysql"] # opcional: postgres, mysql, sqlite (o mariadb usa mysql)
```

Num corpo, `$N`, `${N}` e `${N:padrão}` são campos (o padrão pode conter outros campos), `$0` é
onde o cursor termina (o fim do snippet quando falta), `\$`, `\}` e `\\` são escapes, e um tab no
corpo vira a indentação da aba. Numa string TOML `"""` a barra invertida precisa ser dobrada
(`\\$`; uma string `'''` a mantém como está). As linhas depois da primeira mantêm a indentação da
linha onde o snippet expande. Um snippet com o mesmo prefixo de um embutido o substitui, só nos
dialetos que ele lista (em todos, sem `dialects`). O arquivo é lido quando o databasetui abre e por
"Recarregar snippets" na paleta de comandos. Um erro de sintaxe ou de TOML ignora o arquivo inteiro,
mantém os embutidos e escreve um aviso com a linha na Saída.

## connections.toml

As conexões salvas ficam em `connections.toml` na pasta de configuração; ele nunca contém senhas,
que vão para o keyring do sistema. O túnel SSH de uma conexão (veja [Túneis SSH](../guides/ssh-tunnels.md)) é uma subtabela; as conexões em si estão descritas em [Conexões](../guides/connections.md):

```toml
[[connection]]
id = "pedidos"
name = "pedidos"
group = "Acme"              # opcional: a pasta em que aparece (veja Conexões)
kind = "postgres"
host = "db.interno"         # o host do banco, como o bastion o enxerga
port = 5432
user = "app"

[connection.ssh]
host = "bastion-prod"       # um alias do ~/.ssh/config, ou um nome de host / IP
# user = "eu"               # opcional: sobrepõe o ~/.ssh/config
# port = 22022
# identity_file = "~/.ssh/id_ed25519"
secrets = "keyring"         # keyring | ask | none (senhas SSH e passphrases)
```

Uma conexão que segue um container Docker (veja
[Containers Docker](../guides/connections.md#containers-docker)) tem, no lugar dela, uma
subtabela `[connection.docker]`; `host` e `port` dela são só uma reserva para quando o Docker
não pode ser consultado:

```toml
[[connection]]
id = "loja-db"
name = "loja-db"
kind = "postgres"
host = "127.0.0.1"          # reserva, e o host usado quando o Docker publica em 0.0.0.0
port = 55432                # reserva: a porta real é perguntada ao Docker a cada conexão
user = "app"
database = "app"

[connection.docker]
project = "loja"            # o projeto do Compose (label com.docker.compose.project)
service = "db"              # o serviço do Compose (label com.docker.compose.service)
# container = "legado-mysql"  # fora do Compose: o nome do container, no lugar de project e service
# container_port = 5432     # a porta do banco dentro do container; padrão 5432 ou 3306
```

Uma conexão com `[connection.ssh]` e `[connection.docker]` ao mesmo tempo usa o túnel e
ignora o container.
