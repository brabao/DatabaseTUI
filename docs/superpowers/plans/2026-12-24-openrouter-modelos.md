# OpenRouter e escolha de modelo — plano de implementação

**Goal:** usar qualquer modelo com ferramentas do OpenRouter na aba de IA, escolhido na tela.

**Architecture:** `ProviderKind` ganha `OpenRouter`; o adaptador `ai::anthropic` atende os dois
serviços (endereço, credencial, corpo e erros por tipo). `ai::openrouter` lê o catálogo.
`app::ai` guarda chave e consulta ao chaveiro por provedor, e cada conversa guarda o provedor
com que começou. `ui::modal::ai_models` é a lista.

**Spec:** docs/superpowers/specs/2026-12-24-openrouter-modelos-design.md

## Restrições

- Nenhum teste fala com uma API real; a validação real é manual, com a chave do usuário.
- A chave nunca aparece em tela, log, erro ou `Debug`.
- A Anthropic continua com os mesmos bytes no pedido (os testes de `request_body` não mudam).
- Textos em inglês e português; documentação nas duas línguas; `[Unreleased]` no CHANGELOG.

## Tarefas

- [ ] 1. `config::settings`: `ProviderKind::OpenRouter`, entrada `openrouter` embutida.
- [ ] 2. `ai::anthropic`: pedido, cabeçalhos e erros por serviço; `ProviderError::NoCredit`.
- [ ] 3. `ai::openrouter`: catálogo (leitura, filtro, recomendados, download).
- [ ] 4. `app::ai::key`: chave, chaveiro e aviso por provedor; `ai_notice_accepted_for`.
- [ ] 5. `app::ai::models` + `ui::modal::ai_models`: ação, lista, escolha, conversa por modelo.
- [ ] 6. `session`: a escolha salva e restaurada.
- [ ] 7. Documentação, site, CHANGELOG.
- [ ] 8. Verificação: fmt, clippy (com e sem `demo`), testes, doc, Rust 1.94, app real.
