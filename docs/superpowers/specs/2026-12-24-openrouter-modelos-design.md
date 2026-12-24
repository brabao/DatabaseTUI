# Aba de IA com OpenRouter e escolha de modelo — design curto

Data: 2026-12-24. Status: aprovado pelo usuário ("Pode continuar […] me entregue pronto").

## Intenção

A aba de IA só funciona com chave da Anthropic. O usuário quer rodar outros modelos (GPT,
Grok, Gemini…) e tem só uma chave do OpenRouter, que dá acesso a todos eles.

## Objetivos

- Segundo provedor, **OpenRouter**, com chave própria (`OPENROUTER_API_KEY` ou chaveiro).
- **Escolher o modelo na tela** ("IA: escolher modelo", na paleta e num botão da aba): lista
  com busca, contexto e preço, os recomendados primeiro. A escolha fica salva.
- A Anthropic direta continua igual e é o padrão.
- Aviso de privacidade próprio do OpenRouter em cada conexão, dizendo que os dados também vão
  para a empresa que roda o modelo.
- Falta de crédito com mensagem própria.

## Não-objetivos

- OpenAI e xAI diretas, Ollama e login com a conta do ChatGPT. Pedem um segundo formato de API
  (Responses: a OpenAI só aceita ferramentas com raciocínio nele desde o GPT-5.4, e a xAI
  descontinuou o Chat Completions). A base desta versão (chave, aviso e escolha por provedor)
  já serve para eles.
- Mostrar o custo de cada pergunta em dinheiro.

## Abordagens

1. **OpenRouter pelo formato da Anthropic, que o app já fala** (`/api/v1/messages`).
   *Escolhida:* reaproveita o corpo do pedido, o leitor do stream e as novas tentativas. Um
   teste com 11 modelos usou as ferramentas sem erro de formato em todos.
2. Adaptador Responses, para OpenRouter, OpenAI, xAI e Ollama. Mais código, e sem chaves para
   testar as APIs diretas.
3. Adaptador Chat Completions (o plano de 2026-12-06). Superado, ver acima.

## Decisões

- **Diferenças do OpenRouter no pedido:** `Authorization: Bearer`; sem o cabeçalho beta e sem
  `fallbacks` (ele recusa o valor `"default"`); `max_tokens` 16000 e não 64000, porque ele
  reserva o custo máximo da resposta e recusa (402) quando o saldo não cobre. O esforço vai
  como está: ele o adapta a cada modelo.
- **Erros do OpenRouter:** 402 é falta de crédito; 403 é uma regra da conta ou moderação e
  mostra a mensagem (não é "chave inválida").
- **Lista:** `GET /api/v1/models?supported_parameters=tools`, sem a chave, pedida ao abrir a
  lista e guardada até sair do app. Ficam de fora os modelos que não atendem por
  `/api/v1/messages` (os `:batch`). Se falhar, a lista mostra o erro e a Anthropic.
- **Recomendados:** os que acharam a causa no teste (uma soma duplicada por um `JOIN`). Os
  modelos fracos usam as ferramentas, mas respondem errado com confiança.
- **A conversa pertence ao modelo que a começou:** o raciocínio guardado é próprio de cada
  modelo. Escolher outro começa uma conversa nova na aba atual (com transação do agente
  aberta, pergunta antes); as outras abas seguem com o seu até uma conversa nova.
- **Onde fica a escolha:** em `session.toml`, não em `config.toml`, que é do usuário. Ela manda
  sobre `[ai] provider`; para voltar à Anthropic, escolhe-se a linha dela na lista.
- **Aviso:** `ai_notice_accepted` continua valendo para a Anthropic; os outros provedores
  entram em `ai_notice_accepted_for = ["openrouter"]`.
