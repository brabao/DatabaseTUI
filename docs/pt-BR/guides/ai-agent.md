---
title: Agente de IA
description: Pergunte sobre os seus dados em linguagem natural; o agente explora o banco e roda SQL, ou scripts do shell do MongoDB, por você, só leitura ou dentro de uma transação que você decide.
---

A aba IA é um agente que conversa com você sobre o banco da aba do editor em que você está. Ele lê a estrutura, roda consultas, compara os resultados e responde. Dois usos o guiam: responder perguntas sobre os seus dados ("qual foi o faturamento deste mês?") e investigar um resultado ("por que essa soma deu X e não Y?"). Tudo o que ele executa aparece na aba e no histórico da Saída, e nada do que ele altera vira definitivo sem você dizer.

![Perguntando ao agente de IA por que uma consulta está lenta e deixando que ele crie um índice](../../media/ai.gif)

A primeira versão fala com a API da Anthropic. As suas perguntas, a estrutura do banco e as linhas das consultas que o agente roda saem da sua máquina (veja [O que vai para o provedor](#o-que-vai-para-o-provedor)).

## Configurar a chave de API

A chave vem de um de dois lugares:

- A variável de ambiente `ANTHROPIC_API_KEY`. Quando ela existe, ela vale, e uma chave salva no diálogo não é usada enquanto isso.
- O chaveiro do sistema, com o id `ai-provider:anthropic`, como as senhas das conexões. Ele é consultado na primeira vez que a aba IA é mostrada.

Para digitar uma chave, tecle `Ctrl+P` e execute "IA: configurar a chave de API" (ou envie uma pergunta sem chave: o diálogo abre sozinho e a pergunta segue assim que a chave é salva). `Enter` salva, `Ctrl+D` apaga a chave salva e `Esc` cancela. Quando o chaveiro não está disponível, a chave fica só na memória, durante a execução, e a barra de status avisa.

A chave nunca aparece no `config.toml`, no histórico, numa mensagem de erro nem na tela. Uma chave que o provedor rejeita mostra um erro com a tecla que abre o diálogo de novo.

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
| `o` | Abrir o SQL da chamada selecionada num console novo da mesma conexão, no database onde ela rodou |
| `F9` | Cancelar a resposta em andamento e a consulta do agente em execução |
| `F7` / `F8` | Commit / rollback da transação do agente (modo Livre, aba IA focada) |

O que você digita vai para a linha da pergunta, então `Space`, `y` e `o` só agem com uma chamada selecionada (o texto colado também vai para ela, com as quebras de linha trocadas por espaços): com a linha vazia, `↑` seleciona a última chamada e `↑`/`↓` andam entre as chamadas; `Esc` ou digitar um caractere volta para a linha. `PgUp`/`PgDn` rolam. "Configurar a chave de API" fica só na paleta. Todas as teclas são remapeáveis em `[keys]` e `[keys.ai]` (veja [Remapear teclas](../customization/remapping-keys.md)) e estão em [Atalhos](../reference/shortcuts.md#ia-painel-em-foco).

O agente roda fora da thread da interface: o editor continua utilizável enquanto ele trabalha, e uma pergunta pode ser cancelada com `F9` a qualquer momento (a conversa fica como estava até ali). `Ctrl+L` é recusado enquanto uma pergunta roda; `Ctrl+N` a cancela e recomeça.

Abrir o SQL de uma chamada num console (`o`) deixa você rodá-lo e ver o grid completo; o agente só vê as linhas descritas [abaixo](#limites-e-custo).

## Os dois modos

| | Leitura (padrão) | Livre |
|---|---|---|
| O agente pode | rodar consultas | rodar qualquer comando único, exceto controle de transação |
| Alterações | nenhuma chega a valer | ficam pendentes numa transação até **você** fazer commit ou rollback |
| Cabeçalho | `● Leitura` | `● Livre · transação aberta (n alterações)` |

O modo **nunca é salvo**: toda conversa nova e toda abertura do app começam em Leitura. Passar para Livre não pergunta nada; voltar para Leitura com uma transação aberta pergunta antes se é commit ou rollback. O modelo fica sabendo da troca por uma mensagem na conversa.

Os detalhes daqui em diante são dos bancos SQL; o que muda no MongoDB está em [MongoDB](#mongodb).

Nos dois modos o agente roda **um comando por chamada**, e a sessão dele é preparada para o servidor ler o texto do mesmo jeito que o guarda de statements:

- MySQL e MariaDB: o `sql_mode` da sessão perde `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES` e os modos que os incluem (`ANSI`, `DB2`, `MAXDB`, `MSSQL`, `ORACLE`, `POSTGRESQL`), então `"…"` é uma string e `\` escapa dentro dela.
- PostgreSQL: a sessão define `standard_conforming_strings = on`, então `\` é um caractere comum dentro de `'…'`.
- MySQL, MariaDB e PostgreSQL: antes de rodar um comando, a sessão do agente pede ao servidor para analisá-lo (ela o prepara, o que não executa nada); um texto que o servidor lê como mais de um comando é recusado.

Para que isso valha a conversa inteira, o guarda recusa, nos dois modos, qualquer comando que mude esses ajustes, o `autocommit` ou o conjunto de caracteres do cliente: um `SET` de `sql_mode`, `standard_conforming_strings`, `autocommit`, `character_set_client`, `character_set_connection`, `client_encoding` ou dos limites de lock do modo Livre abaixo (`lock_timeout`, `idle_in_transaction_session_timeout`, `innodb_lock_wait_timeout`, `lock_wait_timeout`, `idle_transaction_timeout`) em qualquer grafia (`SET SESSION …`, `SET @@…`, `SET LOCAL …`), `SET NAMES`, `SET CHARACTER SET`, `RESET` deles, `RESET ALL`, `DISCARD ALL`, `UPDATE pg_settings` e `set_config(…)` deles. A recusa volta para o agente como um erro. As suas próprias abas não são afetadas. No modo Livre o agente ainda pode mudar esses ajustes de forma indireta, com um bloco `DO` no PostgreSQL ou `PREPARE` e `EXECUTE` no MySQL (o `EXECUTE` pede confirmação antes); a análise feita pelo servidor continua limitando cada chamada a um único comando.

**O database que ele usa** começa como o da aba. O agente pode ir para outro com um `USE` (MySQL e MariaDB), e fica nele, também depois de uma troca de modo ou de uma conexão perdida, até você escolher outro database para a aba: aí o próximo comando dele roda nesse. Com a transação dele aberta, num banco SQL, ele só muda quando ela termina. O diálogo antes de um comando diz o database em que ele vai rodar, e o seu sim vale só para esse. Se a sessão já está em outro, o diálogo volta e diz `Nada foi executado: o banco não é mais o da pergunta anterior.` Se o servidor não diz em que database a sessão está, o comando é recusado.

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

## MongoDB

Numa conexão MongoDB o agente escreve JavaScript do shell do MongoDB, com os métodos do [guia do MongoDB](mongodb.md#o-editor), um comando por chamada. Um `SELECT` também roda (veja [SQL no MongoDB](mongodb-sql.md)). As variáveis ficam para as próximas chamadas dele. A aba, as teclas e os dois modos são os mesmos; o que muda está abaixo.

**Leitura** funciona em qualquer servidor. O agente só pode ler: uma escrita, uma mudança de estrutura ou um comando administrativo é recusado antes de chegar ao servidor. O MongoDB não tem sessão somente leitura, então quem recusa é o databasetui, e não o servidor: para uma garantia total, use uma conexão cujo usuário só tenha o papel `read` (veja [Segurança](mongodb.md#segurança)).

**Livre** pede um replica set ou um cluster shardado. Num servidor standalone não há transação para você confirmar, então `Ctrl+L` continua em Leitura e diz `MongoDB standalone: sem transação para confirmar, use o modo Leitura.` Antes de a aba conectar, o databasetui ainda não sabe que tipo de servidor é: o modo muda para Livre, e o primeiro script do agente é recusado com essa mesma mensagem. Tecle `Ctrl+L` de novo para voltar.

### Confirme logo o que ele escreveu

A primeira escrita do agente abre a transação, e `F7` faz commit ou `F8` faz rollback com a aba IA focada. O servidor encerra a transação **cerca de 60 segundos depois que ela abre**, e não depois de 10 minutos parada: leia a alteração e decida na hora. Se o tempo acaba, nada dela foi salvo, e a barra de status avisa.

O MongoDB também não tem savepoints. Quando um comando do agente falha ou passa do `query_timeout`, tudo o que ainda não teve commit é desfeito, inclusive o que os comandos anteriores escreveram. O agente é avisado e pode escrever de novo. Recusar uma operação mantém o que os comandos anteriores escreveram. O que o mesmo comando escreveu na transação antes da pergunta também fica, à sua espera, a não ser que tenha sido ele que abriu a transação: aí é desfeito.

### Quando ele pergunta

| O agente quer rodar | Conexão normal | Produção |
|---|---|---|
| uma escrita que cabe na transação | roda | roda |
| `deleteMany({})`, `updateMany({}, …)` ou um `bulkWrite` com uma dessas | roda | pergunta |
| o que não cabe nela: mudanças de estrutura (`createIndex`, `createCollection`, `drop`, `dropDatabase`, `renameCollection`…), `$out`, `$merge`, escritas em coleções capped ou time-series | pergunta | pergunta |
| um comando administrativo, ou uma escrita em `admin`, `config`, `local` ou numa coleção `system.*` | pergunta | pergunta |

O que não cabe na transação é definitivo assim que roda, e antes faz o commit do que o agente já tinha escrito. O diálogo diz cada uma dessas coisas numa linha:

- `Isto roda fora da transação e não pode ser desfeito.`
- `Também salva o que o agente escreveu antes.`
- `Coleção capped: documentos novos apagam os mais antigos.`

`y` roda a operação; `n` ou `Esc` recusa, e o script para ali. **`Enter` não faz nada** nesse diálogo, e o `y` só vale depois de um instante sem digitar, como em [Segurança em produção](production-safety.md#mongodb). O diálogo só abre enquanto a aba IA daquela aba do editor está com o foco. Até lá a barra de status mostra que teclas levam a ele: `Alt+5: agente de loja.js espera você`. A espera não conta no `query_timeout`. Ocultar o painel recusa.

O diálogo mostra a operação inteira, com duas exceções:

- **Documentos a inserir:** ele mostra o primeiro, com os textos de mais de 80 caracteres cortados, e diz quantos são e o tamanho.
- **Um `bulkWrite` que fica na transação**, que pergunta em produção: ele mostra as operações que esvaziam ou mudam uma coleção inteira, e só conta as outras (das inserções, mostra a primeira). Essas são o que o agente pode fazer sem perguntar, e esperam o seu `F7` ou `F8`.

O agente não consegue perguntar sobre uma operação com mais de 4.000 caracteres: ele é avisado para usar uma menor.

### O que aconteceu com as escritas dele

Quando algo dá errado, parte do que o agente escreveu pode estar salva e parte não. A aba IA lista cada escrita, e o agente recebe a mesma lista, para não escrever nada duas vezes:

- `Salvas`: estão no banco.
- `Não salvas`: nada delas ficou.
- `Ninguém sabe se estas foram salvas: confira os dados`: a resposta do servidor não veio, ou a operação pode ter parado no meio. Olhe os documentos antes de pedir ao agente que continue.
- `Na transação aberta`: esperam o seu `F7` ou `F8`.

A barra de status traz a contagem, como `Escritas do agente: salvas 1, perdidas 2, incertas 1. Aba IA: Alt+5.`

## O que vai para o provedor

Com o provedor Anthropic, cada pergunta envia:

- O **prompt de sistema**: o papel, as regras de trabalho, o motor e a versão, o banco atual, o caminho de busca de schemas e, quando há no máximo 200 tabelas e views no cache, os nomes delas. Acima disso, o agente usa `list_tables`. Ele também traz o modo; uma troca posterior vai como mensagem.
- As suas **perguntas** e as mensagens anteriores do próprio agente, inclusive o resumo do raciocínio.
- Os **resultados das ferramentas**: schemas e tabelas (do cache de metadados); de cada tabela que ele descreve, as colunas, a chave primária, os índices (nomes e colunas), as chaves estrangeiras e as chaves estrangeiras de outras tabelas que apontam para ela; e as linhas de cada `run_sql`, cortadas como descrito [abaixo](#limites-e-custo). São linhas reais do seu banco. No MongoDB eles são, de cada coleção que ele descreve, os campos com os tipos (de uma amostra dos documentos) e os índices, e, de cada `run_query`, os documentos, o que o script imprimiu e as respostas às escritas.
- O **contexto do editor**, só quando o agente o pede (`get_editor_context`): o statement sob o cursor ou a seleção, e o último executado na aba, com um resumo do resultado.

A chave de API vai como credencial do pedido e em mais nenhum lugar. Não há mascaramento de colunas nem restrição por conexão: o que o usuário da conexão consegue ler, o agente consegue enviar. Na primeira pergunta numa conexão, um aviso diz o provedor e o modelo e pede para aceitar (`Enter`). A aceitação é salva junto da conexão como `ai_notice_accepted = true` no `connections.toml` e não é perguntada de novo; recusar (`Esc`) não envia nada e mantém o texto que você digitou.

Os comandos do agente entram no histórico da Saída marcados com `[IA]`, com os seus resultados, como os seus.

## Limites e custo

As opções de `[ai.agent]` no `config.toml` limitam o que o agente faz (veja a [referência de configuração](../reference/config.md#aiagent)):

| Opção | Padrão | O que limita |
|---|---|---|
| `max_rows` | `200` (1 a 5000) | Linhas de um resultado enviadas ao modelo. Quando há mais, ele é avisado de quantas vieram e de que existem mais, e uma consulta é interrompida (um comando que escreve roda até o fim) |
| `max_steps` | `30` (1 a 200) | Chamadas de ferramenta por pergunta. No limite o agente para e a aba avisa; pergunte de novo para continuar |
| `query_timeout` | `60` (1 a 3600) | Segundos por comando. No limite o comando é cancelado no servidor e o agente recebe um erro |

Um resultado enviado ao modelo também tem limites fixos: no máximo 32 KB de texto, e cada célula cortada em 500 caracteres. Valores binários vão como `<N bytes>`. Os erros do banco voltam para o agente como erros que ele consegue ler e corrigir.

O provedor e o modelo ficam em `[ai]` e `[ai.providers.<nome>]`: por padrão `claude-opus-5-5` com esforço `high`. Os tokens de cada pergunta (entrada, saída e lidos do cache) aparecem depois da resposta; não há conversão para dinheiro, porque os preços mudam. Uma investigação longa, com muitas chamadas, custa mais: use "nova conversa" (`Ctrl+N`) ao mudar de assunto, e um `effort` ou `max_steps` menor para gastar menos.
