# M4 — Postgres, MySQL e MariaDB — Design

Data: 2026-11-30
Status: revisado (verificação do construtor feita), aguardando aprovação
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§5, 7.3, 7.3.1, 7.4, 7.6, 7.12, 7.13, 7.16, 8)
Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` (linha M4)
Pendências incluídas: `2026-11-28-m1-followups.md` (seção "M4") e o item "Exports: connect is not cancellable" de `2026-11-29-m2-followups.md`.

## 1. Intenção

Até o M3 o `dbtui` só fala com SQLite. O usuário trabalha de verdade com Postgres,
MySQL e MariaDB, preenchendo host, usuário, senha e porta; alguns servidores só
são acessíveis por túnel SSH (que chega no M5). O M4 liga o app a esses bancos com
a mesma qualidade do resto: a UI nunca trava, cancelar interrompe o servidor de
verdade, a senha nunca vai para arquivo e um comando destrutivo em produção nunca
roda por engano.

O projeto é open source e vai receber contribuições: a camada de drivers precisa
ser **uma só forma de escrever driver**, com regras explícitas e testada contra os
servidores reais, nas versões mínima e mais recente de cada banco.

O usuário delegou todas as decisões técnicas ao arquiteto do projeto (este
documento); ele participa como usuário final.

## 2. Objetivos

1. Drivers **PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+**, atrás do mesmo trait
   `Driver`/`Session`, com tipos mapeados para `Value` e metadados completos
   (schemas, tabelas, views, colunas, índices, FKs).
2. **Formulário de conexão de rede**: host, porta, usuário, senha, database
   padrão, TLS, produção e modo de transação; botão **Testar conexão** (objetivo 2
   do spec, ainda não feito).
3. **Senhas no keyring** do sistema; sem keyring, pede na hora e guarda só em
   memória (§7.6).
4. **Postgres lista todos os databases** do servidor na árvore, cada um com sua
   conexão física sob demanda; MySQL/MariaDB listam os schemas de uma conexão
   (§7.3.1). Cada aba escolhe **conexão + database**.
5. **Aviso de versão mínima**: conectar numa versão antiga avisa e deixa tentar (§5).
6. **Cancelamento nativo** por banco, amarrado ao statement em execução (§7.3).
7. **Transações** (§7.16): autocommit padrão, modo manual por aba, `Commit` e
   `Rollback`, indicador `TX`, confirmação ao fechar aba/app com transação aberta.
8. **Conexões de produção** (§4, §7.12): indicador vermelho, confirmação de
   comandos destrutivos, modo manual por padrão.
9. **Erro com posição**: o Output guarda a posição do erro e selecionar o erro leva
   o cursor do editor até ela (§7.13).
10. **Docker compose** com a matriz de versões e testes de integração dos drivers
    (§8), rodando também na CI.
11. As **pendências do M4** (seção 7 deste documento).

## 3. Não-objetivos (M4)

- Túnel SSH (M5). O formulário só reserva espaço conceitual para ele; quem precisa
  de túnel antes do M5 usa um `ssh -L` manual e aponta a conexão para `127.0.0.1`.
- EXPLAIN (M7): o trait **não** ganha `explain` agora.
- Autocomplete (M6): o cache por (conexão, database) é preparado, mas não consumido.
- Colar uma URL de conexão (`postgres://…`): o usuário preenche campos.
- Parâmetros (`$1`, `?`) em queries do usuário, `LISTEN/NOTIFY`, `COPY … FROM STDIN`,
  `LOAD DATA LOCAL`, o comando `DELIMITER` do cliente `mysql` (não é SQL; um script
  com `DELIMITER` falha com a mensagem do servidor).
- Certificado de cliente (mTLS). Só verificação do servidor, com CA opcional.
- Windows.

## 4. Anti-objetivos (falhas mesmo que funcione)

- **UI parada** esperando rede: conectar, keyring, cancelar, commit ao sair — tudo
  fora da thread de UI e com limite de tempo.
- **Senha em texto puro** em qualquer arquivo, log, histórico ou mensagem de erro
  (inclusive no `Debug` das estruturas).
- **`TX` mentindo para o lado seguro errado**: o indicador pode mostrar uma
  transação que já não existe (o usuário só confirma à toa), mas o design evita o
  contrário — sumir com o `TX` enquanto a transação continua aberta — sempre que o
  banco der meios de saber.
- **Cancelar a query errada**: um cancelamento atrasado nunca atinge o statement
  seguinte.
- **Perder trabalho**: fechar aba ou app com transação aberta nunca faz commit nem
  rollback sem perguntar.
- **Fluxo do SQLite piorar**: todos os testes do M1–M3 continuam passando.

## 5. Abordagens consideradas

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) `sqlx` para os três bancos** (já usado no SQLite) | uma pilha de driver só; o spec escolheu; um contribuidor aprende um modelo; TLS por `rustls` igual nos três | o `sqlx` não expõe o estado de transação do protocolo nem o *cancel request* do Postgres: `TX` vem do acompanhamento dos statements e o cancelamento usa uma conexão auxiliar | **Escolhida** |
| B) `tokio-postgres` + `mysql_async` (sqlx só no SQLite) | cancel request nativo do Postgres | três pilhas, conversões de tipo em dobro, mais dependências; **nenhuma das duas expõe o estado de transação** (verificado no código: `tokio-postgres 0.7.18`, `mysql_async 0.36.2`), então não melhora o `TX` | descartada |
| C) Fork/patch do `sqlx` para expor o estado de transação | `TX` exato | prende o projeto a um fork; contribuidores e atualizações sofrem | descartada |

## 6. Desenho

### 6.1 Execução dos statements do usuário: protocolo de texto

Os statements digitados pelo usuário rodam com `sqlx::raw_sql` — protocolo
*simple query* no Postgres e `COM_QUERY` no MySQL/MariaDB —, não com prepared
statements. Motivos:

- **todo tipo vira texto** no protocolo de texto, então tipos desconhecidos
  (extensões, enums, arrays, `point`, `tsvector`, geometria do MySQL) aparecem como
  `Value::Other(texto)` em vez de falhar (§7.4: "tipos não mapeados nunca fazem a
  query falhar");
- statements que o protocolo binário/prepared não aceita no MySQL e statements de
  sessão (`SET`, `USE`, `BEGIN`) funcionam como no cliente oficial;
- sem cache de prepared statements crescendo com cada query digitada.

O tipo de cada coluna (OID no Postgres, `ColumnType` no MySQL) decide a variante de
`Value`, convertendo o texto: inteiros → `Int` (o que não couber em `i64`, como
`BIGINT UNSIGNED` grande ou `numeric`, vira `Decimal`), `float4/8`/`FLOAT`/`DOUBLE`
→ `Float`, `numeric`/`DECIMAL` → `Decimal`, `bool`/`TINYINT(1)` → `Bool` **só no
Postgres** (no MySQL `TINYINT(1)` continua inteiro, como o servidor diz),
`bytea`/`BLOB`/`BINARY` → `Bytes`, `json`/`jsonb`/`JSON` → `Json`, `uuid` → `Uuid`,
datas e horas → `Date`/`Time`/`Timestamp` no texto do servidor, resto → `Other`.
Texto que não converte vira `Other` com o texto original (nunca erro).

Metadados e queries internas usam queries preparadas com parâmetros (nunca
concatenação de identificadores).

**Sessão igual à do cliente oficial.** No MySQL/MariaDB, o sqlx por padrão acrescenta
`PIPES_AS_CONCAT` (e `NO_ENGINE_SUBSTITUTION`) ao `sql_mode` e força
`time_zone='+00:00'`. Isso muda o significado de `||` e de `NOW()`/`TIMESTAMP`, então
o driver desliga os dois e mantém os padrões do servidor. O `utf8mb4` continua, porque
a conversão de texto depende dele. No Postgres, as opções são montadas campo a campo,
sem ler variáveis `PG*` nem o `.pgpass` (ver §6.3).

### 6.2 Conexões, formulário e `connections.toml`

`ConnectionParams::Network` ganha campos, todos com `#[serde(default)]` para que
arquivos antigos continuem lendo:

```toml
[[connection]]
id = "…"
name = "app prod"
kind = "postgres"          # postgres | mysql | mariadb | sqlite
production = true
host = "db.example.com"
port = 5432
user = "app"
database = "app"           # opcional
password = "keyring"       # keyring | ask | none
tls = "prefer"             # disable | prefer | require | verify-ca | verify-full
tls_ca = "/path/ca.pem"    # opcional, usado nos modos verify-*
transactions = "default"   # default | auto | manual   (default: manual se production, senão auto)
```

- Portas padrão sugeridas pelo formulário ao trocar o tipo: 5432 / 3306 / 3306.
- `tls = "prefer"` é o padrão: tenta TLS e aceita sem. `verify-ca`/`verify-full`
  usam as raízes do sistema (via `rustls`) mais `tls_ca`, se houver.
- `password = "keyring"`: senha no keyring. `ask`: nunca guardada, pedida a cada
  conexão física nova do processo (e mantida em memória até o app fechar).
  `none`: conecta sem senha (trust/peer).
- O formulário mostra os campos de rede só para Postgres/MySQL/MariaDB e o campo
  de caminho só para SQLite. A senha é digitada mascarada (`•`); ao editar uma
  conexão, o campo vem vazio com a dica "deixe vazio para manter a senha salva".
- **Testar conexão** (`Ctrl+T` dentro do formulário e botão na linha de ações):
  conecta numa task, sem salvar, com timeout, e mostra no formulário "OK — versão
  X" ou o erro. Pode ser cancelado com `Esc`; nunca trava o formulário.
- Trocar `kind` de uma conexão existente invalida a senha salva (outra conta).

### 6.3 Segredos

- Módulo `secrets`: trait `SecretStore` (get/set/delete por id de conexão) com
  duas camadas: **cache em memória do processo** e **keyring** do sistema.
- Crate `keyring` na versão estável mais recente, com o backend Secret Service
  **em Rust puro** (`zbus`, sem `libdbus` — o binário continua único) no Linux e o
  nativo no macOS. Serviço `databasetui`, usuário = id da conexão.
- Toda chamada ao keyring roda em `spawn_blocking` com **timeout de 5 s** (o Secret
  Service pode ficar esperando o desbloqueio do chaveiro). Timeout, erro ou ausência
  de Secret Service = keyring indisponível; o app avisa uma vez por processo e passa
  a usar só a memória.
- Fluxo ao conectar (dentro do worker): memória → keyring → se não houver senha,
  o worker reporta `ConnectFailed(DbError::PasswordRequired)`; a UI abre o modal de
  senha (mascarado), guarda na memória e repete a ação que pediu a conexão
  (executar, expandir a árvore, exportar, testar). Falha de autenticação com senha
  guardada também reabre o modal (com a mensagem do servidor); a senha nova
  substitui a velha na memória e, no modo `keyring`, no keyring.
- Salvar o formulário com senha digitada grava no keyring (em background, com
  aviso se falhar: "a senha ficará só nesta sessão"); apagar a conexão apaga a
  senha.
- `ConnectionConfig` nunca carrega senha. A senha viaja num tipo `Secret`, cujo
  `Debug`/`Display` imprimem `***` e que zera a memória ao ser descartado (crate
  `zeroize`). Mensagens de erro de driver passam por um filtro que remove a senha
  se o servidor ecoá-la.
- **Requisito rígido:** a senha nunca é impressa, registrada em log, persistida ou
  mostrada. **Melhor esforço:** zerar a memória, porque as opções de conexão do sqlx
  guardam cópias comuns em `String` (limitação documentada). Por isso as opções do
  sqlx nunca são formatadas com `Debug` em lugar nenhum; elas derivam `Debug`, e isso
  imprimiria a senha.
- `password = "none"` não envia senha e **ignora** `PGPASSWORD` e `.pgpass`
  (`PgConnectOptions::new_without_pgpass`), para que o comportamento dependa só do
  que está na conexão salva.

### 6.4 Drivers

Um módulo por engine: `db/postgres.rs`, `db/mysql.rs` (MySQL e MariaDB, com
diferenças por `ServerVersion`), mais `db/net.rs` com o que é comum (opções TLS,
timeout, filtro de segredo, conversão de texto em `Value`).

- **Conectar**: timeout de **10 s** (`connect_timeout_secs` no `config.toml`).
  Conectar é cancelável: `F9` numa aba "conectando…" abandona a tentativa; o
  `Esc` mantém o sentido de edição, e a dica de status da aba diz `F9 cancela`.
  A conexão extra do "exportar tudo" também é cancelável (pendência do M2): ali
  o `Esc` do diálogo do export cancela.
- **Versão**: `ServerVersion` traz produto (PostgreSQL, MySQL, MariaDB) e versão
  numérica. O MariaDB é reconhecido pela string de versão mesmo quando o usuário
  escolheu `mysql` (e vice-versa): o driver segue o servidor real e o app avisa a
  divergência uma vez. Abaixo do mínimo (PG 13, MySQL 8.0, MariaDB 10.6): aviso
  `trf(Msg::ServerTooOld, …)` na barra de status, uma vez por conexão salva por
  processo; a conexão continua.
- **Cancelamento**: o `CancelHandle` passa a ser **por statement** (geração). Ao
  começar um statement o worker cria uma geração; cancelar uma geração já encerrada
  não faz nada. Por engine:
  - Postgres: conexão auxiliar curta (mesmas credenciais e TLS, timeout) que roda
    `SELECT pg_cancel_backend($pid)`, com o pid lido no connect
    (`pg_backend_pid()`);
  - MySQL/MariaDB: conexão auxiliar que roda `KILL QUERY <id>`, com o id lido no
    connect (`CONNECTION_ID()`);
  - SQLite: continua `sqlite3_interrupt` reenviado a cada 50 ms, agora só enquanto
    a geração estiver viva.
  Nos bancos de rede vai **um** cancelamento por pedido, não um a cada 50 ms. Se o
  statement não terminar em 5 s, um novo `F9` reenvia. Uma falha da conexão
  auxiliar aparece na barra de status, e a query continua rodando.
- **Um cancelamento nunca atinge o statement seguinte.** `pg_cancel_backend` e
  `KILL QUERY` agem sobre o que estiver rodando quando o servidor os processa. Por
  isso o worker **espera o cancelamento terminar** (timeout de 5 s) antes de
  começar qualquer statement novo nessa sessão. Se a conexão auxiliar não responder
  nesse prazo, o worker **fecha a conexão física** em vez de arriscar: isso é
  reportado como `Disconnected { tx_lost }`, com aviso, e a próxima execução
  reconecta. É um caso raro, e perder a conexão é preferível a cancelar o statement
  errado.
- **Liberar uma sessão com resultado pendente.** Isso acontece com uma nova execução
  na aba enquanto há resultado paginado, com Commit/Rollback, com a troca de
  database e com o corte da primeira página de um SELECT que não é o último
  statement (R16). Hoje o worker só descarta o future, e o sqlx então lê o resto do
  resultado antes da próxima query, que podem ser milhões de linhas. Regra:
  - **sem transação aberta**, ou no **MySQL/MariaDB** (onde `KILL QUERY` desfaz só
    o statement, não a transação), ou ao liberar para um **Rollback**: o worker
    cancela no servidor e depois drena o que restou (rápido);
  - **Postgres com transação aberta**, onde cancelar abortaria a transação inteira:
    o worker **drena sem cancelar**, preservando o trabalho do usuário. A aba mostra
    "descartando resultado…". Um `F9` nesse estado abre uma confirmação: cancelar
    mesmo assim aborta a transação (`TX!`). Só segue com o sim do usuário.
  Commit, Rollback e `UseDatabase` enfileirados atrás de um resultado pendente
  liberam a sessão por essa regra e só depois rodam. Eles **não** ficam presos
  esperando um `FetchMore`.
- **Conexão caiu** (erro de E/S, servidor reiniciou, ociosidade): o driver
  classifica o erro como `DbError::ConnectionLost`; o worker reporta e termina; a
  aba volta ao estado "sem sessão" e a próxima execução reconecta. Se havia
  transação aberta, a mensagem diz que ela foi perdida (o servidor a desfez).
- **Metadados**: Postgres por `pg_catalog` (schemas sem `pg_*` e
  `information_schema`, que ficam numa opção futura; tabelas, views, matviews,
  tabelas particionadas e estrangeiras; colunas com tipo formatado
  `format_type`, nulidade, default, PK; índices com colunas; FKs com colunas
  ordenadas). MySQL/MariaDB por `information_schema` (schemas sem os de sistema
  `mysql`, `sys`, `performance_schema`, `information_schema`).
- `has_database_level()`: Postgres `true`; MySQL/MariaDB `false` (o "database" é o
  schema); SQLite `false`.

### 6.5 Worker: comandos e eventos novos

- Comandos: `Commit`, `Rollback`, `SetTransactionMode(Auto|Manual)`,
  `UseDatabase(String)` (MySQL `USE`; no Postgres trocar de database = nova sessão).
- Eventos: `TxState { state }` sempre que o estado muda (ver §6.7), `Disconnected
  { error, tx_lost }`, `WorkerDied { message }`.
- `Started` passa a carregar o **offset em bytes** do statement no texto enviado
  pela UI, e `Failed` carrega a posição do erro **em bytes relativa ao statement**
  (§6.9).
- O `JoinHandle` do worker é vigiado por uma task que, se o worker entrar em pânico,
  envia `WorkerDied` (pendência do M1): a aba sai do estado "rodando", o Output
  registra o erro e a próxima execução cria uma sessão nova.
- `LoadMetadata` continua sendo servido entre runs; os comandos de transação
  também (enfileirados durante um run).

### 6.6 Databases, árvore, abas

- Árvore: `conexão → database → schema → tabela → (colunas, índices, chaves)` no
  Postgres; `conexão → schema → …` no MySQL/MariaDB e SQLite. No Postgres, os
  databases que não aceitam conexão (`datallowconn = false`) e os templates ficam de
  fora.
- No Postgres cada database expandido tem seu **próprio worker de metadados**,
  aberto sob demanda; `MetadataRequest`/`MetadataCache`/`NodeKey` passam a ser
  chaveados por **(conexão, database)** (pendência do M1). `Reload` numa conexão
  fecha todos os workers dela; numa database, só o daquela database.
- Cada aba tem `connection_id` **e** `database: Option<String>`. O seletor da aba
  (`Ctrl+K` hoje) vira dois passos quando o banco tem mais de uma database: escolhe
  a conexão, depois a database (lista carregada em background, com "carregando…";
  `Enter` direto usa a database padrão da conexão). Trocar de database:
  - Postgres: fecha a sessão da aba e abre outra na database nova (pede confirmação
    se houver transação aberta);
  - MySQL/MariaDB: `UseDatabase` na mesma sessão (também confirma se houver
    transação, porque `USE` não fecha a transação mas muda o contexto).
- Rótulo da aba e cabeçalho: `[pg:prod/app]` (conexão/database). Conexão de
  produção: rótulo na cor de produção (já existe) **e** um `●` vermelho antes.
- `file-connections.toml` já tem `database`; passa a ser preenchido e usado.
  A sessão restaurada também lembra a database da aba.
- Expandir uma database na árvore e apertar `Enter` numa tabela não muda a aba
  (comportamento atual mantido).

### 6.7 Transações

**Modos por aba**: `Auto` (padrão) e `Manual`. O modo inicial vem de
`transactions` da conexão (`default` = manual se `production`, senão auto). A
paleta e atalhos (definidos no plano, sem conflitar com `BINDINGS`) oferecem
**Commit**, **Rollback** e **Alternar autocommit/manual**.

**Como o modo manual funciona**:
- Postgres e SQLite: antes do primeiro statement de um run, se não houver
  transação aberta, o worker envia `BEGIN`. Statements de controle do usuário
  (`BEGIN`, `COMMIT`, …) seguem valendo.
- MySQL/MariaDB: `SET autocommit = 0` na sessão (manual) ou `= 1` (auto), o
  mecanismo nativo do servidor, que também cobre statements que o app não
  reconhece.
- **Postgres: statements que não rodam dentro de transação** (`VACUUM`,
  `CREATE/DROP/REINDEX … CONCURRENTLY`, `CREATE/DROP DATABASE`,
  `CREATE/DROP TABLESPACE`, `ALTER SYSTEM`, `CLUSTER` sem tabela, entre outros; a
  lista exata fica no plano, com testes). No modo manual e **sem** transação
  aberta, o worker não envia o `BEGIN` antes deles: o statement roda sozinho e o
  estado continua `Idle`. **Com** transação aberta, o app recusa o statement
  antes de enviá-lo, com `tr(Msg::TxBlocksStatement)` ("faça commit ou rollback
  antes"), para que um erro previsível não aborte o trabalho do usuário.
- Voltar para Auto com transação aberta pede confirmação: Commit, Rollback ou
  cancelar a troca.

**Estado de transação** (`TxState`): `Idle`, `Open`, `Failed` (Postgres: erro
dentro de transação — só aceita `ROLLBACK`; `COMMIT` vira rollback, e o app avisa
isso), `Unknown` (o app não consegue saber, ex.: depois de `CALL` de procedure
que pode dar commit).
- **SQLite**: estado real, lido com `sqlite3_get_autocommit` após cada statement.
- **Postgres / MySQL / MariaDB**: acompanhamento por um módulo puro e testado
  (`db::tx::Tracker`) alimentado com a classificação de cada statement executado e
  seu resultado. Regras:
  - `BEGIN`/`START TRANSACTION` → `Open`; `COMMIT`/`END`/`ROLLBACK` (não
    `ROLLBACK TO SAVEPOINT`)/`ABORT` → `Idle`; `PREPARE TRANSACTION` → `Idle`;
  - Postgres: erro com estado `Open` → `Failed`; `COMMIT`/`ROLLBACK` saem de
    `Failed`;
  - MySQL/MariaDB: statements com **commit implícito** (DDL, `LOCK TABLES`,
    `UNLOCK TABLES` com transação, `SET autocommit = 1`, `START TRANSACTION` dentro
    de transação, etc. — lista do manual de cada servidor) → `Idle` (ou `Open` no
    modo manual, onde a próxima instrução reabre);
  - modo manual MySQL: qualquer statement bem-sucedido que não seja
    COMMIT/ROLLBACK/commit implícito → `Open`;
  - Postgres: `CALL`/`DO` são determinísticos. Dentro de um bloco de transação, uma
    procedure não pode fazer commit; fora dele, não pode deixar uma transação
    aberta. Logo, o estado não muda.
  - **Erros de conexão perdida** → `Idle` com `tx_lost`.
- **Sincronizar com o servidor quando o acompanhamento não basta.** O `Tracker`
  continua puro e diz quando o estado ficou incerto. Nesses casos, o worker faz
  **uma** consulta curta logo depois do statement, na mesma sessão, antes de
  reportar:
  - MySQL/MariaDB, depois de `CALL`, `SET` que mencione `autocommit` e `USE`:
    `SELECT @@autocommit, DATABASE()`, mais `@@in_transaction` no MariaDB, que a
    tem. `@@autocommit` mudado pelo usuário troca o modo da aba (Auto/Manual) e o
    indicador. `DATABASE()` diferente atualiza a database da aba (rótulo, chave de
    metadados, arquivo lembrado). No **MySQL**, que não tem `@@in_transaction`,
    `CALL` com estado incerto vira `Unknown` (`TX?`), e fechar a aba pergunta;
  - Postgres: nenhuma consulta é necessária (o `USE` não existe; trocar de
    database é sempre uma sessão nova).
- Indicador no cabeçalho do editor e no rótulo da aba: `TX` (aberta), `TX!`
  (Failed, cor de erro), `TX?` (Unknown), e `MANUAL` (modo manual sem transação
  aberta, discreto).

**Fechar com transação aberta** (`Open`, `Failed` ou `Unknown`): fechar a aba,
`:q`, trocar de conexão/database, apagar ou editar a conexão em uso e sair do app
abrem um modal **Commit / Rollback / Cancelar** (no app: um modal por aba, em
ordem). Commit/Rollback rodam no worker (com timeout de 10 s); só depois do
sucesso a ação continua. Falha do commit mantém a aba aberta e mostra o erro.
`:q!` com transação aberta faz **rollback** sem perguntar (é o "descartar" do vim)
— documentado. Fechar o terminal/`SIGHUP` não pergunta; a conexão cai e o servidor
desfaz a transação.

### 6.8 Conexões de produção

- Antes de enviar um run numa conexão `production`, o app classifica cada
  statement (sobre tokens, `sql::statement`) e, se algum for destrutivo, abre um
  modal listando os statements perigosos e o motivo; `Enter` confirma, `Esc`
  cancela o run inteiro.
- **Destrutivo**: `DELETE` ou `UPDATE` sem `WHERE` no nível de topo (um `WHERE`
  só dentro de subquery não conta), inclusive quando estão dentro de uma CTE
  (`WITH x AS (DELETE …)`) ou na forma multi-tabela do MySQL; `DROP` (qualquer
  objeto); `TRUNCATE`. `ALTER … DROP COLUMN` e `DELETE … WHERE` com condição
  sempre verdadeira não são detectados (limitação documentada).
- Vale para F5, `<leader>r`, executar seleção, executar tudo e o "reabrir no
  editor" seguido de execução. Não vale para Commit/Rollback.
- Modo manual por padrão (§6.7).

### 6.9 Erro com posição

- A UI guarda, por statement do run, o **offset em bytes** dele no buffer e a
  versão do buffer no envio.
- Posição do erro por engine:
  - Postgres usa `position` (1-based, em caracteres do statement). A
    `internal_position` é ignorada, porque aponta para uma query interna (o corpo
    de uma função), não para o texto do editor;
  - MySQL/MariaDB extraem `at line N` da mensagem (posição = início da linha N do
    statement);
  - SQLite usa `sqlite3_error_offset`, lido do handle bruto logo depois da falha, em
    **melhor esforço**: se o sqlx tiver feito outra chamada que limpou o offset, o
    erro fica sem posição. Um teste confirma o caso comum (erro de sintaxe).
- O histórico guarda (offset do statement, posição do erro, chave da aba). No
  Output, `Enter` numa entrada de erro (ação "ir para o erro") ativa a aba e põe o
  cursor no ponto do erro **se** o texto do statement ainda estiver naquele offset;
  senão procura o statement no buffer; se não achar, avisa
  `tr(Msg::ErrorStatementGone)`.
- Ao falhar um run disparado do editor, o cursor **não** se move sozinho; a barra de
  status mostra o erro com "linha L, coluna C" quando houver posição.

### 6.10 Lexer e classificação (pendências do M1)

- Postgres: strings `E'…'` com escape por barra invertida, comentários `/* */`
  aninhados, e a varredura de tags dollar-quote em tempo linear (sem reescanear o
  resto do texto a cada `$`).
- MySQL: `-- ` só é comentário seguido de espaço ou fim de linha; `#` comentário;
  strings com barra invertida.
- `classify`: o statement é classificado pela instrução principal depois do `WITH`
  (`WITH … SELECT` = Select; `WITH … DELETE` = Delete) e um statement com CTE de
  modificação de dados conta como escrita (para o histórico, para o corte da
  primeira página do R16 e para a confirmação de produção).

### 6.11 Pendências do driver SQLite (M1)

Corrigidas no M4: erros engolidos ao re-preparar um resultado vazio; colunas
ocultas e geradas (`table_xinfo`); o argumento `schema` passa a valer (bancos
anexados com `ATTACH` aparecem como schemas); sink fechado reportado como
`Cancelled` em vez de erro real; `INSERT … RETURNING` já gravado e cancelado
durante a entrega passa a ser reportado como `Done` (o estado real do SQLite, via
`sqlite3_get_autocommit`/mudanças, diz se foi gravado).

### 6.12 Testes

- **Unitários**: `db::tx::Tracker` (tabela de statements × estado × engine),
  conversão texto → `Value` por tipo, classificação de destrutivos (incluindo CTE,
  subquery com WHERE, multi-tabela MySQL), lexer, parsing de posição de erro do
  MySQL, filtro de segredo, migração de `connections.toml` antigo, formulário.
- **Integração** (`tests/net_*.rs`): rodam contra `docker compose` com Postgres
  13 e 18, MySQL 8.0 e 8.4, MariaDB 10.6 e 11.4. Cobrem tipos, metadados,
  paginação, cancelamento (query longa: `pg_sleep`/`SLEEP`), transações (auto,
  manual, `BEGIN` manual, commit implícito do MySQL, `Failed` do Postgres),
  conexão perdida (container reiniciado ou `pg_terminate_backend`), erro com
  posição, TLS `require` e senha errada.
- Sem as variáveis de ambiente da matriz (`DBTUI_IT_*`), os testes de integração
  são **pulados com aviso**, então `cargo test` continua rodando sem Docker.
- `scripts/it.sh` sobe a compose, espera os healthchecks e roda os testes.
- CI: um job `integration` (Ubuntu) com a compose, em PR e `main`.
- Keyring: testado com um `SecretStore` falso; o backend real tem um teste manual
  documentado.

### 6.13 Documentação

README (conexões de rede, senhas, TLS, transações, produção, limitações como
`DELIMITER` e túnel manual até o M5), `docs/ARCHITECTURE.md` (drivers, protocolo de
texto, cancelamento por geração, rastreamento de transação), `CONTRIBUTING.md`
(como rodar a integração), CHANGELOG e roteiro marcando M4 ✔.

## 7. Pendências do M1/M2 cobertas

| Pendência | Onde |
|---|---|
| CTE de modificação classificada como Select | §6.10 |
| Cancelamento por driver amarrado a uma geração | §6.4 |
| `MetadataRequest`/`MetadataCache` por (conexão, database) | §6.6 |
| Offset do statement em `PendingStatement` para posição de erro | §6.9 |
| Fechar aba/sair ciente de transação | §6.7 |
| Lexer: `E''`, comentários aninhados, custo do dollar-quote | §6.10 |
| Lacunas do driver SQLite (5 itens) | §6.11 |
| Pânico do worker deixa a aba rodando | §6.5 |
| Conectar no "exportar tudo" não é cancelável (M2) | §6.4 |

## 8. Decisões tomadas pelo arquiteto

Todas as deste documento, com destaque para: sqlx com protocolo de texto; TLS
`prefer` por padrão; senha `keyring|ask|none`; cancelamento por conexão auxiliar
amarrado a geração e aguardado antes do próximo statement (conexão fechada se o
cancelamento travar); Postgres com transação aberta drena o resultado em vez de
cancelar; sem `BEGIN` automático para statements que não rodam em transação; `TX`
por acompanhamento de statements (real no SQLite) com estados `Failed`/`Unknown` e
sincronização com o servidor no MySQL/MariaDB depois de `CALL`/`SET`/`USE`; sessão
MySQL com os padrões do servidor (sem `PIPES_AS_CONCAT` nem fuso forçado); senha
nunca exibida (zerar memória é melhor esforço); MySQL manual via `SET autocommit = 0`; `:q!` faz
rollback; o cursor só vai ao erro quando pedido no Output; produção confirma
`DELETE`/`UPDATE` sem `WHERE` de topo, `DROP` e `TRUNCATE`; integração pulada sem
Docker.

## 9. Deixado para o plano

Atalhos exatos de Commit/Rollback/Alternar (sem conflito com `BINDINGS`), versões
exatas de crates (`keyring`, feature TLS do sqlx) e sua checagem no `cargo deny`,
consultas de catálogo exatas, lista completa de commit implícito por servidor,
ordem e divisão das tasks, textos pt-BR/en.
