# Agente de IA — Design

Data: 2026-12-06
Status: rascunho, aguardando aprovação.
Base: v0.1.0 publicada; painel de baixo com as abas `Result` e `Output`.

## 1. Intenção

Uma aba **IA** no DatabaseTUI com um agente que conversa em linguagem natural e
trabalha sobre a conexão da aba do editor atual. Dois usos guiam o desenho, nas
palavras do usuário:

1. **Responder perguntas sobre os dados.** "Qual o faturamento deste mês?" O
   agente descobre sozinho quais tabelas usar, monta a query, executa e responde.
2. **Investigar resultados.** "Verifique por que o valor saiu X e não Y na soma
   de tal." O agente roda várias consultas, compara, e explica a causa
   (duplicatas, um JOIN que multiplica linhas, NULLs, filtro de data etc.).

O segundo uso é o que exige um **agente** (rodar, ler o resultado, decidir a
próxima consulta) e não só um gerador de SQL.

**Escrita:** uma flag na aba escolhe entre **Leitura** (padrão) e **Livre**. No
modo Livre o agente pode alterar dados, mas tudo fica numa transação aberta que
só o usuário confirma (commit) ou desfaz (rollback).

**Dados saindo da máquina:** o agente lê linhas reais, que vão para o provedor
de IA. Decisão do usuário: é escolha do operador; não há mascaramento nem
restrição por conexão nesta versão, só um aviso na primeira vez (§6.6).

**Provedores:** a primeira versão fala com a API da Anthropic. O código nasce
com uma camada de provedor para que um segundo adaptador, compatível com a API
de Chat Completions da OpenAI, traga depois OpenRouter, OpenAI, xAI (Grok) e
modelos locais (Ollama) só por configuração.

## 2. Objetivos, não-objetivos, anti-objetivos

Objetivos:

- Terceira aba do painel de baixo, **IA**, com a conversa, as consultas que o
  agente rodou e uma linha de entrada.
- Agente com ferramentas para ler a estrutura do banco, ver o contexto do
  editor e rodar SQL na conexão da aba.
- Modo **Leitura** garantido pelo banco, não só pelo parser (§5).
- Modo **Livre** com transação aberta até o commit do usuário (§5.3).
- Adaptador Anthropic (Messages API por HTTP, com streaming, ferramentas,
  cache de prompt) atrás de um trait `Provider`.
- Chave de API no keyring do sistema, como as senhas das conexões.
- Interface em inglês e português, como o resto do app.
- Documentação: uma página de guia (en e pt-BR) e uma linha no README.

Não-objetivos (desta versão):

- O adaptador compatível com OpenAI (OpenRouter, OpenAI, xAI, Ollama). Vem
  numa versão seguinte; esta só garante que ele cabe sem mexer no agente (§4).
- Guardar conversas entre execuções do app.
- Compactar ou resumir conversas longas (o modelo tem 1M de contexto; "nova
  conversa" resolve).
- Mascarar colunas, marcar conexões como "IA proibida", modelo local.
- Gráficos, exportar a resposta, anexar arquivos.
- Autocompletar no editor por IA ("copilot").

Anti-objetivos (falha mesmo que funcione):

- **O agente alterar dados sem o usuário saber.** No modo Leitura nenhuma
  escrita pode chegar a ser efetivada; no modo Livre nada é efetivado sem o
  commit do usuário (salvo o caso de DDL do MySQL, que pede confirmação, §5.3).
- **Consultas invisíveis.** Todo SQL que o agente executa aparece na aba e no
  histórico (`Output`), com o resultado que ele viu.
- **Travar a interface.** Rede, streaming e consultas do agente rodam fora da
  thread da UI, como as execuções normais; tudo pode ser cancelado.
- **Chave de API em texto puro** em arquivo de configuração, log ou histórico.
- **Uma dependência de TLS nova.** Nada de OpenSSL nem aws-lc: rustls com
  `ring` e as raízes do sistema, como os drivers de banco (`Cargo.toml`).

## 3. A aba IA

### 3.1 Lugar e conversa

- `BottomTab` ganha `Ai`, depois de `Result` e `Output`
  (`src/app/layout.rs`). Foco, mouse, atalhos de troca de aba e a paleta
  seguem as regras das outras duas.
- **Uma conversa por aba do editor**, porque a conexão é escolhida por aba
  (`F6`). Trocar de aba do editor troca a conversa mostrada. Fechar a aba do
  editor descarta a conversa (respeitando a transação, §5.3).
- Trocar a conexão da aba do editor começa uma conversa nova.
- Sem conexão na aba: a aba IA diz como escolher uma (`F6`).
- Sem chave configurada: a aba IA diz como configurá-la (§6.2).

### 3.2 Layout

```
┌─ Result ─┬─ Output ─┬─ IA ───────────────────────────────────────────┐
│ vendas_prod · claude-opus-5-5                       modo: ● Leitura     │
├─────────────────────────────────────────────────────────────────────────┤
│ você: por que o total de novembro deu 182.340 e não 179.900?            │
│ ▸ pensou                                                                │
│ ▸ SELECT count(*), count(DISTINCT pedido_id) FROM itens …  2 lin · 41ms │
│ ▸ SELECT pedido_id, count(*) FROM itens … HAVING count(*)>1  3 lin · 88 │
│ agente: Três pedidos têm itens duplicados (ids 1043, 1077, 1102). O     │
│ JOIN com `itens` conta cada um duas vezes: diferença de 2.440. …        │
├─────────────────────────────────────────────────────────────────────────┤
│ > _                                                                     │
└─────────────────────────────────────────────────────────────────────────┘
modo Livre:   modo: ● Livre · transação aberta (2 alterações)
```

- **Cabeçalho:** conexão (e banco, onde houver), modelo, e o modo. Leitura em
  cor neutra/ok; Livre em cor de alerta, com o número de comandos de escrita na
  transação aberta.
- **Transcrição:** mensagens do usuário, texto do agente (chega em streaming,
  renderizado como texto simples com quebra de linha; Markdown básico é
  decisão do construtor), o resumo do raciocínio (`thinking` resumido,
  recolhido por padrão) e **uma linha por chamada de ferramenta**: o SQL numa
  linha, linhas retornadas e tempo, ou o erro.
- **Expandir** uma chamada mostra o SQL inteiro e uma prévia do resultado que
  foi enviado ao modelo (as mesmas linhas, §4.4).
- Numa chamada selecionada: **copiar o SQL** (área de transferência do app) e
  **abrir o SQL num console novo** da mesma conexão, para o usuário rodar ele
  mesmo com o grid completo.
- **Linha de entrada** embaixo, de uma linha que rola (pode reusar
  `ui::input_line`); Enter envia.
- **Cancelar** (a tecla que o app usa para cancelar execução) interrompe o
  pedido HTTP em curso e a consulta do agente em curso; a conversa fica como
  estava até ali e o usuário pode continuar.
- **Nova conversa:** ação na paleta e atalho na aba.
- Estados visíveis: "enviando…", "pensando…", "executando SQL…", erro do
  provedor com a mensagem traduzida (§6.4).

As teclas exatas são decisão do construtor, dentro da tabela de ações
(`app::keys`): sem conflitar com as atuais, remapeáveis em `[keys]`, listadas
na ajuda e na paleta.

### 3.3 Histórico

Cada SQL que o agente executa entra no histórico (`Output`, `history.sqlite`)
como as execuções do usuário, marcado como vindo do agente (uma coluna ou um
prefixo; decisão do construtor, com migração do banco de histórico se preciso).

## 4. O agente

### 4.1 Onde roda

O laço do agente roda dentro do app, numa task tokio por conversa. As
ferramentas executam na máquina do usuário, perto do banco e dos túneis SSH.
Descartados: Managed Agents (a Anthropic hospedaria o laço, mas as ferramentas
precisam do banco local, e prenderia o app a um provedor) e o Tool Runner dos
SDKs (não há SDK oficial em Rust).

### 4.2 Camada de provedor

```
Agente ──► trait Provider ──┬─► AnthropicProvider   (esta versão)
                            └─► OpenAiCompatProvider (próxima: OpenRouter,
                                 OpenAI, xAI, Ollama — só configuração)
```

- O agente trabalha com tipos neutros: mensagens (usuário, assistente,
  resultados de ferramenta), definições de ferramenta (nome, descrição, schema
  JSON), e um fluxo de eventos de resposta (texto parcial, resumo de
  raciocínio, chamada de ferramenta completa, fim com motivo e uso de tokens,
  erro).
- O que é específico da Anthropic fica dentro do adaptador e não vaza para o
  agente: blocos de `thinking` com assinatura, `cache_control`, cabeçalhos,
  `fallbacks`. Como a API exige devolver os blocos de `thinking` sem alteração,
  a mensagem do assistente guarda, além da forma neutra, o conteúdo original do
  provedor (opaco para o agente) e o adaptador reenvia esse original.
- O histórico é **só de acréscimo**: nenhuma mensagem anterior é editada,
  reordenada ou apagada. (Os modelos atuais verificam isso para os blocos de
  raciocínio; editar pode dar erro 400.)
- O formato da configuração de provedores (§6.1) já prevê vários provedores
  com `kind`, para que o segundo adaptador entre sem mudar o arquivo.

### 4.3 Adaptador Anthropic

- `POST https://api.anthropic.com/v1/messages`, cabeçalhos `x-api-key`,
  `anthropic-version: 2026-10-21`, `content-type: application/json`.
- **Streaming (SSE)** sempre: o texto aparece aos poucos e respostas longas
  não estouram tempo limite. `max_tokens` 64000.
- **Modelo** padrão `claude-opus-5-5`, configurável.
- **Raciocínio:** adaptativo (nesse modelo está sempre ligado; não enviar
  `thinking: disabled` nem `budget_tokens`, que dão 400), com
  `display: "summarized"` para a UI mostrar o resumo. **Esforço**
  (`output_config.effort`) padrão `high`, configurável de `low` a `max`. O
  padrão do modelo é `medium`; `high` porque investigar somas erradas é
  trabalho de raciocínio.
- **Sem** `temperature`, `top_p`, `top_k` (dão 400 na versão `2026-10-21`).
- **Sem** `tool_choice` forçado (`any`/`tool` dão 400 nesse modelo); usa o
  padrão `auto`.
- **Ferramentas com `strict: true`** e schemas com `additionalProperties:
  false` e `required`.
- **Cache de prompt:** `cache_control` no nível do pedido (cache automático),
  com instruções e ferramentas estáveis no começo. Nada variável (hora,
  contagens) no prompt de sistema.
- **Recusas:** cabeçalho `anthropic-beta: server-side-fallback-2026-07-01` e
  `fallbacks: "default"`, para a API tentar outro modelo se o classificador de
  segurança recusar. Se mesmo assim `stop_reason` vier `refusal`, a UI mostra
  que o modelo recusou e a conversa segue.
- **Erros e novas tentativas:** 429 e 529/5xx, até 2 novas tentativas
  respeitando `retry-after` (ou espera exponencial); 401/403 "chave inválida";
  400 mostra a mensagem da API; falha de rede/TLS traduzida. Tempo limite de
  conexão; o streaming pode durar o quanto precisar, e o cancelamento corta.
- **Proxy:** respeitar `HTTPS_PROXY`/`NO_PROXY` é desejável (redes de
  empresa); decisão do construtor conforme o cliente HTTP escolhido.
- **Cliente HTTP:** decisão do construtor (ex.: `reqwest` só com rustls, ou
  `hyper` + `hyper-rustls`), dentro das restrições: rustls com `ring`, raízes
  nativas, sem OpenSSL nem aws-lc, compila no build estático musl, licenças
  aceitas por `deny.toml`.

### 4.4 Ferramentas

| Ferramenta | O que faz | Fonte |
|---|---|---|
| `list_schemas` | schemas (e bancos, onde houver) | cache de `metadata` |
| `list_tables` | tabelas e views de um schema, com tipo | cache de `metadata` |
| `describe_table` | colunas (tipo, nulo, padrão), chave primária, chaves estrangeiras de e para a tabela | cache de `metadata` |
| `get_editor_context` | o comando sob o cursor (ou a seleção) da aba do editor e o último comando executado nela, com o resumo do resultado (colunas, nº de linhas, erro) | estado da aba |
| `run_sql` | executa **um** comando na sessão do agente e devolve colunas e linhas | sessão do agente (§5) |

- As ferramentas de estrutura usam o cache de `src/metadata.rs`, carregando o
  que faltar pelo mesmo caminho do autocompletar; não abrem conexão própria.
- `get_editor_context` existe para "por que **essa** soma deu X": o usuário
  não precisa colar a query.
- **Resultado de `run_sql` enviado ao modelo:** no máximo 200 linhas e 32 KB
  de texto, valores como texto, cada célula cortada em 500 caracteres; quando
  corta, diz quantas linhas vieram e que há mais. Linhas afetadas para
  escritas. Erros do banco voltam como resultado com erro (`is_error`), para o
  agente corrigir a consulta. (Números são decisão minha; o construtor pode
  ajustar.)
- **Tempo limite por comando:** 60 s, configurável; ao estourar, cancela no
  servidor (o app já tem cancelamento real) e devolve erro ao agente.
- **Limite de passos:** no máximo 30 chamadas de ferramenta por pergunta do
  usuário; ao atingir, o agente para e a UI diz que o limite foi atingido (o
  usuário pode mandar "continue").

### 4.5 Prompt de sistema

Conteúdo estável (para o cache): o papel (assistente de SQL dentro de um
cliente de banco), o motor e a versão do servidor, o banco/schema atual, o
modo (Leitura ou Livre, e o que isso significa), regras de trabalho
(investigar com consultas pequenas e agregadas antes de puxar linhas, usar
`LIMIT`, mostrar o SQL final usado na resposta, não inventar nomes de tabela:
consultar a estrutura), e responder no idioma do usuário. A lista de tabelas
entra no prompt se for pequena (decisão do construtor, ex.: até 200 tabelas);
senão o agente usa `list_tables`.

Trocar o modo no meio da conversa não edita o prompt de sistema (quebraria o
cache e o histórico só de acréscimo): entra como uma mensagem de sistema no
meio da conversa (suportada pelo modelo), dizendo o novo modo.

## 5. Sessão do agente e os modos

### 5.1 Uma sessão própria

O agente usa **uma sessão de banco própria**, separada da sessão do editor da
mesma aba, aberta com a mesma conexão (`spawn_session` com o mesmo
`ConnectionConfig`, túnel SSH compartilhado como já acontece entre abas) e
posicionada no mesmo banco atual da aba (`UseDatabase` / banco da conexão).

Por quê: a sessão do editor pode estar com uma transação aberta pelo usuário,
em autocommit ou manual; misturar comandos do agente nela confundiria as duas
coisas e impediria o modo Leitura (o PostgreSQL não muda uma transação já
iniciada para somente leitura). Consequência aceita: o agente não vê
alterações não confirmadas da sessão do editor, e vice-versa.

A sessão abre na primeira consulta do agente e fecha com a conversa.

### 5.2 Modo Leitura (padrão)

Duas camadas; a segunda é a garantia.

**Camada 1, antes de enviar (parser):** `run_sql` aceita exatamente um
comando (o divisor de comandos de `src/sql` decide) cujo início está numa lista
permitida: `SELECT`, `WITH`, `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`/`DESC`,
`EXPLAIN`. Rejeita também, em qualquer motor, `SELECT … INTO OUTFILE`/`DUMPFILE`
(MySQL/MariaDB escrevem arquivo no servidor). O resto volta como erro para o
agente, explicando que o modo é Leitura.

**Camada 2, o banco recusa escrita:**

| Motor | Como |
|---|---|
| PostgreSQL | cada comando roda em `BEGIN READ ONLY` … `ROLLBACK` |
| MySQL / MariaDB | cada comando roda em `START TRANSACTION READ ONLY` … `ROLLBACK`; DDL já foi barrado na camada 1 (faria commit implícito e sairia da transação) |
| SQLite | a sessão do agente abre o arquivo **somente leitura** (modo de abertura do SQLite, não `PRAGMA`, que o próprio SQL poderia desligar) |

Limite conhecido, a documentar: isso protege dados e schema. Funções
administrativas que não escrevem em tabela (ex.: `pg_terminate_backend`) e
extensões que abrem outra conexão (ex.: `dblink`) não são cobertas por
transação somente leitura. Para garantia total, o guia recomenda uma conexão
com um usuário de banco que só tenha `SELECT`.

### 5.3 Modo Livre (com transação)

- A sessão do agente fica em **transação manual** (`TxMode::Manual`, o mesmo
  mecanismo do editor, `src/db/tx.rs`): o primeiro comando abre a transação e
  tudo fica nela.
- `run_sql` aceita qualquer comando único, **exceto controle de transação**
  (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`/`RELEASE`, `SET autocommit`,
  `SET TRANSACTION …`): só o usuário encerra a transação. Rejeitados voltam
  como erro explicando isso ao agente.
- **Commit e rollback** pelo usuário, com as ações de commit/rollback que já
  existem, aplicadas à sessão do agente quando o foco está na aba IA. O
  cabeçalho mostra "transação aberta (n alterações)".
- **PostgreSQL**, comandos que não rodam em transação (`VACUUM`,
  `CREATE DATABASE`…, `runs_outside_transaction`): recusados, com erro ao
  agente.
- **MySQL/MariaDB**, comandos com commit implícito (`implicit_commit`, ex.:
  DDL): **pausam o agente e pedem confirmação** ao usuário, avisando que efetiva
  na hora o que estiver pendente na transação. Recusado → erro ao agente.
- **Conexão de produção**, comando destrutivo (`src/sql/safety.rs`): pausa e
  pede confirmação, como no editor.
- Enquanto um diálogo de confirmação está aberto, o laço do agente espera; a
  resposta vira o resultado da ferramenta.
- **Transação aberta e fim de trabalho:** fechar a aba do editor, sair do app,
  trocar de conexão, começar nova conversa ou voltar para Leitura com a
  transação do agente aberta entram no fluxo que já pergunta commit/rollback
  (`src/app/tx.rs`, `AfterTx`), tratando a sessão do agente como mais uma
  transação a resolver.

### 5.4 A flag

- Alternada por uma ação na aba IA (e na paleta).
- **Sempre começa em Leitura:** em conversa nova, ao abrir o app (inclusive com
  sessão restaurada) e ao trocar de conexão. Não é salva.
- Passar para Livre não pede confirmação; o cabeçalho muda de cor. Voltar para
  Leitura com transação aberta pergunta commit/rollback primeiro.
- Passar de um modo a outro pode exigir reabrir a sessão do agente (SQLite
  reabre o arquivo em leitura/escrita); decisão do construtor por motor.

## 6. Configuração, chave e avisos

### 6.1 `config.toml`

Nova seção (só lida, como o resto do arquivo):

```toml
[ai]
provider = "anthropic"          # qual entrada de [ai.providers] usar

[ai.providers.anthropic]
kind   = "anthropic"
model  = "claude-opus-5-5"
effort = "high"                 # low | medium | high | xhigh | max

[ai.agent]
max_rows       = 200            # linhas de resultado enviadas ao modelo
max_steps      = 30             # chamadas de ferramenta por pergunta
query_timeout  = 60             # segundos por comando do agente
```

Tudo opcional, com esses padrões. Valores inválidos viram aviso traduzido na
inicialização, como em `[keys]`. Um teste (`tests/docs_config.rs`) já confere
que a documentação de configuração bate com o código; a seção nova entra nele.

### 6.2 Chave de API

- Guardada no keyring do sistema (`src/secrets.rs`), com um usuário próprio
  (ex.: `ai:anthropic`), nunca em arquivo.
- Configurada por uma ação ("Configurar chave da IA") que abre um diálogo com
  campo mascarado; também permite apagar a chave.
- Se a variável de ambiente `ANTHROPIC_API_KEY` existir, ela vale e o diálogo
  diz isso.
- Sem keyring disponível (já tratado em `secrets`), a chave fica só em
  memória durante a execução, e a UI avisa.
- A chave nunca aparece em log, histórico, mensagem de erro nem tela.

### 6.3 Habilitar

A aba IA aparece sempre; sem chave, mostra como configurar. Não há outro
interruptor: configurar a chave é habilitar.

### 6.4 Mensagens

Todas as mensagens da interface em `en` e `pt-BR` (`src/i18n.rs`). As respostas
do agente seguem o idioma em que o usuário escreve (instrução no prompt).

### 6.5 Custo

Depois de cada resposta, o cabeçalho ou a linha de status mostra os tokens da
pergunta (entrada, saída, lidos do cache), vindos de `usage`. Sem conversão
para dinheiro (os preços mudam).

### 6.6 Aviso na primeira vez

Na primeira pergunta ao agente numa conexão, um diálogo de uma linha: "Os
resultados das consultas do agente são enviados a <provedor> (<modelo>)."
Enter aceita. A aceitação fica salva junto da conexão (`connections`, que o app
já grava; campo novo, ex. `ai_notice_accepted`), para não perguntar de novo.

## 7. Testes

- **Provedor falso** (no espírito do driver falso `db::testing`, atrás da
  feature `testing`): respostas roteirizadas (texto, chamadas de ferramenta,
  erros, recusa) para testar o laço do agente, limites, cancelamento e a UI
  (snapshots `insta`, como os outros painéis). Nenhum teste chama a API real.
- **Adaptador Anthropic:** serialização dos pedidos e leitura do SSE a partir
  de fixtures gravadas (incluindo `thinking`, `tool_use`, erro no meio do
  stream, `refusal`); servidor HTTP local nos testes de erro/nova tentativa.
- **Modo Leitura de verdade:** nos testes de rede existentes (`tests/net_pg.rs`,
  `tests/net_mysql.rs`, Docker de `compose.yaml`) e no SQLite, mostrar que
  `INSERT`/`UPDATE`/`DELETE`/DDL — inclusive escondidos em `WITH` ou numa
  função — não alteram nada mesmo se passassem pela camada 1 (testar a camada
  2 sozinha).
- **Modo Livre:** escritas ficam pendentes até commit; rollback desfaz;
  controle de transação recusado; commit implícito do MySQL pede confirmação;
  sair do app com transação aberta pergunta.
- **Chave:** nunca aparece em `Debug`, logs ou mensagens.

## 8. Documentação

- Guia novo `docs/en/guides/ai-agent.md` e `docs/pt-BR/guides/…`: configurar a
  chave, os modos, o que vai para o provedor, os limites do modo Leitura (§5.2)
  e a recomendação de usuário só-leitura, a configuração `[ai]`.
- Uma linha em "What's inside" do README e do README.pt-BR; entrada na lista de
  funcionalidades do site.
- Atalhos novos nas páginas de atalhos (os testes `docs_shortcuts*` cobram).
- `docs/ARCHITECTURE.md`: o módulo novo (ex.: `ai`, com `provider`,
  `anthropic`, `agent`, `tools`).
- Demonstração gravada (VHS) fica para depois: exige chave real.

## 9. Abordagens consideradas

| | Abordagem | Por que não / por que sim |
|---|---|---|
| 1 | Só Anthropic, sem camada de provedor | Mais simples, mas trocar de provedor depois mexeria no agente. |
| 2 | Só compatível com OpenAI (OpenRouter primeiro) | Muitos modelos por uma chave, mas chamadas de ferramenta variam por modelo (agente difícil de estabilizar), cache depende do modelo, taxa sobre créditos. |
| 3 | **Camada de provedor; Anthropic nesta versão, compatível com OpenAI depois** | **Escolhida pelo usuário.** Agente estável no provedor mais confiável para ferramentas, com cache de prompt; a porta para os outros fica aberta. |
| — | Managed Agents (Anthropic hospeda o laço) | As ferramentas precisam do banco local e dos túneis; prende a um provedor; cobra tempo de sessão. |

Escritas: Leitura garantida pelo banco (escolhida) × só parser (insuficiente:
um `UPDATE` com `WHERE` passa). Modo Livre: com transação até commit
(escolhido) × efetivar na hora.

## 10. Decisões do usuário e decisões minhas

Do usuário: agente completo (roda consultas e investiga); flag Leitura/Livre;
Livre com transação; dados podem ir ao provedor, escolha do operador;
abordagem 3 com Anthropic primeiro.

Minhas, a conferir: aba no painel de baixo; uma conversa por aba do editor;
sessão de banco própria do agente (§5.1); a flag sempre volta para Leitura;
ferramenta `get_editor_context`; limites (200 linhas, 32 KB, 30 passos, 60 s);
esforço `high`; fallback de recusa ligado; `ANTHROPIC_API_KEY` aceita; aviso
na primeira vez salvo com a conexão; tokens por pergunta na tela; conversas não
são salvas.

## 11. Deixado ao construtor

Teclas (dentro das regras de `app::keys`); cliente HTTP (dentro das restrições
de §4.3); renderização de Markdown na transcrição; como marcar o agente no
histórico; limite de tabelas no prompt; reabertura de sessão ao trocar de
modo por motor; nomes de módulos e tipos.
