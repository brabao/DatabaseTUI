# Site: demos regravadas com botões e destaque para o agente de IA — design

Data: 2026-12-07. Branch: `claude/gifted-keller-i2cesd` (antes do PR dos botões clicáveis).

## 1. Intenção

Duas coisas, antes de abrir o PR dos botões clicáveis:

1. **Regravar todas as imagens e vídeos do site e da documentação** para que mostrem os botões
   novos (eles vêm ligados por padrão).
2. **Dar ênfase ao agente de IA.** Segundo o dono do projeto, a IA "é um grande diferencial que
   outros projetos não têm", e hoje a página "ficou bem vaga": a IA é a 11ª de 22
   funcionalidades da landing, com o mesmo cartão de texto curto das outras, um trecho de
   `config.toml` e nenhum vídeo.

O roteiro que vende a IA, escolhido com o dono: **analisar uma query lenta e indicar índices de
performance**. O visitante deve sair pensando "isso os outros não têm" porque vê três coisas:

- a IA **roda consultas de verdade** no banco e mostra cada uma (uma linha por chamada);
- ela **prova** a melhoria medindo antes e depois (`EXPLAIN ANALYZE`);
- **nada vira permanente sem você**: a mudança fica numa transação que só você confirma.

## 2. Objetivos, não-objetivos e anti-objetivos

Objetivos

- Um vídeo novo, `ai`, com o roteiro da seção 4, em todos os formatos das outras demos (GIF e PNG
  em `docs/media/`, WebM e MP4 em `site/public/media/`).
- A IA ganha uma seção própria e grande na landing (en e pt-BR), logo depois da abertura, com
  esse vídeo, os três pontos acima e a parte de segurança.
- As 19 demos existentes regravadas mostrando os botões; as demos `overview` e `mouse` mostram
  cliques em botões.
- O guia `docs/{en,pt-BR}/guides/ai-agent.md` ganha o GIF no topo, como os outros guias.

Não-objetivos

- Nenhuma mudança no comportamento do agente de IA nem na interface do app.
- Nenhuma opção pública de endereço de API (`base_url`) no config. Se um dia houver suporte a
  gateway/proxy corporativo, será uma funcionalidade própria, desenhada para isso.
- Não regravar com um modelo real agora: o dono não tem uma chave no momento.

Anti-objetivos (seria um fracasso mesmo funcionando)

- **O binário que os usuários baixam ganhar um redirecionamento de API**, mesmo escondido.
- **Números inventados no vídeo.** Só a fala do modelo e as consultas que ele pede são
  roteirizadas; os resultados, os planos e os tempos vêm do Postgres de demonstração, de
  verdade.
- O vídeo da IA quebrar a cada regravação (tempos de espera do VHS dependentes de resposta
  variável).
- Outras demos mudarem de conteúdo por causa dos dados extras do roteiro da IA (além dos
  botões, que é a mudança desejada).
- A landing perder a verificação automática (`check-features`, `check-landing`, links).

## 3. Abordagens consideradas

Como o vídeo obtém respostas de um modelo:

| | Abordagem | Troca |
|---|---|---|
| **A (escolhida)** | Gravar uma conversa real uma vez e **reproduzi-la** com um servidor local nas gravações seguintes. | Honesto e reproduzível; precisa de uma chave uma vez e de o app aceitar outro endereço de API na gravação. |
| B | Chave real a cada gravação. | A resposta e o tempo mudam; o roteiro VHS (esperas fixas) quebra fácil; precisa de segredo no workflow. |
| C | Respostas escritas à mão. | Reproduzível e sem chave, mas encenado. |

O dono escolheu **A** e, por não ter chave agora, pediu para **simular**: a infraestrutura de
reprodução de A é construída já, alimentada por um roteiro escrito à mão (o conteúdo de C). Quando
houver chave, captura-se uma conversa real no mesmo formato, troca-se o arquivo e regrava-se.

Como o app fala com o servidor local:

| | Abordagem | Troca |
|---|---|---|
| **1 (escolhida)** | Feature de compilação `demo`: só com ela o app lê uma variável de ambiente com o endereço da API. Só `scripts/demos.sh` compila com ela. | O binário de release não muda; a gravação usa um binário que difere só nisso. |
| 2 | Opção pública `base_url` no config. | Vira funcionalidade com suporte e manda a chave a qualquer endereço configurado. |
| 3 | Variável de ambiente sempre ativa. | Redirecionamento escondido no binário de produção. |

O dono escolheu **1**.

## 4. O roteiro do vídeo `ai`

Conexão `shop` (Postgres `pg18` de `compose.yaml`), tela 1280x720 como as outras tapes (o que dá
cerca de 120+ colunas: a barra do editor mostra rótulos com teclas).

| # | Cena | O que aparece |
|---|---|---|
| 1 | Pergunta | Uma query de relatório aberta no editor; `Alt+5` (ou clique no título da aba IA) abre a aba IA; o aviso do que sai da máquina é aceito; digita-se algo como "Por que essa query está lenta? Sugira índices." |
| 2 | Investigação | Uma linha por chamada: `describe_table` da tabela, depois `EXPLAIN ANALYZE` da query: **Seq Scan** e o tempo real. |
| 3 | Diagnóstico | O texto do agente explica a varredura completa e propõe um índice específico (coluna(s) e motivo). |
| 4 | Modo Livre | Clique no botão de modo (`[Read-only Ctrl+L]` na interface em inglês) → `● Free`; pede-se algo como "go ahead, create it". |
| 5 | Prova | `CREATE INDEX …` (ok), de novo `EXPLAIN ANALYZE`: **Index Scan** (ou Bitmap) e o tempo real, bem menor. O agente resume o antes e depois com os números que recebeu. |
| 6 | Você decide | Cabeçalho `● Free · transaction open (1 change)`; clique em `[Commit F7]`. |

O texto da pergunta e as falas seguem o idioma das demos atuais (as tapes rodam com `LANG=C.UTF-8`,
interface em inglês); a pergunta e as falas ficam em inglês, como o resto das gravações.

Dados: a query precisa ser lenta o bastante para a diferença ser visível em milissegundos
(dezenas de ms antes, frações de ms depois). Com 20 mil pedidos, uma varredura leva poucos ms;
o roteiro usa uma tabela maior criada **só para esta demo** (ver 5.3).

## 5. Partes

### 5.1 Feature `demo` no app

- `Cargo.toml`: feature `demo`, fora de `default`.
- Com `demo`, o provedor Anthropic usa como endereço da API o valor de uma variável de ambiente
  (nome sugerido `DATABASETUI_DEMO_AI_URL`) quando ela está definida, via o
  `with_base_url` que já existe em `src/ai/anthropic/http.rs`. Sem a feature, o código não
  existe no binário (`#[cfg(feature = "demo")]`).
- A chave continua obrigatória como hoje; a gravação usa uma chave falsa em
  `ANTHROPIC_API_KEY` (o servidor local a ignora).
- CI: o build/clippy deve cobrir também `--features demo` (para o código sob `cfg` não
  apodrecer), e um teste garante que sem a feature a variável não tem efeito.

### 5.2 Servidor de reprodução

- `demos/ai_replay.py` (Python 3 só com biblioteca padrão, como `demos/keys.py`): um servidor
  HTTP local que responde a `POST /v1/messages` com as respostas de um arquivo de roteiro, em
  ordem, no mesmo formato de streaming (SSE) da API da Anthropic que `http.rs` lê.
- O roteiro (`demos/ai/<nome>.json` ou similar) é a lista de respostas do modelo, uma por
  requisição: texto, resumo de raciocínio se houver, e chamadas de ferramenta (nome e
  argumentos). Os resultados das ferramentas **não** estão no roteiro: o app executa as
  chamadas no banco de verdade e os envia; o servidor os ignora (pode registrá-los em log para
  conferência).
- O texto é transmitido em pedaços com um pequeno atraso fixo, para o vídeo mostrar o
  streaming como na vida real e com tempo determinístico.
- Formato pensado para a captura futura: um modo de gravação (proxy para a API real que salva
  as respostas no mesmo formato) é desejável, mas pode ficar para quando houver chave; o
  formato do roteiro é o contrato entre os dois.
- Requisição fora do roteiro (mais requisições que respostas) responde com erro claro, para a
  gravação falhar visivelmente em vez de travar.
- **Números nas falas (decisão minha):** a fala do agente que resume o antes e depois usa
  números reais. O roteiro tem marcadores (ex.: `{{exec_ms:1}}`, o `Execution Time` do 1º
  resultado de `EXPLAIN ANALYZE` que o app enviou) que o servidor preenche com os valores dos
  resultados de ferramenta recebidos naquela conversa. Isso vale também para uma conversa real
  capturada no futuro: na reprodução, os números da captura estariam velhos, então a captura é
  convertida para o mesmo formato com marcadores. Nenhum número literal de tempo ou de plano
  fica no texto do roteiro.
- **Conferência do roteiro (decisão minha):** o servidor confere o formato do que recebe nos
  pontos-chave (o 1º plano contém `Seq Scan`; o 2º contém `Index Scan` ou `Bitmap`); se não
  bater, responde com erro e a gravação falha. Seed e query são ajustados até isso valer de
  forma estável.

### 5.3 Dados da demo da IA

- Um seed extra (ex.: `demos/seed/ai.sql`) cria a tabela grande do roteiro (ordem de centenas de
  milhares a 1 milhão de linhas, gerada com `setseed`, sem o índice que o agente vai sugerir)
  e roda `ANALYZE`.
- Ele só existe durante a gravação da `ai`: nenhuma outra demo pode mostrar essa tabela (a
  árvore de bancos, o autocomplete e o overview não podem mudar por causa dela). O mecanismo
  (aplicar antes da tape `ai` e remover depois, ou outra forma) fica com o builder.
- O índice criado e confirmado na gravação também não pode sobrar para as demos seguintes.

### 5.4 `scripts/demos.sh`, a tape e o workflow

- O script compila o binário de gravação com `--features demo`.
- Uma tape `demos/ai.tape` com cabeçalho de necessidades (ex.: `# needs: pg18` e uma marca para
  o seed da IA e o servidor de reprodução); o script sobe o servidor antes e o derruba depois.
- `demos/README.md` documenta a tape, o servidor, o formato do roteiro e como trocar o roteiro
  simulado por uma captura real.
- O workflow **Demos** continua funcionando sem segredos.

### 5.5 Regravação das 19 demos

- Todas regravadas com o binário atual (botões ligados por padrão).
- O PNG (pôster) da `ai` é o momento depois do segundo `EXPLAIN ANALYZE`, com o resumo antes/depois
  do agente e o cabeçalho `● Free · transaction open (1 change)` visíveis (decisão minha).
- Teclas e cliques que o VHS não envia passam por `demos/keys.py`, que já faz teclas de função e
  eventos de mouse por coordenada (`Ctrl+] m…`); as coordenadas são as da tela 1280x720 fixa.
- `overview` (o vídeo da abertura) e `mouse` passam a mostrar cliques em botões (ex.: `[▶
  Executar F5]`, exportar, `+` de nova aba ou nova conexão). As outras continuam pelo teclado;
  os botões aparecem naturalmente.
- Os textos que descrevem as demos (o `heroVideo` de `site/src/i18n/landing.ts`, os `alt` dos
  GIFs nos guias) são revistos se a cena mudar.

### 5.6 Landing: seção de destaque da IA

Layout, de cima para baixo:

```
Hero (abertura, vídeo overview)
── NOVO: destaque da IA ─────────────────────────────────────
  -- diferencial                       (eyebrow)
  Título curto + frase de apoio
  [ vídeo ai, grande ]
  3 cartões: Roda de verdade · Prova com números · Você decide
  Faixa de segurança: modo Leitura garantido pelo banco ·
    aviso do que sai da sua máquina · chave nunca em arquivo
  Link para o guia do agente de IA
─────────────────────────────────────────────────────────────
Parede de funcionalidades (22, a da IA aponta para o destaque)
Seções por funcionalidade (sem a seção comum da IA)
Plataformas · Instalação
```

- Um componente novo (ex.: `AiSpotlight.astro`) com textos en e pt-BR em
  `src/i18n/landing.ts` ou nos dados de `features.ts`; os fatos vêm do guia
  `docs/*/guides/ai-agent.md`, como o resto da landing.
- A abertura continua com o vídeo `overview`.
- A entrada `ai-agent` de `features.ts` continua na parede (contagem e ordem), com o vídeo `ai`;
  o cartão dela leva ao destaque. A seção comum por funcionalidade da IA **deixa de existir**
  (o destaque a substitui); as verificações tratam a `ai-agent` como a funcionalidade em
  destaque em vez de exigir uma seção comum para ela.
- `check-features.mjs` e `check-landing.mjs` passam a cobrir o destaque (vídeo presente, textos
  nos dois idiomas, âncora alcançável).
- Minha proposta (ajustável pelo dono): a frase de apoio da abertura (`subtagline` em
  `src/i18n.ts`) passa a citar o agente de IA.

### 5.7 Documentação

- `docs/{en,pt-BR}/guides/ai-agent.md`: o GIF `ai` logo após o título, como os outros guias.
- `CHANGELOG.md`: a demo nova e o destaque no site.

## 6. Restrições

- Rust MSRV 1.94; código, comentários e commits em inglês; textos da interface via `i18n::Msg`
  (aqui não deve haver texto de interface novo).
- Site: Astro/Starlight existente, Node 22.18+; textos da landing nos dois idiomas; fatos
  conferidos com a documentação.
- Gravação: VHS 0.12 + ttyd + ffmpeg + Docker (`pg18`). Este container não tem `vhs`/`ttyd` e o
  daemon do Docker está parado. Ordem (decisão minha): 1) instalar VHS/ttyd e subir o Docker
  aqui e gravar localmente, o que permite ajustar os tempos da tape `ai` rápido; 2) se não der,
  disparar o workflow **Demos** no branch de trabalho pela API do GitHub, baixar o artefato e
  commitar os arquivos; 3) se nem isso for possível, entregar tapes e infraestrutura prontas e
  dizer ao dono que falta só rodar a gravação.
- Arquivos gerados são commitados (`docs/media/`, `site/public/media/`), como hoje.
- Commits com os trailers do projeto; push só no branch de trabalho; sem PR até o dono pedir.

## 7. Decisões que ficam com o builder

- O nome exato da variável de ambiente e do arquivo de roteiro.
- A query do roteiro, a tabela grande e o índice sugerido (desde que a diferença antes/depois
  seja real e clara).
- O mecanismo para que os dados da IA não apareçam em outras demos.
- As falas do roteiro (curtas, plausíveis para o modelo configurado, em inglês).
- O desenho visual da seção de destaque dentro do estilo atual da landing.

## 8. Testes e verificação

- `cargo test` (sem feature) verde; `cargo clippy --all-targets --features demo -- -D warnings`
  verde.
- Teste do servidor de reprodução (Python, sem rede externa) ou teste de integração em Rust que
  sobe um servidor local com uma resposta de roteiro e confere que o agente a consome.
- `npm run build` e `npm run check` do site verdes.
- Conferência visual: o PNG de cada demo regravada mostra os botões; o vídeo `ai` mostra os
  números reais do banco nas linhas de chamada.
