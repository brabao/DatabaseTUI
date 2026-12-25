# Plano: OpenAI, xAI e Ollama na aba de IA

Design: `docs/superpowers/specs/2026-12-25-openai-xai-ollama-design.md`.

- [x] 1. `ProviderKind::{OpenAi, XAi, Ollama}`, `base_url` e entradas padrão (`config/settings.rs`)
- [x] 2. `ai/http.rs`: transporte comum; `ai/sse.rs`: quadros do stream
- [x] 3. `ai/responses`: corpo do pedido e leitor do stream, com capturas reais
- [x] 4. Erros da OpenAI, da xAI e do Ollama
- [x] 5. `ai/ollama.rs`: modelos instalados que usam ferramentas
- [x] 6. App: sem chave no Ollama, lista de modelos, aviso, falta de modelo
- [x] 7. Testes de ponta a ponta e teste no app de verdade (Responses pelo OpenRouter; Ollama local)
- [ ] 8. Documentação (en e pt-BR) e CHANGELOG
