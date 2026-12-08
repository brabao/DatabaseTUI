# Parâmetros na query — Plano

Spec: `docs/superpowers/specs/2026-12-08-parametros-design.md`. Execução inline.

1. **Lexer.** `TokenKind::Parameter` para `${…}`, `#{…}`, `:nome`, `:...nome`, `$1`, `?`
   com as regras de dialeto; testes de cada forma e dos casos que não podem virar
   parâmetro. Ajustar os `match` sobre `TokenKind` (destaque com `accent`; tratado como
   valor onde `Number` já é).
2. **`sql/params.rs`.** `ParamFormat`, `Occurrence`, `find`, `scan_run` (chaves únicas
   na ordem, `?` numerado), `substitute` com mapa de posições; testes.
3. **Config.** `[parameters]` com `formats` e listas por banco; `formats_for(DriverKind)`;
   testes de leitura e de valor inválido.
4. **Diálogo.** `Modal::Params` em `src/ui/modal/params.rs`: teclas, colar, linhas,
   cursor, botões, título e dica; i18n en/pt-BR; testes e snapshot.
5. **Execução.** `RunConsent::params`, abertura do diálogo em `run_active`, envio,
   cancelamento, carregar os valores pelas outras confirmações, memória de valores,
   `PendingStatement::origin` para a posição do erro; testes do app.
6. **Docs e verificação.** Guia do editor (en e pt-BR), referência de config,
   CHANGELOG; `cargo fmt`, `clippy -D warnings`, `test`, `doc`, `+1.94 check`.
