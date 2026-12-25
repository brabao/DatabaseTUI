# OpenAI, xAI e modelos locais (Ollama) na aba de IA — design curto

Data: 2026-12-25. Status: pedido pelo usuário depois da 0.17.0 ("Já podemos tratar o caso das
chaves da OpenAI, do xAI e os modelos locais?"), com autonomia para decidir o desenho.

## Intenção

Quem já paga a OpenAI ou a xAI quer usar a própria chave, sem o OpenRouter no meio. Quem não
pode mandar dados para fora quer um modelo que rode na própria máquina.

## Objetivos

- Provedores novos: **OpenAI** (`OPENAI_API_KEY`), **xAI** (`XAI_API_KEY`) e **Ollama** (sem
  chave), escolhidos na mesma lista de modelos.
- Ollama: a lista mostra os modelos instalados que sabem usar ferramentas; o endereço pode ser
  trocado (`base_url`).
- Aviso de privacidade próprio de cada provedor. O do Ollama diz para onde os dados vão.

## Não-objetivos

- LM Studio, llama.cpp e outros servidores locais: não há como testá-los aqui.
- Login com a conta do ChatGPT; listar todos os modelos da OpenAI e da xAI.

## Abordagens

1. **Um leitor novo, Responses, para OpenAI e xAI, e o formato da Anthropic para o Ollama**, que
   o fala em `/v1/messages`. *Escolhida:* um formato novo só, o recomendado pelas duas empresas.
2. Chat Completions para os três. A OpenAI não aceita nele ferramentas com raciocínio nos
   modelos atuais, e a xAI o desaconselha em conversas com ferramentas.
3. Responses também para o Ollama. Não ganha nada sobre o formato que o app já fala.

## Decisões

- **Transporte único** (`ai/http.rs`): conexão, chave, novas tentativas e erros valem para os
  dois formatos; muda o caminho, o corpo e o leitor do stream.
- **Responses sem guardar nada no servidor:** `store: false`, e o raciocínio volta cifrado
  (`reasoning.encrypted_content`). Os itens da resposta são reenviados como vieram.
- **Resumo do raciocínio:** a OpenAI o recusa a organizações não verificadas; nesse caso o
  pedido é refeito sem ele.
- **Esforço:** a xAI não tem `max`; vira `xhigh`.
- **Erros:** na OpenAI, falta de crédito é um 429 (`insufficient_quota`), que não se repete; na
  xAI, um 403 que fala em créditos, e a chave errada é um 400.
- **Lista:** OpenAI e xAI entram com os modelos que foram bem nos testes pelo OpenRouter
  (`gpt-6.2-sol`, `gpt-6-luna`, `grok-4.7`); outro modelo se põe no `config.toml`.
- **Ollama:** não há modelo padrão (depende do que está instalado). Espera de até 10 minutos
  por bytes, porque um modelo local pode demorar a ler a pergunta. Se ele não está rodando, a
  lista só diz isso a quem já o usa.
- **Teste sem as chaves diretas:** o formato Responses foi testado de verdade pelo OpenRouter,
  que o serve com os mesmos modelos. As APIs diretas ficam só com testes automáticos.
- **Modo no prompt do sistema:** o GPT-6.2 Sol dava mais peso ao "modo Leitura" do prompt do que
  ao aviso de troca, e seguia em Leitura (0 de 6; com o prompt dizendo que aquele é só o modo
  inicial, 6 de 6). A correção vale para todos os provedores.
- **Contexto do Ollama:** com 4 mil tokens cabem uma ou duas perguntas; acima disso o servidor
  recusa com uma mensagem clara. A documentação ensina a aumentar.
