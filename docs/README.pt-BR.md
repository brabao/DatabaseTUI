# DatabaseTUI

Um cliente de banco de dados rápido para o terminal, com fluxo de trabalho parecido com
o DataGrip, escrito em Rust com [ratatui](https://ratatui.rs). O binário se chama `dbtui`.

> **Status: em desenvolvimento inicial.** Ainda não há nada utilizável.

Recursos planejados: abas de editor SQL com teclado padrão ou vim, grade de resultados
com paginação, árvore de bancos, histórico de execução e suporte a SQLite, PostgreSQL,
MySQL e MariaDB.

Também disponível em: [English](../README.md).

## Roteiro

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
