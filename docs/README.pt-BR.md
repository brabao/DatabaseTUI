# DatabaseTUI

Um cliente de banco de dados rápido para o terminal, com fluxo de trabalho parecido com
o DataGrip, escrito em Rust com [ratatui](https://ratatui.rs). O binário se chama `dbtui`.

> **Status: em desenvolvimento inicial — marco M1 (SQLite).** A fundação funciona
> ponta a ponta, somente com SQLite.

Disponível agora (M1): painéis Arquivos, Bancos (árvore de conexões), Saída (histórico
de execução) e grade de Resultado paginada; abas de editor SQL; executar o statement
sob o cursor ou a seleção; conexões salvas.

Em breve: PostgreSQL, MySQL e MariaDB, teclado vim, túnel SSH, autocomplete e snippets.
Veja o roteiro abaixo.

Também disponível em: [English](../README.md).

## Uso

```sh
cargo run --release
# ou: cargo build --release && ./target/release/dbtui
```

Para experimentar com dados de exemplo, crie um banco SQLite de demonstração (50 clientes,
1200 pedidos) e adicione-o no painel Bancos com `a` (o caminho pode começar com `~`;
caminhos relativos são resolvidos a partir do diretório atual):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # usa o sqlite3, ou `cargo run --example demo_db` se não houver
```

Depois pressione `F6` para escolher essa conexão na aba atual, digite
`select * from orders;` e pressione `F5`.

### Atalhos de teclado

| Tecla | Ação |
|---|---|
| `F5 / Ctrl+Enter` | Executar |
| `F9` | Cancelar execução |
| `F6` | Escolher conexão |
| `Ctrl+T` | Novo console |
| `Ctrl+W` | Fechar aba |
| `Ctrl+PgDn` | Próxima aba |
| `Ctrl+PgUp` | Aba anterior |
| `Ctrl+S` | Salvar |
| `Ctrl+Q` | Sair |
| `F12 / ?` | Ajuda |
| `F1 / Alt+1` | Arquivos: mostrar, focar, ocultar |
| `F2 / Alt+2` | Bancos: mostrar, focar, ocultar |
| `F3 / Alt+3` | Resultado: mostrar, focar, ocultar |
| `F4 / Alt+4` | Saída: mostrar, focar, ocultar |
| `F11 / Alt+m` | Editor em tela cheia |
| `Tab / Shift+Tab` | Mudar foco (fora do editor) |
| `Alt+←→↑↓` | Mover foco |
| `Esc` | Voltar ao editor |

`F1`–`F4` (ou `Alt+1`–`Alt+4`) mostram e focam um painel oculto, focam um painel visível e
ocultam o painel quando ele já está em foco. Resultado e Saída dividem o painel inferior.

Teclas locais de cada painel (também listadas na ajuda, `F12`):

- **Arquivos:** `a` novo arquivo, `A` nova pasta, `r` renomear, `d` excluir, `Enter`/`→` abrir
  ou expandir, `←` recolher.
- **Bancos:** `a` adicionar conexão, `e` editar, `d` excluir, `R` recarregar; `Enter` expande um nó.
- **Saída:** `f` filtrar (todas as conexões ou a da aba atual), `Enter` reabrir a entrada.

A Saída registra um `SELECT` grande na primeira página como `500+ linhas` (como no
DataGrip); o título da grade de Resultado mostra a contagem completa depois que todas as
páginas forem carregadas (role até o fim, por exemplo com `Ctrl+End`).

### Limitações conhecidas

- Os statements são separados por `;` e linhas em branco, sem um parser SQL completo;
  por isso o corpo de um `CREATE TRIGGER ... BEGIN ...; END` (ou qualquer statement com
  `;` ou linha em branco) é dividido em pedaços inválidos.
- Quando uma seleção executa vários statements, um `SELECT` que não é o último para na
  primeira página de 500 linhas (registrado como `500+ linhas`) para não segurar os
  seguintes; execute-o sozinho para percorrer todas as linhas. Escritas com `RETURNING`
  sempre vão até o fim.

### Idioma

A interface existe em inglês e português do Brasil. O idioma vem de `language = "en"` ou
`"pt-BR"` no `config.toml`; sem isso, `LANG`/`LC_ALL` começando com `pt` escolhe português
e qualquer outro valor, inglês.

### Arquivos e dados

| Caminho | Conteúdo |
|---|---|
| `~/.config/databasetui/config.toml` | configurações (ex.: `language`) |
| `~/.config/databasetui/connections.toml` | conexões salvas (nunca contém senhas) |
| `~/.local/share/databasetui/workspace/` | seus arquivos SQL |
| `~/.local/share/databasetui/history.sqlite` | histórico de execução (modo 0600, últimas 5.000 entradas) |

Defina `DATABASETUI_HOME=<dir>` para usar `<dir>/config` e `<dir>/data`.

## Roteiro

Detalhes em [docs/superpowers/plans/2026-11-28-roadmap.md](superpowers/plans/2026-11-28-roadmap.md).

| Marco | Objetivo |
|---|---|
| M1 | Fundação e SQLite ponta a ponta: painéis, abas de editor, executar o statement sob o cursor, grade paginada, histórico |
| M2 | Produtividade de editor e resultado: copiar/exportar, buscar/substituir, paleta de comandos, restaurar sessão |
| M3 | Modo vim |
| M4 | PostgreSQL, MySQL e MariaDB |
| M5 | Túnel SSH |
| M6 | Autocomplete e snippets |
| M7 | EXPLAIN e formatação de SQL |
| M8 | Polimento: mouse, temas, atalhos remapeáveis, empacotamento |

## Compilar e testar

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Veja [CONTRIBUTING.md](../CONTRIBUTING.md) e [ARCHITECTURE.md](ARCHITECTURE.md) (em inglês).

## Licença

Licenciado sob [Apache License 2.0](../LICENSE-APACHE) ou [licença MIT](../LICENSE-MIT),
à sua escolha.
