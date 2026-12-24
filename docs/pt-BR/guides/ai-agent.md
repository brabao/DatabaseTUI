---
title: Agente de IA
description: Pergunte sobre os seus dados em linguagem natural; o agente explora o banco e roda SQL por você, só leitura ou dentro de uma transação que você decide.
---

A aba IA é um agente que conversa com você sobre o banco da aba do editor em que você está. Ele lê a estrutura, roda consultas, compara os resultados e responde. Dois usos o guiam: responder perguntas sobre os seus dados ("qual foi o faturamento deste mês?") e investigar um resultado ("por que essa soma deu X e não Y?"). Tudo o que ele executa aparece na aba e no histórico da Saída, e nada do que ele altera vira definitivo sem você dizer.

![Perguntando ao agente de IA por que uma consulta está lenta e deixando que ele crie um índice](../../media/ai.gif)

Ele roda na API da Anthropic ou em qualquer modelo do [OpenRouter](https://openrouter.ai) que saiba usar ferramentas (GPT, Grok, Gemini, DeepSeek e muitos outros): veja [Escolher o modelo](#escolher-o-modelo). As suas perguntas, a estrutura do banco e as linhas das consultas que o agente roda saem da sua máquina (veja [O que vai para o provedor](#o-que-vai-para-o-provedor)).

## Configurar a chave de API

Cada provedor tem a sua chave, e só o que você usa precisa dela:

| Provedor | Variável de ambiente | Id no chaveiro do sistema |
|---|---|---|
| Anthropic | `ANTHROPIC_API_KEY` | `ai-provider:anthropic` |
| OpenRouter | `OPENROUTER_API_KEY` | `ai-provider:openrouter` |

A variável de ambiente vale quando existe: uma chave salva no diálogo não é usada enquanto isso. O chaveiro do sistema, onde também ficam as senhas das conexões, é consultado na primeira vez que a aba IA é mostrada com aquele provedor.

Para digitar a chave do provedor em uso, tecle `Ctrl+P` e execute "IA: configurar a chave de API" (ou envie uma pergunta sem chave: o diálogo abre sozinho e a pergunta segue assim que a chave é salva). `Enter` salva, `Ctrl+D` apaga a chave salva e `Esc` cancela. Quando o chaveiro não está disponível, a chave fica só na memória, durante a execução, e a barra de status avisa.

A chave nunca aparece no `config.toml`, no histórico, numa mensagem de erro nem na tela. Uma chave que o provedor rejeita mostra um erro com a tecla que abre o diálogo de novo.

## Escolher o modelo

Tecle `Ctrl+P` e execute "IA: escolher o modelo" (ou clique em `❖` na borda de cima da aba). A lista traz o modelo do seu `config.toml`, na API da Anthropic se você não mudou isso, e os modelos do OpenRouter que sabem usar ferramentas, cada um com quantos tokens consegue ler (o contexto) e o preço em dólares por milhão de tokens de entrada e de saída. Digite para buscar, `Enter` escolhe e `Esc` não muda nada.

- `★` marca os modelos **recomendados**. Cada um explorou um banco pequeno nos nossos testes e descobriu por que uma soma saiu errada. Muitos outros usam as ferramentas e depois respondem errado com confiança, principalmente os pequenos e baratos: confira o SQL deles.
- `●` marca o modelo em uso.
- Um provedor sem chave a pede logo depois da escolha.
- A escolha fica em `session.toml` para as próximas execuções e vale mais que `[ai] provider`. Escolha de novo o modelo do seu `config.toml` para voltar a ele.
- Uma conversa fica com o modelo que a começou. Escolher outro começa uma **conversa nova** na aba atual do editor (com a transação do agente aberta, pergunta antes se é commit ou rollback); as outras abas seguem com o delas até você começar uma conversa nova nelas.

A lista vem do OpenRouter quando você a abre, sem a sua chave, e é guardada até você sair. Sem rede, a lista avisa e continua oferecendo os modelos do seu `config.toml`.

O OpenRouter cobra na sua conta de lá. Nele uma resposta tem até 16.000 tokens (64.000 na API da Anthropic), porque ele reserva o custo da resposta mais longa antes de começar. Quando o crédito que resta não cobre isso, a aba avisa que o crédito é insuficiente: adicione créditos no OpenRouter ou escolha um modelo mais barato.

## A aba IA

`Alt+5` mostra a aba IA no painel de baixo, dá foco a ela e, teclada de novo com ela focada, oculta o painel (como `F3` e `F4` para Resultado e Saída). A aba pertence à aba do editor em que você está:

- Existe **uma conversa por aba do editor**, porque a conexão é escolhida por aba (`F6`). Trocar de aba do editor troca a conversa. Fechar a aba a descarta.
- Escolher outra conexão para a aba começa uma conversa nova.
- Sem conexão, a aba diz como escolher uma; sem chave, como configurá-la.
- As conversas não são salvas: sair do app as encerra.

O cabeçalho mostra a conexão, o modelo e o modo; depois de cada resposta, uma linha sob a transcrição mostra os tokens da pergunta. A transcrição mostra o que você escreveu, o texto do agente (que chega aos poucos), um resumo de uma linha do raciocínio e **uma linha por chamada de ferramenta**: o SQL, as linhas devolvidas e o tempo, ou o erro.

| Tecla | Ação |
|---|---|
| `Alt+5` | Mostrar, focar ou ocultar a aba IA |
| `Enter` | Enviar a pergunta |
| `Ctrl+N` | Nova conversa |
| `Ctrl+L` | Alternar entre o modo Leitura e o Livre |
| `Space` | Expandir ou recolher a chamada selecionada |
| `y` | Copiar o SQL da chamada selecionada |
| `o` | Abrir o SQL da chamada selecionada num console novo da mesma conexão |
| `F9` | Cancelar a resposta em andamento e a consulta do agente em execução |
| `F7` / `F8` | Commit / rollback da transação do agente (modo Livre, aba IA focada) |

O que você digita vai para a linha da pergunta, então `Space`, `y` e `o` só agem com uma chamada selecionada (o texto colado também vai para ela, com as quebras de linha trocadas por espaços): com a linha vazia, `↑` seleciona a última chamada e `↑`/`↓` andam entre as chamadas; `Esc` ou digitar um caractere volta para a linha. `PgUp`/`PgDn` rolam. "Escolher o modelo" e "configurar a chave de API" ficam só na paleta. Todas as teclas são remapeáveis em `[keys]` e `[keys.ai]` (veja [Remapear teclas](../customization/remapping-keys.md)) e estão em [Atalhos](../reference/shortcuts.md#ia-painel-em-foco).

O agente roda fora da thread da interface: o editor continua utilizável enquanto ele trabalha, e uma pergunta pode ser cancelada com `F9` a qualquer momento (a conversa fica como estava até ali). `Ctrl+L` é recusado enquanto uma pergunta roda; `Ctrl+N` a cancela e recomeça.

Abrir o SQL de uma chamada num console (`o`) deixa você rodá-lo e ver o grid completo; o agente só vê as linhas descritas [abaixo](#limites-e-custo).

## Os dois modos

| | Leitura (padrão) | Livre |
|---|---|---|
| O agente pode | rodar consultas | rodar qualquer comando único, exceto controle de transação |
| Alterações | nenhuma chega a valer | ficam pendentes numa transação até **você** fazer commit ou rollback |
| Cabeçalho | `● Leitura` | `● Livre · transação aberta (n alterações)` |

O modo **nunca é salvo**: toda conversa nova e toda abertura do app começam em Leitura. Passar para Livre não pergunta nada; voltar para Leitura com uma transação aberta pergunta antes se é commit ou rollback. O modelo fica sabendo da troca por uma mensagem na conversa.

Nos dois modos o agente roda **um comando por chamada**, e a sessão dele é preparada para o servidor ler o texto do mesmo jeito que o guarda de statements:

- MySQL e MariaDB: o `sql_mode` da sessão perde `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES` e os modos que os incluem (`ANSI`, `DB2`, `MAXDB`, `MSSQL`, `ORACLE`, `POSTGRESQL`), então `"…"` é uma string e `\` escapa dentro dela.
- PostgreSQL: a sessão define `standard_conforming_strings = on`, então `\` é um caractere comum dentro de `'…'`.
- MySQL, MariaDB e PostgreSQL: antes de rodar um comando, a sessão do agente pede ao servidor para analisá-lo (ela o prepara, o que não executa nada); um texto que o servidor lê como mais de um comando é recusado.

Para que isso valha a conversa inteira, o guarda recusa, nos dois modos, qualquer comando que mude esses ajustes, o `autocommit` ou o conjunto de caracteres do cliente: um `SET` de `sql_mode`, `standard_conforming_strings`, `autocommit`, `character_set_client`, `character_set_connection`, `client_encoding` ou dos limites de lock do modo Livre abaixo (`lock_timeout`, `idle_in_transaction_session_timeout`, `innodb_lock_wait_timeout`, `lock_wait_timeout`, `idle_transaction_timeout`) em qualquer grafia (`SET SESSION …`, `SET @@…`, `SET LOCAL …`), `SET NAMES`, `SET CHARACTER SET`, `RESET` deles, `RESET ALL`, `DISCARD ALL`, `UPDATE pg_settings` e `set_config(…)` deles. A recusa volta para o agente como um erro. As suas próprias abas não são afetadas. No modo Livre o agente ainda pode mudar esses ajustes de forma indireta, com um bloco `DO` no PostgreSQL ou `PREPARE` e `EXECUTE` no MySQL (o `EXECUTE` pede confirmação antes); a análise feita pelo servidor continua limitando cada chamada a um único comando.

### Modo Leitura

Duas camadas o protegem, e a segunda é a garantia:

1. **Antes de enviar**, o guarda de statements aceita exatamente um comando que comece com `SELECT`, `WITH` (sem comando que altera dados dentro), `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`/`DESC` ou `EXPLAIN`. Ele também recusa `SELECT … INTO OUTFILE`/`DUMPFILE` (que escrevem um arquivo no servidor) e comentários executáveis do MySQL (`/*! … */`). O resto volta para o agente como um erro dizendo que o modo é Leitura.
2. **O banco se recusa a escrever.** O agente tem uma sessão própria, separada da da aba:
   - PostgreSQL: cada comando roda dentro de `BEGIN READ ONLY` … `ROLLBACK`.
   - MySQL e MariaDB: cada comando roda dentro de `START TRANSACTION READ ONLY` … `ROLLBACK`, e só comandos que devolvem linhas, além de `USE`, são enviados (uma lista de primeiras palavras permitidas).
   - SQLite: o arquivo é aberto somente para leitura (um modo de abertura, não um `PRAGMA` que o próprio SQL poderia desligar).

Isso protege os seus dados e o seu schema. **Não** cobre o que uma transação somente leitura não impede: funções administrativas que não escrevem em tabela (como `pg_terminate_backend`) e extensões que abrem outra conexão (como `dblink`). Para uma garantia total, salve uma conexão que entra com um usuário de banco que só tem `SELECT` e use-a com o agente.

### Modo Livre

- A sessão do agente fica em modo de transação manual: o primeiro comando abre uma transação e tudo fica nela. Nada vale até **você** teclar `F7` (commit) ou `F8` (rollback) com a aba IA focada (os dois também estão na paleta). O agente não consegue fazer commit nem rollback, e `BEGIN`, `COMMIT`, `ROLLBACK`, savepoints, `SET autocommit` e `SET TRANSACTION` são recusados com uma explicação.
- O cabeçalho mostra `● Livre · transação aberta (n alterações)` com o número de comandos que escreveram.
- No PostgreSQL, comandos que não podem rodar numa transação (`VACUUM`, `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE` e semelhantes) são recusados.
- No PostgreSQL, com a transação aberta, cada comando roda sob um savepoint próprio: um comando que falha, é cancelado ou estoura o tempo desfaz só a si mesmo, e as alterações anteriores continuam pendentes (senão um erro abortaria a transação inteira). Isso é invisível para você e para o agente. Se mesmo assim a transação acabar falhada, ela é desfeita e vocês dois são avisados, como abaixo.
- No MySQL e no MariaDB, um comando que faz commit sozinho (DDL como `CREATE TABLE` ou `ALTER TABLE`) pausa o agente e pergunta a você antes: ele efetiva de uma vez tudo o que está pendente na transação.
- Alterações pendentes seguram lock nas linhas, e outras sessões que mexem nessas linhas esperam até você decidir. Para que sair de perto da tela nunca as trave por muito tempo, a sessão do agente faz o servidor encerrar uma transação parada há **10 minutos** (`idle_in_transaction_session_timeout` no PostgreSQL, `idle_transaction_timeout` no MariaDB): o servidor a desfaz e fecha a sessão, e a barra de status e o agente são avisados, como abaixo. O MySQL não tem esse ajuste. Os comandos do agente também esperam no máximo **10 segundos** por um lock de outra sessão (`lock_timeout`; `innodb_lock_wait_timeout` e `lock_wait_timeout`) e então falham, desfazendo só a si mesmos, em vez de deixar outras sessões na fila atrás deles. Onde o servidor ou o usuário do banco já define um valor mais rígido, ele é mantido.
- Numa conexão de produção, um comando destrutivo (veja [Segurança em produção](production-safety.md)) pausa o agente e pergunta, como no editor.
- Essas duas perguntas abrem um diálogo (`Enter` aprova, `Esc` recusa; o agente é avisado se você recusar) **só enquanto o painel de IA daquela aba do editor está com o foco**. Até lá o painel diz que o agente espera a sua confirmação, e uma tecla pensada para o editor nunca a responde.
- Fechar a aba do editor, sair, escolher outra conexão ou database para a aba, editar ou apagar a conexão, começar uma conversa nova ou voltar para Leitura com a transação do agente aberta pergunta antes se é commit ou rollback, como faz com a transação do próprio editor (veja [Transações](transactions.md#fechar-com-transação-aberta)).
- Se a transação se perde sem uma decisão sua (o comando estourou o tempo e foi cancelado, a conexão caiu, o servidor a desfez ou a deixou falhada), a barra de status avisa e o agente é informado de que ela foi desfeita. Ela nunca termina em silêncio.

## O que vai para o provedor

Cada pergunta envia ao provedor:

- O **prompt de sistema**: o papel, as regras de trabalho, o motor e a versão, o banco atual, o caminho de busca de schemas e, quando há no máximo 200 tabelas e views no cache, os nomes delas. Acima disso, o agente usa `list_tables`. Ele também traz o modo; uma troca posterior vai como mensagem.
- As suas **perguntas** e as mensagens anteriores do próprio agente, inclusive o resumo do raciocínio.
- Os **resultados das ferramentas**: schemas e tabelas (do cache de metadados); de cada tabela que ele descreve, as colunas, a chave primária, os índices (nomes e colunas), as chaves estrangeiras e as chaves estrangeiras de outras tabelas que apontam para ela; e as linhas de cada `run_sql`, cortadas como descrito [abaixo](#limites-e-custo). São linhas reais do seu banco.
- O **contexto do editor**, só quando o agente o pede (`get_editor_context`): o statement sob o cursor ou a seleção, e o último executado na aba, com um resumo do resultado.

A chave de API vai como credencial do pedido e em mais nenhum lugar. Não há mascaramento de colunas nem restrição por conexão: o que o usuário da conexão consegue ler, o agente consegue enviar. Na primeira pergunta numa conexão, um aviso diz o provedor e o modelo e pede para aceitar (`Enter`). A aceitação é salva junto da conexão no `connections.toml` (`ai_notice_accepted = true` para a Anthropic, `ai_notice_accepted_for = ["openrouter"]` para o OpenRouter) e não é perguntada de novo para aquele provedor; recusar (`Esc`) não envia nada e mantém o texto que você digitou.

Com o OpenRouter, tudo isso vai para o OpenRouter **e** para a empresa que roda o modelo escolhido, agora ou depois. Quais empresas podem guardar os seus dados ou treinar com eles se define nas opções de privacidade da sua conta do OpenRouter; o databasetui não envia nada sobre isso.

Os comandos do agente entram no histórico da Saída marcados com `[IA]`, com os seus resultados, como os seus.

## Limites e custo

As opções de `[ai.agent]` no `config.toml` limitam o que o agente faz (veja a [referência de configuração](../reference/config.md#aiagent)):

| Opção | Padrão | O que limita |
|---|---|---|
| `max_rows` | `200` (1 a 5000) | Linhas de um resultado enviadas ao modelo. Quando há mais, ele é avisado de quantas vieram e de que existem mais, e uma consulta é interrompida (um comando que escreve roda até o fim) |
| `max_steps` | `30` (1 a 200) | Chamadas de ferramenta por pergunta. No limite o agente para e a aba avisa; pergunte de novo para continuar |
| `query_timeout` | `60` (1 a 3600) | Segundos por comando. No limite o comando é cancelado no servidor e o agente recebe um erro |

Um resultado enviado ao modelo também tem limites fixos: no máximo 32 KB de texto, e cada célula cortada em 500 caracteres. Valores binários vão como `<N bytes>`. Os erros do banco voltam para o agente como erros que ele consegue ler e corrigir.

O provedor e o modelo ficam em `[ai]` e `[ai.providers.<nome>]`, a não ser que você tenha [escolhido outro](#escolher-o-modelo) na tela: por padrão `claude-opus-5-5` com esforço `high`. Os tokens de cada pergunta (entrada, saída e lidos do cache) aparecem depois da resposta; não há conversão para dinheiro, porque os preços mudam. Uma investigação longa, com muitas chamadas, custa mais: use "nova conversa" (`Ctrl+N`) ao mudar de assunto, e um `effort` ou `max_steps` menor para gastar menos.
