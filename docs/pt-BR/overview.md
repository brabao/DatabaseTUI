---
title: Visão geral
description: O que é o DatabaseTUI, o que ele faz, em quais plataformas roda e por onde começar.
---

**Uma IDE SQL completa no seu terminal.**

PostgreSQL, MySQL, MariaDB, SQLite e MongoDB — com autocomplete, planos EXPLAIN, agente de IA,
túneis SSH e modo vim.

O DatabaseTUI é um cliente de banco de dados para o terminal, escrito em Rust com
[ratatui](https://ratatui.rs). Ele tem um painel de Arquivos, um painel de Bancos (a árvore de
conexões), um painel de Saída (o histórico de execução) e uma grade de Resultado paginada em
volta de um editor SQL com abas. O binário se chama `databasetui` (durante o desenvolvimento
era `dbtui`; para continuar digitando o nome curto, `alias dbtui=databasetui`).

## O que ele faz

- Painéis e editor: executar o statement sob o cursor ou a seleção, com conexões salvas, preenchendo os parâmetros de uma query colada do código, ou só a subquery ou o CTE sob o cursor; veja o [Editor](guides/editor.md).
- Resultados: uma aba de resultado por statement, seleção de intervalo, copiar em oito formatos e exportar; veja [Resultados](guides/results.md).
- Conexões: SQLite, PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+, com TLS e cancelamento de verdade no servidor; veja [Conexões](guides/connections.md).
- MongoDB 6.0+: scripts no estilo do mongosh e [`SELECT` em SQL](guides/mongodb-sql.md) no editor, documentos na grade ou em texto Extended JSON, transações, planos de consulta e escritas que, se destrutivas, perguntam antes em produção; veja [MongoDB](guides/mongodb.md).
- Túneis SSH: alcançar um banco por um bastion ou uma cadeia deles; veja [Túneis SSH](guides/ssh-tunnels.md).
- Containers Docker: escolha um container de banco e a conexão vem preenchida, com a porta lida de novo a cada conexão; veja [Containers Docker](guides/connections.md#containers-docker).
- Transações: modo autocommit ou manual por aba, com teclas de commit e rollback; veja [Transações](guides/transactions.md).
- Segurança em produção: conexões de produção confirmam statements destrutivos; veja [Segurança em produção](guides/production-safety.md).
- Autocomplete e snippets: palavras-chave, funções, schemas, tabelas, colunas, aliases e cláusulas `JOIN … ON`, e os campos e operadores do MongoDB; veja [Autocomplete e snippets](guides/autocomplete-snippets.md).
- EXPLAIN: o plano de um statement como árvore, com `EXPLAIN ANALYZE` que sempre desfaz (no MongoDB, um explain só lê); veja [EXPLAIN](guides/explain.md).
- Formatar SQL: reorganiza o arquivo ou as linhas selecionadas, mudando só espaços e a caixa das palavras-chave; veja [Formatar SQL](guides/format-sql.md).
- Saída e sessão: histórico de execução, e abas, conexões e cursores que voltam ao reabrir o app; veja [Saída e histórico](guides/output-history.md).
- Agente de IA: pergunte sobre os seus dados em linguagem natural; ele explora o banco e roda SQL, ou scripts do MongoDB, só leitura, ou numa transação que só você confirma, no Claude, no GPT ou no Grok com a sua chave, em qualquer modelo do OpenRouter que você escolher ou num modelo local com o Ollama; veja [Agente de IA](guides/ai-agent.md).
- Modo vim: um teclado vim opcional para o editor e navegação vim nos painéis; veja [Modo vim](guides/vim-mode.md).
- Mouse: cliques, cliques duplos, arrastos e a roda nos painéis e no editor; veja [Mouse](guides/mouse.md).
- Tema: um tema truecolor com alternativa de 256 cores, um tema claro e cores próprias; veja [Tema](customization/theme.md).
- Ícones: emoji, glifos de Nerd Font ou nenhum, nas árvores, abas e botões; veja [Ícones](customization/icons.md).
- Teclas remapeáveis: mude qualquer atalho no `config.toml`; veja [Remapear teclas](customization/remapping-keys.md).
- Idiomas: a interface está em inglês e português do Brasil; veja [Idioma](customization/language.md).

## Plataformas

Os binários prontos cobrem Linux (x86_64 e aarch64, estáticos, para qualquer distribuição) e
macOS (Apple silicon e Intel). No Android ele roda no Termux. Veja [Instalação](getting-started/installation.md).

## Comece aqui

- [Instalação](getting-started/installation.md), incluindo Android (Termux).
- [Primeiros passos](getting-started/first-steps.md): rodar, abrir um banco de demonstração e enviar a primeira consulta.
- [Atalhos de teclado](reference/shortcuts.md).
- [Perguntas frequentes](faq.md).
- [Limitações conhecidas](reference/limitations.md).
