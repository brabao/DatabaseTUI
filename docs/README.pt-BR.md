<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="../assets/brand/logo-wordmark-light.svg">
    <img src="../assets/brand/logo-wordmark.svg" alt="DatabaseTUI" width="480">
  </picture>
</p>

<p align="center"><strong>Uma IDE SQL completa no seu terminal, uma CLI para os seus scripts e um
servidor MCP para a sua IA.</strong></p>

<p align="center">
PostgreSQL, MySQL, MariaDB, SQLite e MongoDB, num binário só: <code>databasetui</code>.
</p>

<p align="center">
  <a href="https://github.com/brabao/DatabaseTUI/actions/workflows/ci.yml"><img src="https://github.com/brabao/DatabaseTUI/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/brabao/DatabaseTUI/releases/latest"><img src="https://img.shields.io/github/v/release/brabao/DatabaseTUI" alt="Último release"></a>
  <a href="#licença"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="Licença: MIT ou Apache-2.0"></a>
</p>

Também disponível em: [English](../README.md).

## Três jeitos de usar

### TUI: uma IDE SQL no terminal

PostgreSQL, MySQL, MariaDB, SQLite e MongoDB — com agente de IA, autocomplete, planos EXPLAIN,
túneis SSH e modo vim. Um editor SQL com abas, cercado por um painel de Arquivos, um painel de
Bancos (a árvore de conexões), um painel de Saída (o histórico de execução) e uma grade de
Resultado paginada. [Visão geral](pt-BR/overview.md)

![A IDE SQL: uma consulta no editor, o autocomplete de nomes de tabela e o plano de um EXPLAIN ANALYZE](media/overview.gif)

### CLI: pronta para os seus scripts

`connections`, `tables`, `describe` e `query` — só leitura por padrão, com saída em JSON,
Markdown ou CSV para o shell, o CI e os agentes. Usa as conexões que você salvou na TUI.
[Linha de comando](pt-BR/guides/cli.md)

```sh
databasetui query -c vendas "select * from pedidos where id = 42"
```

![A CLI: a lista de tabelas, uma consulta de um arquivo em Markdown e um delete recusado, porque a CLI é só leitura por padrão](media/cli.gif)

### MCP: um servidor para a sua IA

Claude, Codex, ChatGPT e Grok consultam as suas conexões salvas — escrita só se você permitir,
aprovada uma a uma. Roda local, pela entrada e saída padrão.
[Servidor MCP](pt-BR/guides/mcp.md)

```sh
claude mcp add databasetui -- databasetui mcp
```

![Um agente de IA com o servidor MCP: lista as tabelas, pergunta pelos maiores clientes e pede aprovação antes de gravar uma nota num pedido](media/mcp.gif)

## MongoDB

Uma conexão MongoDB fala JavaScript no estilo do mongosh: `db.orders.find({status: "paid"})`
no editor, os documentos na grade ou em texto Extended JSON, os campos e índices de cada
coleção na árvore de Bancos, e os mesmos scripts pela linha de comando e pelo MCP. O
autocomplete conhece os campos e os operadores `$`, `Ctrl+E` mostra o plano de uma consulta, e o
agente de IA também funciona nela. Num replica set, o que você escreve pode esperar numa
transação até o seu commit. Em produção a TUI pergunta antes de uma operação que apaga ou
esvazia algo, e a linha de comando e o MCP só escrevem quando você permite. Se você
conhece SQL, escreva um `SELECT`: ele roda como um `aggregate`, e um comando mostra o JavaScript
dele. MongoDB 6.0 ou mais novo, com `mongodb+srv://` e túneis SSH.
[MongoDB](pt-BR/guides/mongodb.md), [SQL no MongoDB](pt-BR/guides/mongodb-sql.md)

![Uma conexão MongoDB: os campos e índices de uma coleção na árvore, um find completado e rodado na grade, os documentos em texto e uma contagem pela linha de comando](media/mongodb.gif)

## O que tem

- **Editor:** abas e consoles, executar o statement sob o cursor ou a seleção, parâmetros na query (`${id}`, `:name`, `$1`, `?`) pedidos ao executar uma query colada do código, executar só a subquery ou o CTE sob o cursor, buscar e substituir, uma paleta de comandos. [Editor](pt-BR/guides/editor.md)
- **Resultados:** uma aba de resultado por statement, seleção de intervalo, copiar em oito formatos e exportar. [Resultados](pt-BR/guides/results.md)
- **Conexões:** SQLite, PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+, com TLS e cancelamento de verdade no servidor. [Conexões](pt-BR/guides/connections.md)
- **MongoDB:** MongoDB 6.0+ com scripts no estilo do mongosh, `SELECT` em SQL, documentos na grade ou em texto Extended JSON, transações, planos de consulta e escritas que, se destrutivas, perguntam antes em produção. [MongoDB](pt-BR/guides/mongodb.md), [SQL no MongoDB](pt-BR/guides/mongodb-sql.md)
- **Túneis SSH:** alcançar um banco por um bastion ou uma cadeia deles. [Túneis SSH](pt-BR/guides/ssh-tunnels.md)
- **Containers Docker:** escolha um container PostgreSQL, MySQL, MariaDB ou MongoDB e a conexão vem preenchida; a porta publicada é lida de novo a cada conexão. [Containers Docker](pt-BR/guides/connections.md#containers-docker)
- **Transações:** modo autocommit ou manual por aba, com teclas de commit e rollback. [Transações](pt-BR/guides/transactions.md)
- **Segurança em produção:** conexões de produção confirmam statements destrutivos. [Segurança em produção](pt-BR/guides/production-safety.md)
- **Autocomplete e snippets:** palavras-chave, funções, schemas, tabelas, colunas, aliases e cláusulas `JOIN … ON`, e os campos e operadores do MongoDB. [Autocomplete e snippets](pt-BR/guides/autocomplete-snippets.md)
- **EXPLAIN:** o plano de um statement como árvore, com `EXPLAIN ANALYZE` que sempre desfaz (no MongoDB, um explain só lê). [EXPLAIN](pt-BR/guides/explain.md)
- **Formatar SQL:** reorganiza o arquivo ou as linhas selecionadas, mudando só espaços e a caixa das palavras-chave. [Formatar SQL](pt-BR/guides/format-sql.md)
- **Saída e sessão:** histórico de execução, e abas, conexões e cursores que voltam ao reabrir o app. [Saída e histórico](pt-BR/guides/output-history.md)
- **Agente de IA:** pergunte sobre os seus dados em linguagem natural; o agente explora o banco e roda SQL, ou scripts do MongoDB, só leitura, ou numa transação que só você confirma. Roda no Claude, no GPT ou no Grok com a sua chave, em centenas de modelos pelo OpenRouter ou num modelo local com o Ollama. [Agente de IA](pt-BR/guides/ai-agent.md)
- **Linha de comando e agentes de IA:** `databasetui query -c <conexão> "select …"` e `connections`, `tables`, `describe`, só leitura por padrão, JSON para agentes. [Linha de comando](pt-BR/guides/cli.md)
- **Servidor MCP:** `databasetui mcp` serve as suas conexões salvas ao Claude, Codex, ChatGPT, Grok e outros clientes MCP; escrita só se você permitir. [Servidor MCP](pt-BR/guides/mcp.md)
- **Modo vim e mouse:** um teclado vim opcional para o editor, com navegação vim nos painéis; cliques, arrastos e a roda nos painéis e no editor. [Modo vim](pt-BR/guides/vim-mode.md), [Mouse](pt-BR/guides/mouse.md)
- **Personalização:** temas escuro e claro com cores próprias, teclas remapeáveis, inglês e português do Brasil. [Tema](pt-BR/customization/theme.md), [Remapear teclas](pt-BR/customization/remapping-keys.md), [Idioma](pt-BR/customization/language.md)

## Instalar

Linux (x86_64 e aarch64, estáticos, para qualquer distribuição) e macOS (Apple silicon e
Intel); no Android ele roda no Termux. O instalador escolhe o binário da sua máquina, confere o
SHA-256 e copia o `databasetui` para `~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
```

Ele se mantém atualizado: as versões novas são instaladas em segundo plano e a barra de status
pede para reiniciar. Outras pastas e versões, atualizações, verificar um release, compilar do
código-fonte, Termux e desinstalar: [Instalação](pt-BR/getting-started/installation.md).

## Primeiros passos

1. Rode `databasetui`.
2. Aperte `F2` para mostrar e focar o painel Bancos, e então `a` para adicionar uma conexão.
3. Aperte `F6` para escolher essa conexão para a aba atual.
4. Digite `select * from orders;` (ou qualquer consulta) e aperte `F5` para executar o statement sob o cursor.
5. Aperte `F12` para abrir a ajuda com os atalhos.

Um banco de demonstração e um servidor no Docker para experimentar: [Primeiros passos](pt-BR/getting-started/first-steps.md).

## Documentação

Uma página por assunto, em [docs/pt-BR](pt-BR/) (em inglês em [docs/en](en/)), também
publicada em <https://brabao.github.io/DatabaseTUI/pt-br/>. Os arquivos de um release trazem só o
README em inglês, então leia as páginas lá.

**Começar**

- [Visão geral](pt-BR/overview.md) — o que é o DatabaseTUI, o que ele faz e em quais plataformas roda.
- [Instalação](pt-BR/getting-started/installation.md) — o instalador de uma linha, verificar um release, compilar do código-fonte, Termux, desinstalar.
- [Primeiros passos](pt-BR/getting-started/first-steps.md) — rodar, abrir um banco SQLite de demonstração, enviar a primeira consulta, subir um banco de rede com Docker.
- [Perguntas frequentes](pt-BR/faq.md) — senhas, cores no tmux e no SSH, `Ctrl+Alt+L` no KDE, só teclado ou só mouse, desinstalação, idioma, onde ficam os arquivos, modelos, custo e privacidade da aba IA.

**Guias**

- [Conexões](pt-BR/guides/connections.md) — SQLite, PostgreSQL, MySQL, MariaDB e MongoDB: o formulário de conexão, TLS, senhas, testar uma conexão.
- [MongoDB](pt-BR/guides/mongodb.md) — conectar com uma URI ou pelo Atlas, os métodos do shell, documentos em grade ou texto, transações, planos de consulta, o agente de IA, o que pode rodar, a linha de comando e o MCP.
- [SQL no MongoDB](pt-BR/guides/mongodb-sql.md) — o que um `SELECT` pode ter no MongoDB, o JavaScript dele e o que é diferente de um banco SQL.
- [Túneis SSH](pt-BR/guides/ssh-tunnels.md) — alcançar um banco por um bastion com o cliente SSH embutido.
- [Transações](pt-BR/guides/transactions.md) — modos autocommit e manual, commit, rollback e fechar com transação aberta.
- [Segurança em produção](pt-BR/guides/production-safety.md) — marcar conexões como de produção e ver onde os erros aconteceram.
- [Editor](pt-BR/guides/editor.md) — abas, execução de statements, parâmetros na query, executar parte do statement, buscar e substituir, paleta de comandos, sessão e rascunhos.
- [Autocomplete e snippets](pt-BR/guides/autocomplete-snippets.md) — o que é sugerido e quando, e snippets, embutidos e os seus.
- [Resultados](pt-BR/guides/results.md) — abas de resultado, seleção, copiar e exportar, filtrar e buscar, o visualizador de valor.
- [EXPLAIN](pt-BR/guides/explain.md) — planos de consulta como árvore, e `EXPLAIN ANALYZE` que desfaz (no MongoDB, ele só lê).
- [Formatar SQL](pt-BR/guides/format-sql.md) — reorganizar o SQL sem mudar o que ele significa.
- [Saída e histórico](pt-BR/guides/output-history.md) — cada execução registrada, com contagem de linhas, filtros e busca.
- [Agente de IA](pt-BR/guides/ai-agent.md) — a aba IA: a chave de API, a escolha do modelo (Anthropic, OpenAI, xAI, OpenRouter ou um local com o Ollama), os modos Leitura e Livre, o que vai para o provedor e os limites.
- [Linha de comando e agentes de IA](pt-BR/guides/cli.md) — os comandos da CLI, as regras de acesso, senhas pelo ambiente, formatos de saída e códigos de saída.
- [Servidor MCP](pt-BR/guides/mcp.md) — registrar o `databasetui mcp` num cliente MCP, as permissões, as ferramentas e as senhas.
- [Modo vim](pt-BR/guides/vim-mode.md) — o teclado vim e o que ele suporta.
- [Mouse](pt-BR/guides/mouse.md) — o que o mouse faz nos painéis e no editor.

**Personalização**

- [Tema](pt-BR/customization/theme.md) — a paleta escura ou clara, o modo de cor e cores individuais.
- [Remapear teclas](pt-BR/customization/remapping-keys.md) — troque qualquer atalho no `config.toml`; a lista de nomes configuráveis.
- [Idioma](pt-BR/customization/language.md) — inglês ou português do Brasil, e como o idioma é escolhido.

**Referência**

- [Atalhos de teclado](pt-BR/reference/shortcuts.md) — todas as teclas padrão, por painel, com as teclas do vim e do autocomplete.
- [Configuração](pt-BR/reference/config.md) — todas as chaves do `config.toml`, mais `snippets.toml` e `connections.toml`.
- [Arquivos e dados](pt-BR/reference/files-and-data.md) — onde ficam configurações, conexões, workspace, histórico e sessão.
- [Limitações conhecidas](pt-BR/reference/limitations.md) — o que o databasetui não faz.

## Site

A mesma documentação está publicada em <https://brabao.github.io/DatabaseTUI/pt-br/>.

## Contribuir

Como compilar, testar e as convenções do projeto estão no [CONTRIBUTING.md](../CONTRIBUTING.md)
(em inglês); a organização do código, no [ARCHITECTURE.md](ARCHITECTURE.md) (em inglês). As
mudanças ficam no [CHANGELOG.md](../CHANGELOG.md), e relatos de segurança seguem o
[SECURITY.md](../SECURITY.md).

## Licença

Licenciado sob [Apache License 2.0](../LICENSE-APACHE) ou [licença MIT](../LICENSE-MIT),
à sua escolha.
