---
title: Limitações conhecidas
description: O que o databasetui não faz.
---

Coisas que o databasetui não faz, ou faz diferente do que você poderia esperar, agrupadas por área.

## Editor

- O editor move o cursor por caractere, não por grafema: uma letra com acento combinante
  pede duas teclas de seta (o cursor fica na célula da letra sobre o acento), e sequências
  de emoji ligadas por ZWJ são desenhadas como emojis separados. Caracteres invisíveis de
  direção e formatação (como `U+202E` ou `U+200B`, e os preenchimentos Hangul em branco) aparecem como um `·` apagado; o texto
  nunca muda e copiar mantém os caracteres reais.
- O `trim_trailing_whitespace` do `.editorconfig` também apara dentro de literais de
  string SQL de várias linhas.

## SQL e execução

- Os statements são separados por `;` e linhas em branco, sem um parser SQL completo;
  por isso o corpo de um `CREATE TRIGGER ... BEGIN ...; END` (ou qualquer statement com
  `;` ou linha em branco) é dividido em pedaços inválidos. O comando `DELIMITER` do
  cliente `mysql` não é SQL e não existe aqui: um script que o usa falha com a mensagem do
  servidor.
- Uma aba no modo manual mostra `TX?`, e pergunta antes de fechar, enquanto um statement
  ainda roda ou segura uma página de linhas, mesmo sem transação aberta ainda.
- A conferência de produção lê os tokens do statement; ela não olha dentro de código que
  roda depois ou a partir de texto: `PREPARE` / `EXECUTE`, os corpos de triggers, funções
  e procedures (nem o `CALL` que as executa) e blocos `DO` do PostgreSQL. `ALTER … DROP
  COLUMN` e um `WHERE` sempre verdadeiro também não são detectados.
- As senhas são apagadas da memória em melhor esforço: o driver do banco guarda as
  próprias cópias enquanto uma conexão existe.
- A posição de erro do SQLite é de melhor esforço; alguns erros vêm sem ela.
- `COPY … FROM STDIN` / `TO STDOUT` não é suportado (use um arquivo no servidor ou o
  `\copy` do `psql`), nem o `LOAD DATA LOCAL` do MySQL.
- Túneis SSH não existem no Windows, e um aviso do `~/.ssh/config` só aparece no formulário
  e no Testar conexão (veja [Túneis SSH](../guides/ssh-tunnels.md)).
- Quando uma seleção executa vários statements, um `SELECT` que não é o último para na
  primeira página de 500 linhas (registrado como `500+ linhas`) para não segurar os
  seguintes; execute-o sozinho para percorrer todas as linhas. Escritas com `RETURNING`
  sempre vão até o fim.
- Um parâmetro `${...}` ou `#{...}` só é reconhecido quando fecha na mesma linha, e um
  `:nome` colado depois de um nome (`a[lo:hi]`) não é parâmetro. O "ir para o erro" da Saída
  não encontra um statement que rodou com parâmetros (veja
  [Parâmetros na query](../guides/editor.md#parâmetros-na-query)).
- Executar parte do statement só oferece partes entre parênteses: um ramo de `UNION` ou o
  `SELECT` de um `INSERT … SELECT` não aparecem. A parte executa como está escrita, sem os
  CTEs de que dependa (veja
  [Executar parte do statement](../guides/editor.md#executar-parte-do-statement)).

## PostgreSQL

- As sessões PostgreSQL rodam com `TimeZone = UTC` (a biblioteca do driver define isso),
  então valores `timestamptz` aparecem com `+00` e `now()::date` é a data em UTC.

## MySQL e MariaDB

- Um `CALL` mostra só o primeiro result set da procedure (uma mensagem
  diz quantos outros ela devolveu), e no MySQL a aba mostra `TX?` depois de um `CALL`,
  porque a procedure pode ter feito commit ou aberto uma transação (o MariaDB informa).
- Colunas `JSON` do MariaDB aparecem como texto (o servidor as envia como `LONGTEXT`).
- Um resultado vazio de `SELECT` ou `RETURNING`, e a consulta que o
  databasetui faz depois de `CALL`, `SET … autocommit` e `USE` para acompanhar o estado da
  transação, zeram o `SHOW WARNINGS`, que então não descreve mais o seu statement.

## MongoDB

- Os campos de uma coleção, no painel Bancos, no autocomplete e para o agente de IA, vêm de
  uma amostra dos seus documentos (100 por padrão, `sample_size` em
  [`[mongodb]`](config.md#mongodb)), então um campo que poucos documentos têm pode não
  aparecer, e a amostra muda a cada vez que a coleção carrega.
- Os caminhos de campo vão até 3 nomes (`a.b.c`), e só os 100 primeiros elementos de cada
  array são olhados. Um campo cujo nome tem ponto (`"a.b"`) aparece com o mesmo nome do
  campo `b` dentro do documento `a`, na árvore e na descrição da coleção.
- O autocomplete não sugere os estágios que só o Atlas (`$search`, `$vectorSearch`…) ou um
  cluster shardado (`$shardedDataDistribution`) tem, e não há snippets, nem num `SELECT`.
- De SQL, só o `SELECT` roda, sem `WITH`, `UNION`, subconsultas, funções de janela nem
  `RIGHT JOIN`, e algumas respostas não são as de um banco SQL. O que ele aceita e o que é
  diferente está em [SQL no MongoDB](../guides/mongodb-sql.md).
- Num `SELECT`, o tipo de uma coluna cujo primeiro valor vem depois dos 100 primeiros documentos é
  `null` no JSON da linha de comando e do MCP. Os valores estão certos.
- Uma coleção criada pela primeira inserção nela não é sugerida até os metadados recarregarem
  (`R` no painel Bancos, ou "Recarregar metadados").
- As transações pedem um replica set ou um cluster shardado: num servidor standalone a aba fica
  em autocommit. O servidor encerra uma cerca de 60 segundos depois que ela abre, e uma operação
  que falha nela perde tudo o que ela guarda, porque não há savepoints. Mudanças de estrutura,
  `$out`, `$merge`, comandos administrativos e escritas em coleções capped ou time-series rodam
  fora e antes fazem o commit do que a transação guarda (veja
  [Transações](../guides/transactions.md#mongodb)).
- Enquanto uma página de resultados espera para ser lida, o databasetui não olha se o servidor
  encerrou a transação: você fica sabendo no próximo statement, página ou commit.
- Para perceber que o servidor encerrou a transação, o databasetui lê um documento da coleção em
  que você escreveu por último. Um usuário do banco que pode escrever nela, mas não ler, perde a
  transação nesse momento.
- O explain só aceita um `SELECT`, ou um `find` ou `aggregate` com que o statement termine, e nunca
  vê o que a transação aberta escreveu.
- Um script cancelado ou que falhou deixa o que já tinha escrito fora de uma transação. A
  mensagem conta as operações de escrita que completaram; de um `updateMany`, um
  `deleteMany`, um `$out` ou um `$merge` que falhou ela só diz que alguns documentos podem
  ter mudado.
- `insertOne` e `insertMany` não põem o `_id` que geram no objeto do script: pegue-o na
  resposta (`insertedId`, `insertedIds`).
- Os argumentos de uma chamada podem somar até 16 MB, então um `insertMany` ou `bulkWrite`
  grande precisa ser dividido.
- Um `bulkWrite` com `{ordered: false}` informa só o primeiro erro, e numa transação para
  nele.
- Um laço de corpo vazio com `;` (`while (next());`) é erro de sintaxe fora de um bloco ou de
  uma função, porque o `;` termina o statement: escreva `while (next()) {}`.
- Um script enviado pela linha de comando ou pelo MCP devolve só o resultado do último
  statement; o que um statement anterior achou não aparece (imprima para ver no `log`).
- O `describe` (e o `describe_table` do MCP) recebe inteiro um nome de coleção com ponto:
  `a.b` é a coleção `a.b`, nunca a `b` de um database `a`. Dê o database com `-d` (no MCP,
  `schema` ou `database`).
- As coleções `system.*` não aparecem na árvore, no `show collections`, no `tables` nem no
  `list_tables`, e o `describe` não as descreve.
- O `log` de uma resposta do MCP para em 16 KB (as primeiras linhas, e depois uma linha
  dizendo que foi cortado); a linha de comando guarda até 1 MB.
- O agente de IA só funciona no modo Leitura num servidor standalone, que não tem uma transação
  para você confirmar (veja [Agente de IA](../guides/ai-agent.md#mongodb)).
- O Formatar SQL deixa um script do MongoDB como está, e um `SELECT` dentro dele também.

## Autocomplete

- `SET search_path` e `ATTACH` digitados numa aba não mudam as sugestões
  (PostgreSQL e SQLite usam o search path da conexão como foi carregado); no MySQL e no
  MariaDB um `USE` muda.
- Uma conexão com senha ou túnel SSH só carrega os metadados sozinha
  depois que você conectou a ela uma vez nesta execução (ou se a senha está no keyring e
  o túnel está aberto); antes disso, `Ctrl+Space` pede o que falta.
- O analisador lê tokens, não uma gramática SQL completa, então sintaxe
  incomum (extensões de fornecedor, corpos procedurais longos) pode ficar sem sugestões
  ou com sugestões erradas; ele nunca trava a digitação. Numa tabela com partições só a
  tabela-mãe é sugerida.
- O idioma das descrições dos snippets embutidos é fixado quando o databasetui
  abre.

## Agente de IA

- O modo Leitura é garantido pelo banco (uma transação somente leitura no PostgreSQL, no
  MySQL e no MariaDB; a abertura do arquivo somente para leitura no SQLite), além de uma
  checagem do statement. Uma transação somente leitura protege dados e schema, mas não
  impede funções administrativas que não escrevem em tabela (como `pg_terminate_backend`)
  nem extensões que abrem outra conexão (como `dblink`). Para uma garantia total, use uma
  conexão cujo usuário de banco só tenha `SELECT`. O MongoDB não tem sessão somente leitura: lá
  é o próprio databasetui que recusa o que não é leitura, e a garantia total é um usuário com o
  papel `read`.
- O agente tem uma sessão de banco própria: ele não vê o que a sua aba ainda não
  confirmou, e a sua aba não vê as alterações pendentes do agente. Essa sessão mantém o
  `sql_mode` sem `ANSI_QUOTES` e `NO_BACKSLASH_ESCAPES` (MySQL, MariaDB) ou
  `standard_conforming_strings` ligado (PostgreSQL), e o agente não consegue mudá-los, nem
  o conjunto de caracteres do cliente ou o `autocommit`.
- O modo Livre mantém as escritas do agente numa transação, mas um statement do MySQL ou
  do MariaDB que faz commit sozinho (DDL) efetiva de uma vez tudo o que está pendente
  depois que você o aprova, e não pode ser desfeito.
- Uma transação do modo Livre parada há 10 minutos é desfeita pelo servidor no PostgreSQL e
  no MariaDB. O MySQL não tem esse ajuste: nele, as alterações pendentes seguram o lock nas
  linhas até você fazer commit ou rollback. No MongoDB o servidor encerra a transação cerca
  de 60 segundos depois que ela abre, parada ou não, e qualquer comando do agente que falha
  desfaz o que ainda não teve commit.
- As APIs da Anthropic, da OpenAI e da xAI, o OpenRouter e o Ollama são suportados (não a API do
  Google diretamente, nem o LM Studio e outros servidores locais); não há mascaramento de colunas, e as linhas que o
  agente lê são enviadas ao provedor (com um modelo local, um programa na sua máquina). As conversas não são salvas entre execuções, e o
  modo sempre começa em Leitura. Veja o [guia do agente de IA](../guides/ai-agent.md).

## Formatter e planos

- O MySQL não tem árvore para um `UPDATE` ou `DELETE` de uma tabela só (8.0 e 8.4) nem
  para um `INSERT … VALUES` (8.0): o `EXPLAIN FORMAT=TREE` e o `EXPLAIN ANALYZE` respondem
  `<not executable by iterator executor>` sem executá-lo. O databasetui então pede o
  `EXPLAIN FORMAT=JSON` e mostra essa estimativa como texto bruto, com uma nota (o `Alt+E`
  acrescenta que o banco não mede). O MariaDB os executa sob `ANALYZE` (desfeito).
- O plano TREE do MySQL é lido de texto: uma operação que o databasetui não conhece continua
  sendo um nó, mas sem o objeto; o texto bruto sempre tem tudo. As linhas reais do MySQL
  são médias por loop e podem aparecer com fração.
- Planos: o SQLite não tem `ANALYZE` e o MySQL antes do 8.0.16 não tem árvore (só o JSON
  bruto); a aba Plan avisa. Uma aba Plan não é salva na sessão, como qualquer aba de
  resultado.
- O formatador não tem parser de SQL: trabalha com os statements que reconhece pelas
  primeiras palavras-chave e com uma estrutura rasa, e um statement que não conhece fica
  intacto. Um `CREATE TRIGGER`/`PROCEDURE` com corpo `BEGIN … END` fica como está (uma
  linha em branco entre o cabeçalho e o `BEGIN` ainda o divide). Em larguras estreitas
  (`max_line_length` de 40) uma chamada curta pode quebrar por causa do texto que vem
  depois dela, e a linha de um frame de janela (`ROWS BETWEEN … AND …`) nunca quebra.
- O `Ctrl+Alt+L` é do bloqueio de tela no KDE, no Xfce e no Cinnamon; use `Alt+Shift+F` lá.

## Vim

- Os atalhos globais têm prioridade sobre o vim em todos os modos, então na
  inserção `Ctrl+W` fecha a aba em vez de apagar uma palavra (e `Ctrl+H` abre o
  substituir).
- As colunas do visual de bloco são chars, não colunas da tela, então com tabs
  ou caracteres largos um bloco pode parecer irregular.
- Os padrões da busca e do `:s` usam a sintaxe do crate `regex` (mais `\<`,
  `\>`, `\c` e `\C`), não o dialeto de regex do próprio vim (`\v`, `\(…\)`, `\{n}` e
  afins).
- Sem macros, registradores nomeados, marcas além de `'<` / `'>`, `>` / `<`,
  `gu` / `gU`, modo de substituição, `Ctrl+a` / `Ctrl+x`, `H M L` nem `zz`.
- A troca de teclado pela paleta de comandos vale até você sair; defina `keymap` no
  `config.toml` para mantê-la.

## Terminal e área de transferência

- Muitos terminais mandam `Ctrl+Backspace` como `Ctrl+H` (byte `0x08`), então ele abre o
  substituir em vez de apagar uma palavra.
- Ao abrir, o databasetui faz uma única pergunta ao terminal: se ele suporta o protocolo de
  teclado do kitty. A pergunta vem depois de desenhar a primeira tela, então a tela nunca
  espera por ela, mas as teclas digitadas antes da resposta só são tratadas quando ela
  chega: por SSH, uma ida e volta pela rede; num terminal que nunca responde, até 2
  segundos (e o protocolo conta como não suportado). Nada mais na inicialização espera o
  terminal.
- Com o clipboard do sistema em uso, uma cópia muito grande é formatada na thread da
  interface e pode travá-la por um instante.
- Uma cópia acima do limite do OSC 52 (1.000.000 bytes de base64) não é enviada ao
  terminal; veja as [notas sobre o clipboard](../guides/results.md#clipboard).

## Exportação

- Exportar "todas as linhas" só re-executa statements somente de leitura (um `SELECT`, ou
  um `WITH` sem `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) numa conexão nova; para o
  resto só dá para exportar as linhas carregadas.
- Um `.part` deixado por uma queda impede exportar para aquele destino até você removê-lo.
- O JSON reformatado no visualizador de valores serve só para leitura; copiar entrega o
  texto original.

## Filtros e busca

- O filtro de Bancos só vê os nós já carregados (expanda antes uma conexão ou schema).
- A busca na grade só vê as linhas carregadas (role até o fim, por exemplo com `G` ou
  `Ctrl+End`, para carregar o resto); num resultado muito grande ela pausa depois de
  250.000 células e `n` / `N` continuam de onde pararam.
