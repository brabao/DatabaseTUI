# MCP local (`databasetui mcp`) — Design

Data: 2026-12-10
Status: aprovado para implementação (o usuário delegou as escolhas técnicas: "Bora pode fazer").
Spec anterior: `2026-12-10-modo-cli-design.md` (seção 13 esboça esta entrega; seção 17 vale para o núcleo).
Relacionados: `2026-12-06-agente-ia-design.md` (guard, ferramentas do agente embutido)

## 1. Intenção

A primeira entrega (0.7.0) deu ao `databasetui` um modo de linha de comando que
qualquer agente com terminal usa lendo o `--help`. Esta segunda entrega expõe as
mesmas operações como um **servidor MCP local** (stdio), para que clientes MCP
(Claude Code, Claude Desktop, Codex e o app do ChatGPT para desktop, Grok CLI e
outros) chamem ferramentas tipadas em vez de montar linhas de comando.

O que o MCP traz além da CLI:

- **Quem configura fixa as permissões.** As flags de escrita ficam na
  configuração do servidor, que o usuário escreve no cliente; o agente não as
  amplia numa chamada.
- **Escrita numa ferramenta separada.** O cliente pede aprovação por ferramenta:
  o usuário pode liberar de vez as leituras e continuar aprovando cada escrita.
- **Sessões e túneis SSH abertos entre as chamadas**, sem o custo de conectar a
  cada query.
- **Descoberta**: o cliente lista as ferramentas com seus esquemas e descrições.

## 2. Objetivos

- `databasetui mcp` roda um servidor MCP sobre stdin/stdout, sem mudar a TUI nem
  a CLI.
- Ferramentas: listar conexões, schemas, tabelas, descrever tabela, consultar
  (leitura) e executar (escrita, só quando o servidor permite).
- As mesmas regras de acesso da CLI (`headless::access::decide`), as mesmas
  fontes de senha (variável de ambiente por conexão, keyring) e a mesma saída
  JSON.
- Compatível com os clientes antigos (handshake `initialize`, revisões até
  2025-11-25) e com os novos (revisão 2026-07-28, sem sessão, `server/discover`).

## 3. Não objetivos

- MCP remoto (HTTP). Continua fora.
- Conexão avulsa por URL no MCP: quem não tem conexões salvas usa a CLI
  (`--url`).
- Criar ou editar conexões, parâmetros de query, várias instruções por chamada,
  transação entre chamadas (como na CLI).
- Recursos (`resources`), prompts, amostragem, pedidos de entrada ao usuário
  (elicitation/MRTR).
- Mensagens traduzidas: só inglês, como na CLI.

## 4. Anti-objetivos

- **Um agente escrever sem que o servidor tenha sido configurado para isso**, ou
  em produção sem `--allow-production` na configuração.
- **Vazar senha**: em resultado, erro, `list_connections` ou histórico.
- **Escrever qualquer coisa na saída padrão que não seja mensagem MCP**: quebra o
  protocolo. Avisos vão para stderr.
- **Encher o contexto do agente** com resultados enormes.
- **Travar** esperando pergunta interativa (SSH, senha).

## 5. Abordagens consideradas

1. **SDK oficial `rmcp` (3.13), com o `ServerHandler` escrito à mão, sem as
   macros.** (escolhida) O protocolo mudou muito em 2026 (2026-07-28 tirou o
   handshake, criou `server/discover`, `resultType`, `ttlMs`/`cacheScope`, pedidos
   de entrada em várias voltas), e um servidor tem de falar as duas eras ao mesmo
   tempo. O SDK já faz a negociação, o descobrimento, o cancelamento e a
   concorrência. Testado num protótipo: cliente antigo (`initialize` 2025-06-18),
   cliente novo (`server/discover` com `_meta` por pedido), chamadas paralelas,
   `notifications/cancelled` chegando à ferramenta e saída ao fechar a entrada.
   Sem as macros e sem `chrono` (RUSTSEC-2026-0543): `default-features = false`,
   features `base64`, `server`, `transport-io`. Custo: dependências novas
   (schemars, tracing, tokio-util, sha2 0.11 e outras), todas com licença
   permitida pelo `deny.toml`.
2. **Protocolo escrito à mão** sobre `serde_json` (JSON-RPC em linhas). Zero
   dependências, mas cada revisão do protocolo vira manutenção nossa, e as duas
   eras convivendo tornam isso fácil de errar. Descartada.
3. **Invólucro da CLI** (cada ferramenta roda um processo `databasetui`).
   Descartada no spec anterior: perde as sessões abertas.

## 6. Interface

### 6.1 Comando

```
databasetui mcp [--write] [--allow-production] [--connections NAME[,NAME...]]
                [--max-rows N] [--timeout SECONDS]
```

- `--write`: lista a ferramenta `execute`, que aceita escritas. Sem ela, o
  servidor só lê.
- `--allow-production`: com `--write`, permite escrita em conexões marcadas como
  produção. Sem `--write` é erro de uso. Instruções destrutivas em produção
  continuam recusadas (como na CLI).
- `--connections`: o servidor só enxerga essas conexões (nome ou id, como o
  `--connection` da CLI). Repetível ou separado por vírgulas. Um nome que não
  existe é erro de uso na partida.
- `--max-rows N` (padrão 1000): teto do `limit` que uma chamada pode pedir.
- `--timeout SECONDS` (padrão 30): limite de cada chamada, conexão incluída.
- `databasetui mcp --help`: as flags e como registrar o servidor nos clientes.
- Erro de uso: mensagem em stderr, código 2, como a CLI.
- Se a entrada padrão for um terminal (alguém rodou à mão), avisa em stderr que
  é um servidor MCP e como configurá-lo, e segue servindo.

### 6.2 Ferramentas

Todas recebem objetos fechados (`additionalProperties: false`). `connection` é
o nome ou o id de uma conexão salva visível ao servidor. `database` é opcional
(o banco padrão da conexão quando ausente).

| Ferramenta | Argumentos | Anotações |
|---|---|---|
| `list_connections` | — | só leitura |
| `list_schemas` | `connection`, `database?` | só leitura |
| `list_tables` | `connection`, `schema?`, `database?` | só leitura |
| `describe_table` | `connection`, `table`, `schema?`, `database?` | só leitura |
| `query` | `connection`, `sql`, `database?`, `limit?` | só leitura |
| `execute` (só com `--write`) | `connection`, `sql`, `database?`, `limit?` | destrutiva |

- `query` roda uma instrução numa sessão somente leitura. Uma instrução que
  escreve é recusada antes de chegar ao banco; a dica diz para usar `execute` ou,
  se o servidor não tem `--write`, que ele foi configurado só para leitura.
- `execute` passa por `access::decide` com `write = true` e
  `allow_production = --allow-production`. Uma leitura enviada a `execute` roda
  somente leitura, como na CLI.
- `limit` (padrão 200, entre 1 e `--max-rows`): linhas devolvidas.
- `table` aceita `schema.tabela` quando `schema` não é dado (como a CLI).
- `schema` ausente: o schema padrão da sessão (como a CLI).
- `list_connections` diz, por conexão, o que o servidor permite: `"access":
  "read"` ou `"write"` (produção sem `--allow-production` é `"read"`).

As descrições das ferramentas e as `instructions` do servidor (seção 6.4)
ensinam o agente a usar o conjunto.

### 6.3 Resultados

- Sucesso: `structuredContent` com o mesmo JSON da CLI (`--format json`) para
  aquele comando, e o mesmo JSON serializado num bloco de texto (para clientes
  que não leem `structuredContent`).
- Erro de execução (regras, banco, senha, tempo): `isError: true`, com
  `{"error": {"code", "message", "hint"}}`, os mesmos códigos da CLI. Erros de
  protocolo (ferramenta desconhecida, argumento malformado) são erros JSON-RPC
  `-32602`.
- **Teto de tamanho**: um resultado de `query`/`execute` cujo JSON passe de
  64 KiB perde linhas do fim até caber, e vem com `truncated: true`. Uma única
  linha que sozinha passe do teto ainda é devolvida (o agente vê o tamanho e
  restringe as colunas).

### 6.4 Instruções do servidor

Texto curto em `instructions`: começar por `list_connections`; explorar com
`list_schemas`/`list_tables`/`describe_table` antes de escrever SQL; uma
instrução por chamada, cada uma na sua transação; o que este servidor permite
(só leitura, ou escrita e se inclui produção); pedir só as colunas necessárias e
usar `limit`.

## 7. Sessões

- Um **cache de sessões somente leitura** por `(id da conexão, banco)`, usado
  por `list_schemas`, `list_tables`, `describe_table` e `query`. A sessão
  somente leitura envolve cada instrução em `BEGIN READ ONLY` … `ROLLBACK`
  (PostgreSQL, MySQL) ou abre o arquivo só para leitura (SQLite): não segura
  transação nem lock entre chamadas.
- Cada sessão fica atrás de um `Mutex` assíncrono: chamadas à mesma conexão e
  banco rodam uma de cada vez; conexões diferentes rodam em paralelo.
- A sessão é descartada (e a próxima chamada reconecta) quando:
  - a chamada terminou por tempo esgotado ou cancelamento (o estado da sessão
    é incerto);
  - o erro foi de conexão;
  - a configuração da conexão mudou em `connections.toml`;
  - ficou ociosa por 10 minutos.
- Uma leitura numa sessão reaproveitada que falha por conexão perdida é
  repetida **uma vez** numa sessão nova (é só leitura, repetir é seguro).
- **Escritas** (`execute` com plano de escrita) usam uma sessão nova por chamada,
  fechada no fim: a transação é da chamada, como na CLI.
- Um contexto de conexão (`ConnectContext::headless`) para o servidor inteiro:
  túneis SSH e senhas lembradas são compartilhados entre as sessões.

## 8. Senhas e conexões

- `connections.toml` é relido a cada chamada (barato): conexões criadas na TUI
  aparecem sem reiniciar o servidor. O filtro `--connections` é aplicado a cada
  leitura.
- Senha: `password::resolve` sem entrada padrão (o stdin é o protocolo):
  `DATABASETUI_PASSWORD_<NOME>` e depois o keyring, quando o modo da conexão é
  keyring. Na configuração do cliente, as variáveis vão no bloco `env` do
  servidor. Uma senha que falta dá erro `password_required` com a variável a
  definir.
- SSH: o mesmo contexto sem perguntas da CLI (agente SSH, chave sem passphrase,
  host já em `known_hosts`).

## 9. Cancelamento e tempo

- `notifications/cancelled` cancela o token do pedido; ele é o `interrupt` de
  `run_query` (o mesmo caminho do Ctrl+C da CLI). Uma escrita cancelada é
  desfeita.
- `--timeout` limita cada chamada, a conexão incluída.

## 10. Histórico

`query` e `execute` vão para o histórico da TUI com a origem nova `mcp`,
marcada `[MCP]` no Output. Recusas pelas regras não vão (como na CLI), nem as
ferramentas de estrutura. Falha ao gravar o histórico é aviso em stderr.

## 11. Mudanças no núcleo

- `headless::run`: separar a execução numa sessão já aberta (`execute_on`) de
  `run_query`, que passa a abrir a sessão e chamar `execute_on`. A CLI não muda
  de comportamento.
- `headless::access`: as dicas das recusas citam flags da CLI. O MCP troca a
  dica pelo seu próprio texto conforme o código do erro.
- `output::RunSource::Mcp` (`"mcp"`) e a marca `[MCP]` no Output.

## 12. Testes

- **Parser**: `mcp` e cada flag, `--allow-production` sem `--write`, `--max-rows
  0`, `--help`.
- **Unidade**: lista de ferramentas com e sem `--write` (snapshot `insta` dos
  nomes, descrições e esquemas), parsing dos argumentos (faltando, tipo errado,
  `limit` fora da faixa), teto de 64 KiB, filtro de conexões, `access` por
  conexão, instruções.
- **Fluxo** (`tests/mcp_flow.rs`): roda o binário com `DATABASETUI_HOME`
  temporário e um SQLite de fixtures, falando JSON-RPC em linhas. Cobre cliente
  antigo e novo, cada ferramenta, escrita recusada sem `--write`, `execute`
  ausente sem `--write`, escrita com `--write`, recusa em produção, conexão fora
  de `--connections`, erro estruturado, histórico com origem `mcp`, cancelamento
  de uma query longa seguido de outra chamada que funciona, e saída ao fechar a
  entrada.
- **Rede** (`tests/net_mcp.rs`, atrás de `DBTUI_IT`): PostgreSQL e MySQL, query e
  reaproveitamento da sessão (o `pg_backend_pid()` / `CONNECTION_ID()` é o mesmo
  em duas chamadas).
- **TUI**: `startup_bench` continua passando.

## 13. Documentação

- Página nova `docs/en/guides/mcp.md` e `docs/pt-BR/guides/mcp.md`: o que é,
  permissões, ferramentas, senhas, e como registrar em Claude Code (`claude mcp
  add`), Claude Desktop (`mcpServers`), Codex e o app do ChatGPT para desktop
  (`codex mcp add` / `~/.codex/config.toml`), Grok CLI (`grok mcp add`) e
  clientes genéricos. Aviso de que a variável de ambiente não esconde a senha do
  agente: isolamento de verdade é um usuário de banco com permissões mínimas.
- O guia da CLI aponta para o do MCP e vice-versa.
- README ("What's inside"), CHANGELOG, barra lateral do site, e a marca `[MCP]`
  no guia do Output.

## 14. Decisões tomadas pelo arquiteto (não revisadas pelo usuário)

- `rmcp` em vez de protocolo escrito à mão (seção 5).
- Escrita como ferramenta separada (`execute`), listada só com `--write`.
- `--max-rows` (padrão 1000) como teto e `limit` 200 por padrão; teto de 64 KiB
  por resultado.
- Sem conexão por URL no MCP.
- `connections.toml` relido a cada chamada.
- Sessões de leitura em cache, uma por conexão e banco, ociosas por até 10
  minutos; escrita sempre em sessão nova.
- Repetição única de leitura após conexão perdida numa sessão reaproveitada.
- Origem `mcp` no histórico.
- Aviso em stderr, sem recusar, quando a entrada é um terminal.
