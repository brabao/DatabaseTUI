# MongoDB — Design

Data: 2026-12-12
Status: aprovado (2026-12-12); etapa 1 implementada; etapa 2a implementada (2026-12-13); etapa 2b
implementada (2026-12-20); etapa 2c implementada (2026-12-21); etapa 3 implementada (2026-12-22);
etapa 4 implementada (2026-12-23)
Base: v0.12.0 (`89cb511`).
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§5.2, 7.3, 7.4).
Specs relacionados: M4 (`2026-11-30-m4-bancos-de-rede-design.md`), MCP
(`2026-12-10-mcp-local-design.md`), CLI (`2026-12-10-modo-cli-design.md`), agente de IA
(`2026-12-06-agente-ia-design.md`).

## 1. Intenção

Depois da divulgação do projeto, o pedido mais repetido foi suporte a bancos NoSQL,
começando pelo MongoDB. O usuário quer que o DatabaseTUI trate o MongoDB **como o
DataGrip trata**, que ele considera a melhor referência entre as ferramentas: um shell
JavaScript de verdade no editor, o resultado na mesma grade dos bancos SQL (com uma
visão em texto JSON ao lado), a estrutura inferida de amostras de documentos e, numa
etapa seguinte, SQL traduzido para consultas do Mongo.

O usuário delegou a arquitetura e as decisões de produção ao arquiteto, com uma
condição: seguir as regras do projeto, que é open source e recebe contribuições.
Por isso cada decisão deste documento traz o motivo (§12).

O trabalho é grande e é dividido em etapas que entram em PRs separados (§5). A
primeira não tem MongoDB nenhum: prepara o núcleo para um banco que não fala SQL, sem
mudar nada para quem usa o app hoje.

## 2. Como o DataGrip faz (a referência)

Levantado na documentação da JetBrains e no driver open source que o DataGrip embute
(`github.com/DataGrip/mongo-jdbc-driver`):

- **Linguagem principal: JavaScript do mongosh, executado de verdade.** O driver embute
  um motor JavaScript completo (GraalJS) e a API do shell (`JMongosh`); "a maioria dos
  comandos do shell se comporta como no MongoDB". Variáveis e loops funcionam; o
  contexto vive com o console.
- **SQL para Mongo:** só `SELECT` com `JOIN`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`,
  `LIMIT`, `OFFSET`, traduzido para JS. "Show JS Script" mostra a tradução. Sem `USING`,
  sem subquery no `JOIN`, sem alias com ponto.
- **Resultado:** o driver devolve cada documento como um objeto; a interface mostra
  tabela (campos de primeiro nível como colunas), árvore ou texto. Árvore e texto usam
  Extended JSON (`$oid`, `$date`).
- **Estrutura:** campos inferidos dos **10 primeiros documentos** de cada coleção
  (configurável por `fetch_documents_for_metainfo`).

Copiamos o comportamento, não a aparência nem os nomes de produto: o DatabaseTUI
continua com a sua interface e o seu vocabulário.

## 3. Objetivos, não-objetivos, anti-objetivos

Objetivos (todas as etapas):

- Um tipo de conexão `mongodb` no formulário, com host e porta ou uma URI colada
  (`mongodb://`, `mongodb+srv://`), senha no keyring, TLS, túnel SSH e Docker como as
  outras conexões.
- O editor aceita JavaScript no estilo do mongosh, executado num motor embutido;
  `db.<coleção>.find(...)`, `aggregate`, `countDocuments`, `distinct`, os comandos de
  escrita e `use`, `show dbs`, `show collections`.
- O resultado na grade atual, mais uma visão em texto JSON.
- O painel Databases com databases → coleções e views → campos inferidos e índices.
- Realce e autocomplete de coleções, métodos, campos e operadores `$`.
- O CLI (`databasetui query`) e o MCP funcionam com conexões MongoDB, somente leitura
  por padrão, com as mesmas regras de escrita que já têm.
- Mais tarde: transações (replica set), explain como árvore de plano, agente de IA e
  SQL→Mongo.
- Interface em inglês e português; documentação de guia nos dois idiomas.

Não-objetivos:

- Embutir o mongosh inteiro (a API dele é TypeScript para Node.js). Implementamos a API
  do shell que importa, em Rust, exposta ao JavaScript (§7.4).
- Editar células na grade: o DatabaseTUI não edita células em nenhum banco hoje.
- Visão em árvore com expandir e recolher na primeira entrega; a visão em texto JSON
  vem antes (§7.6).
- Autenticação além de SCRAM e sem senha na primeira entrega (X.509, AWS IAM, OIDC,
  Kerberos e LDAP ficam para depois, conforme pedirem).
- Outros bancos NoSQL (Redis, Cassandra, DynamoDB). A etapa 1 deixa o caminho aberto,
  mas nenhum deles entra aqui.
- Criptografia no cliente (CSFLE/Queryable Encryption), GridFS, change streams.

Anti-objetivos (falha mesmo que funcione):

- **Uma escrita escapar do modo somente leitura.** CLI, MCP e agente de IA prometem que
  nada é alterado sem permissão. No MongoDB não existe `BEGIN READ ONLY`; a promessa
  passa a depender da nossa barreira por operação (§7.8), que precisa ser à prova de
  qualquer JavaScript que o usuário ou uma IA escreva.
- **O JavaScript alcançar a máquina.** Nada de arquivos, rede, processos ou variáveis
  de ambiente a partir do script. O motor só vê o que expomos.
- **Travar a interface.** O script roda fora da thread da UI e todo script pode ser
  cancelado, inclusive um loop infinito que não fala com o banco.
- **Quebrar quem usa SQL.** A etapa 1 é uma refatoração sem mudança visível; os testes
  e snapshots de hoje passam sem ajuste.
- **Uma dependência de TLS nova** (OpenSSL ou aws-lc), ou certificados que ignoram os do
  sistema. A regra vale para o Mongo como valeu para os outros drivers (§7.3).

## 4. Abordagens consideradas

### 4.1 O que o usuário digita

1. **Motor JavaScript embutido, com a API do shell escrita em Rust** (escolhida, com o
   usuário). Igual ao DataGrip no que o usuário vê: JS de verdade, variáveis, loops,
   colar de um tutorial. Toda operação no banco passa por uma função Rust nossa, e é
   ali que o modo somente leitura e a confirmação em produção são checados, sem
   interpretar texto (§7.8).
2. Parser de um subconjunto (`db.x.find({...}).sort(...)` sem variáveis). Mais simples,
   mas quem vem do DataGrip ou do mongosh sente a falta de JS na primeira consulta.
3. Só SQL traduzido. Reaproveita o editor, mas vaza (arrays, documentos aninhados) e
   não é o que o público do Mongo pede. Vira a etapa 5, como no DataGrip, ao lado do JS.

### 4.2 Qual motor JavaScript

Medido em 2026-12-12 com `lto = "thin"`, `codegen-units = 1` e `strip`, iguais ao
perfil de release do projeto; um binário vazio tem 339 KB:

| Motor | Crate | Acrescenta | Observações |
|---|---|---|---|
| **QuickJS-ng** | `rquickjs` 0.15 (MIT) | **+1,2 MB** | C compilado pelo `cc`, como o SQLite e o `ring` já são; bindings prontos para os quatro alvos de release (`x86_64`/`aarch64-unknown-linux-musl`, `x86_64`/`aarch64-apple-darwin`); interrupt handler, limite de memória e de pilha |
| Boa | `boa_engine` 0.22 (MIT/Unlicense) | +9,1 MB | Rust puro, mas sete vezes maior e mais lento |
| V8 (`deno_core`) | — | dezenas de MB | Fora de questão para um binário estático pequeno |

Escolha: **QuickJS via `rquickjs`**.

### 4.3 TLS do driver

O crate oficial `mongodb` oferece TLS por rustls ou por OpenSSL. Até a 3.10, a feature
`rustls-tls` usa o provedor `ring` (o mesmo de `sqlx`, `russh` e `reqwest` aqui) e o aws-lc
é opcional (`rustls-tls-aws-lc`); a **3.11 fixou o aws-lc no código**
(`rustls/aws_lc_rs` na feature `rustls-tls`) e passou a declarar `rust-version` 1.94.1. Nas
duas, as raízes vêm do `webpki-roots`, e um `tlsCAFile` **substitui** essas raízes em vez
de somar a elas. Opções:

- A. Aceitar o aws-lc (3.11). Zero manutenção, mas dois provedores de criptografia, toolchain
  C maior nos builds musl e certificados do sistema ignorados (CA de empresa não funciona).
- B. Um fork com um patch pequeno em `src/runtime/tls_rustls.rs`: `ring` como provedor e
  as raízes de `rustls-native-certs` (mais o `tls_ca`), via `[patch.crates-io]`.
- C. B agora e um PR upstream pedindo uma feature `rustls-tls-ring` (ou um `ClientConfig`
  fornecido pelo usuário). Escolhida na primeira versão deste spec, quando se supunha que
  nenhuma versão do crate usava `ring`.
- **D. Fixar a 3.10.x, sem fork. Escolhida no plano da etapa 2a**, depois de ler o código
  das duas versões: a 3.10.2 já usa `ring` na `rustls-tls` (`cargo tree -i aws-lc-rs` e
  `-i openssl-sys` vazios, conferido) e declara `rust-version` 1.88. As raízes do sistema
  entram sem patch: o app monta um arquivo PEM privado com as raízes de
  `rustls-native-certs` mais o `tls_ca` da conexão e o passa como `tlsCAFile` (§7.3).
  Sem dependência git: nenhum fork para o mantenedor criar e manter, o `cargo publish`
  continua possível e o `rust-version` 1.94 do projeto fica.

Custo registrado de D: o projeto fica na 3.10.x até o upstream voltar a oferecer `ring` (ou
um `ClientConfig` fornecido pelo usuário) na 3.11 ou depois. O PR upstream da opção C
continua sendo o caminho para sair da 3.10; um fork só entra se o upstream recusar.

### 4.4 Como o MongoDB entra no modelo de árvore

- **Como o MySQL** (escolhida): sem nível de database acima de schemas; cada database do
  Mongo aparece como um "schema", e `use_database` troca o `db` do contexto JS. Um
  `mongodb::Client` atende todos os databases, então um worker de metadados por conexão
  basta, como no MySQL.
- Como o PostgreSQL (nível de database, um worker por database): abriria um cliente por
  database sem ganho nenhum, porque o Mongo não tem schemas dentro do database.

## 5. Etapas e entregas

```mermaid
flowchart LR
  E1["1. Núcleo neutro<br/>(sem Mongo)"] --> E2["2. MVP somente leitura"]
  E2 --> E3["3. Escrita"]
  E3 --> E4["4. Transações, explain,<br/>IA, autocomplete pleno"]
  E4 --> E5["5. SQL→Mongo"]
```

| Etapa | PR(s) | Conteúdo | Visível ao usuário |
|---|---|---|---|
| 1 | 1 | `lang` (linguagem por conexão), `TokenKind` neutro, capacidades por `DriverKind` no lugar dos `match` espalhados, colunas que crescem no `ResultSet`, `Value::Missing` | nada |
| 2a | 1 | driver `mongodb` 3.10 (TLS com `ring`, sem fork, §7.3), `DriverKind::Mongodb`, formulário, Docker, `db::mongo` com o motor JS e as operações de leitura (escritas recusadas com aviso), realce, grade, visão de texto, árvore mínima (databases e coleções) | conectar e consultar |
| 2b | 1 | campos inferidos e índices na árvore e no `describe`, autocomplete básico, `[mongodb]` no `config.toml` | navegar |
| 2c | 1 | CLI e MCP somente leitura, guia en/pt-BR, README | CLI e MCP |
| 3 | 1 | escrita na TUI, confirmação em produção, `--write` no CLI, escrita no MCP, transação nas escritas do CLI e do MCP em replica set | escrever |
| 4 | 2–3 | transações em replica set, explain → árvore de plano, agente de IA, autocomplete dentro de filtros e pipelines | — |
| 5 | 1–2 | SQL→Mongo (§8, e o spec próprio `2026-12-23-sql-para-mongo-design.md`) | um `SELECT` roda |

Cada PR passa sozinho no CI, atualiza o `CHANGELOG.md` em `[Unreleased]` e, a partir da
2a, os testes de integração do Mongo (§10).

**Entrega num PR só (decisão do mantenedor, 2026-12-12).** A coluna "PR(s)" acima passa a
descrever cortes de revisão, não PRs: as etapas são feitas em sequência na mesma branch e
entram num único PR quando todas estiverem prontas. O que valia para cada PR continua
valendo para cada etapa: todo commit compila e passa nos comandos do `CONTRIBUTING.md`,
cada etapa atualiza o `CHANGELOG.md` e termina com uma revisão da branch inteira. A
descrição do PR traz um índice com o intervalo de commits, o plano e a revisão de cada
etapa, para que a revisão possa ser feita por partes.

## 6. Etapa 1: núcleo neutro

Sem Mongo. O objetivo é que o código pergunte "o que esta conexão sabe fazer?" em vez
de "qual é o banco?".

### 6.1 `lang`: a linguagem de uma conexão

Módulo novo `src/lang/mod.rs`:

```rust
pub enum Language {
    Sql(Dialect),
    // Etapa 2: MongoShell,
}

impl Language {
    pub fn for_kind(kind: DriverKind) -> Language;
}

impl DriverKind {
    pub fn caps(self) -> Caps;
}
```

Na implementação, a linguagem de um tipo sai de `Language::for_kind(kind)` e não de
`DriverKind::language()`: espelha o `Dialect::for_kind` que já existia, e fica uma API
só em vez de duas.

As funções de texto que hoje o app chama direto em `crate::sql` passam a ter uma porta
de entrada por `Language`: `lang::tokenize`, `lang::tokenize_from`,
`lang::split_statements`, `lang::statement_at`, `lang::classify`. Para `Language::Sql(d)` elas só delegam ao
`sql` de hoje; o `sql` não muda.

Desvio na implementação: `parts_at`, `is_explain` e `destructive` **não** ganharam porta em
`lang`. São recursos do SQL, e no Mongo a confirmação de produção acontece em tempo de
execução (§7.8). Quem os usa pede o dialeto com `Language::sql_dialect()` e chama o `sql`
direto.

Os chamadores fora de `src/sql/` (cerca de 40 arquivos: editor, app, export, CLI, MCP,
IA, formatador, snippets) passam a usar `lang` quando o que fazem depende da linguagem.
O formatador e o `EXPLAIN` de SQL continuam chamando `sql` direto, atrás de uma
capacidade (`caps.format`, `caps.explain`); na etapa 1 quem decide é `Language::sql_dialect()` (ver o desvio do §6.3).

### 6.2 `TokenKind` neutro

`TokenKind` sai de `sql::lexer` para `lang::token` (o `sql` reexporta para não mexer
nos usos internos). O realce do editor (`editor::tokens::TokenCache`, `editor::view`)
passa a depender só de `lang`. O lexer de JS da etapa 2 produz os mesmos
`TokenKind`; um `Regex` e um `Template` novos ficam como `String` para o tema.

### 6.3 Capacidades em vez de `match DriverKind`

`Caps` (estática, conhecida antes de conectar): `database_level`, `schemas`,
`transactions`, `explain`, `format`, `foreign_keys`, `params` (placeholders `${x}` etc.),
`run_part` (subquery/CTE sob o cursor), `structure_noun` (tabela ou coleção, para as
mensagens), `default_port`. Os `match DriverKind::…` fora de `src/db/` (cerca de 30, em
`ui/modal*`, `docker/detect.rs`, `app/completion/meta.rs`, `ui/icons.rs`,
`headless/target.rs`, `config/settings.rs`, `metadata.rs` e outros) passam a consultar
`caps` onde a pergunta é de capacidade; onde a pergunta é mesmo "qual produto" (ícone,
nome, imagem do Docker), o `match` fica.

Desvio na implementação: na etapa 1 `Caps` tem só `database_level`, `file_based` e
`default_port`. As demais capacidades da lista (`transactions`, `explain`, `format`,
`foreign_keys`, `params`, `run_part`, `structure_noun`) entram junto com os consumidores
da etapa 2. Enquanto isso, os recursos só de SQL ficam atrás de `Language::sql_dialect()`
ser `Some`, o que é equivalente enquanto toda linguagem é SQL.

`metadata::has_database_level` passa a ler `caps`. `Session::has_database_level`
continua no trait (o servidor pode responder diferente do esperado).

### 6.4 Resultado: colunas que crescem e campo ausente

Dois acréscimos genéricos que a etapa 2 precisa e que não mudam nada para SQL:

- `SinkMsg::MoreColumns(Vec<Column>)` e `SessionEvent::MoreColumns`: colunas novas
  depois das primeiras linhas. `ResultSet::extend_columns` acrescenta as colunas no fim
  e preenche as linhas já carregadas com `Value::Missing` (as larguras em cache
  continuam válidas, porque só se acrescenta). A grade, a seleção, a cópia e a
  exportação já leem o número de colunas do `ResultSet`.
- `Value::Missing`: o campo não existe no documento, que é diferente de `null`. A grade
  desenha vazio, no estilo de texto apagado do tema; CSV e TSV, vazio; JSON e JSON
  Lines, a chave omitida; Markdown, HTML e texto alinhado, vazio; `SQL INSERT`, `NULL`.
  Agregados da seleção o ignoram como ignoram `NULL`.

Detalhes decididos na implementação: ao receber `MoreColumns`, o worker completa com
`Missing` as linhas que ainda esperam a sua página. A exportação de tudo nos formatos
tabulares (cabeçalho já escrito) deixa as colunas tardias de fora e termina com um aviso
(`ExportEvent::ColumnsLeftOut`); JSON e JSON Lines as incluem.

### 6.5 Critério de pronto da etapa 1

`cargo test`, os snapshots `insta` e os testes de integração passam **sem nenhum
snapshot alterado**. Um teste novo garante que `Language::for_kind` e `DriverKind::caps()`
respondem para todos os tipos.

## 7. Etapas 2 e 3: o MongoDB

### 7.1 Conexão e `connections.toml`

- `DriverKind::Mongodb` (`kind = "mongodb"`), `Product::Mongodb`, versão mínima
  **6.0**: ainda comum em produção, e o mesmo critério generoso do PostgreSQL 13 e do
  MySQL 8.0, que o projeto aceita mesmo fora do suporte oficial. Os testes rodam 6.0
  e 8.0.
- Reaproveita `ConnectionParams::Network` (host, porta, usuário, database, senha,
  `tls`, `tls_ca`, `ssh`, `docker`), com uma subtabela nova e opcional
  `[connection.mongo]`:

  ```toml
  [[connection]]
  id = "c1"
  name = "Atlas produção"
  kind = "mongodb"
  host = "cluster0.abcde.mongodb.net"
  port = 27017
  user = "app"
  database = "loja"          # database inicial do `db`
  password = "keyring"
  tls = "verify-full"

  [connection.mongo]
  srv = true                 # mongodb+srv://
  auth_source = "admin"
  replica_set = "atlas-xyz"  # opcional
  options = "retryWrites=true&w=majority"  # resto da URI, sem credenciais
  ```

- O formulário ganha um campo **"Colar URI"** que preenche os campos a partir de uma URI
  e a descarta: usuário e senha saem da URI, a senha vai para o fluxo de senha normal
  (keyring ou perguntar) e nunca é gravada no TOML. Opções de URI desconhecidas ficam
  em `options`; as de credencial (`authMechanismProperties` com segredos) são recusadas
  com uma mensagem.
- `srv = true` faz a busca SRV/TXT do DNS (feature `dns-resolver` do driver); os
  registros SRV dão as portas, e o campo `port` do registro não é usado. (Emenda 2c:
  uma URI `mongodb+srv://` com porta é **recusada**, no formulário e no `--url`, em vez de
  perder a porta sem aviso.)
- **Túnel SSH, com TLS de ponta a ponta.** O túnel de hoje entrega um socket Unix
  (`TunnelLease::endpoint`), e o MySQL roda TLS por cima dele com o nome do host
  (`tls_sni_servername`). O driver do Mongo não faz isso: num endereço Unix ele nunca
  chama o TLS (`src/runtime/stream.rs` do crate). Mas ele sabe falar com um proxy
  SOCKS5 e fazer TLS **com o nome do host de destino** através dele (feature
  `socks5-proxy`, variante `Socks5Tls`). Então o `ssh::tunnel` ganha uma frente SOCKS5
  por lease:
  - escuta em `127.0.0.1`, porta efêmera, só enquanto o lease vive;
  - exige usuário e senha SOCKS5 aleatórios por lease (outro usuário da máquina não
    consegue usar a porta, que, diferente do socket num diretório privado, é visível a
    todos);
  - aceita só `CONNECT` para o host e a porta da conexão e encaminha para o socket do
    túnel; qualquer outro destino é recusado.

  O driver recebe `proxyHost`, `proxyPort`, `proxyUsername` e `proxyPassword`,
  `directConnection=true` (a descoberta dos membros de um replica set não passa pelo
  túnel) e o TLS da conexão como sem túnel. `srv = true` com SSH é recusado no
  formulário, com a mensagem explicando por quê. Isso não exige mudança nenhuma no
  driver (§7.3). A frente fica em `ssh::tunnel::socks` e encaminha para o socket Unix do
  lease, sem mexer no resto do túnel (plano da 2a).
- **TLS:** o formulário do Mongo oferece "Padrão do MongoDB", `disable`, `require` e
  `verify-full`. Não há `verify-ca`: o driver só deixa de conferir o nome do host com
  OpenSSL (`tlsAllowInvalidHostnames`), que o projeto não usa; um `verify-ca` escrito à mão
  no TOML de uma conexão `mongodb` conecta como `verify-full`, que é mais estrito, nunca
  mais fraco (plano da 2a). O `prefer` de hoje (o padrão do `TlsMode` no TOML) não
  existe no Mongo, que não tem "tenta TLS e cai para texto puro"; numa conexão
  `mongodb` ele significa "Padrão do MongoDB": TLS ligado com `srv = true` (como o
  driver e o Atlas fazem) e desligado sem, a menos que `options` diga `tls=true`.
  Nunca há queda silenciosa para texto puro.
- **Docker:** `docker/detect.rs` reconhece as imagens `mongo` e `mongodb/mongodb-*`,
  porta padrão 27017.
- Autenticação: SCRAM-SHA-256 e SCRAM-SHA-1 (o driver negocia) e sem autenticação. Sem
  `auth_source`, a base de autenticação é o database da conexão, e sem ele `admin` (a regra
  da URI do MongoDB). (Emenda 2a, 2026-12-13: com `srv = true`, o `authSource` do registro
  TXT vem logo depois do `auth_source` explícito. A ordem fica `auth_source`, senão o
  `authSource` do TXT, senão o database da conexão, senão `admin`. O driver só aplica o
  `authSource` do TXT a uma credencial que já existe no parse, e a nossa é montada depois;
  sem a emenda, uma URI do Atlas com database autenticaria nesse database e não em `admin`.
  Decisão 20 do plano da 2a.)

### 7.2 Dependências

```toml
mongodb = { version = "~3.10.2", default-features = false, features = ["rustls-tls", "dns-resolver", "socks5-proxy", "compat-3-3-0", "bson-3"] }
mongodb-internal-macros = "~3.10.2"
bson = { version = "3.1", features = ["serde_json-1"] }
rquickjs = { version = "0.15", default-features = false, features = ["std"] }
```

Decidido no plano da etapa 2a: `mongodb` fica na 3.10.x (§4.3, opção D), o que mantém o
`rust-version` em 1.94. O `mongodb-internal-macros` é fixado junto porque o `^3.10.2` que a
3.10.2 pede resolve para a 3.11.0, que declara 1.94.1. `compat-3-3-0` é exigida pelo
próprio crate; `bson-3` escolhe a API do bson 3; `serde_json-1` dá o Extended JSON. O
`rquickjs` vai sem `macro` (a API do shell é um prelúdio JS sobre funções Rust simples) e
nunca com `rust-alloc`/`allocator`, que desligam o limite de memória. O `deny.toml` não
muda: nenhuma licença nova fora da lista e nenhuma dependência git.

### 7.3 TLS do driver, sem fork

Histórico: a primeira versão deste spec previa um fork (`brabao/mongo-rust-driver`, branch
`dbtui-ring`) com `ring` e as raízes do sistema em `src/runtime/tls_rustls.rs`, criado
pelo mantenedor, e um PR upstream. O plano da etapa 2a trocou o fork pela opção D (§4.3):
a 3.10.x já usa `ring`, e as raízes do sistema entram por arquivo.

- Com TLS ligado, a sessão monta um PEM com as raízes de `rustls-native-certs` (como
  `src/net.rs` faz para o agente de IA) mais o conteúdo do `tls_ca` da conexão, grava num
  arquivo `0600` no diretório privado do app (o mesmo dos sockets dos túneis SSH), com o
  nome derivado do conteúdo, e passa o caminho como `tlsCAFile`. Assim o `tls_ca` soma às
  raízes do sistema, como nos outros bancos, em vez de substituí-las.
- O PR upstream (uma feature `rustls-tls-ring` ou um `ClientConfig` fornecido pelo
  usuário) é o caminho para subir para a 3.11+; o `CONTRIBUTING.md` diz por que a versão
  está fixada.
- O job de release continua sem aws-lc nem OpenSSL, e o CI garante isso com
  `scripts/check-tls-deps.sh` (`cargo tree -i` de `aws-lc-rs`, `aws-lc-sys`, `openssl-sys`
  e `openssl` vazios), no CI de cada PR e no build de cada alvo de release.

### 7.4 O motor JavaScript

- **Uma thread por sessão.** O `db::mongo::MongoSession` (o `Session` do trait) cria
  uma thread de sistema que é dona do `rquickjs::Runtime` e do `Context`; a sessão fala
  com ela por canais. Assim o `Session: Send` vale sem exigir nada do motor.
- **Semântica síncrona, como o mongosh.** `db.c.find().toArray()` devolve o array, sem
  `await`. As funções Rust expostas ao JS fazem `Handle::block_on` da chamada ao driver
  (permitido, porque a thread do motor não é do runtime do tokio), dentro de um
  `select!` com o cancelamento (§7.9).
- **O contexto vive com a aba.** `var x = ...` numa execução está disponível na próxima,
  como no console do DataGrip e no mongosh. Reconectar ou trocar a conexão da aba cria
  um contexto novo.
- **Caixa de areia.** Só o que expomos: sem `std`/`os` do QuickJS, sem `import`, sem
  `eval` de módulos, sem acesso a arquivos, rede, processos ou ambiente. Limite de
  memória de 256 MB e de pilha de 1 MB por contexto (constantes na etapa 2a;
  configuráveis em `[mongodb]` do `config.toml` a partir da 2b, junto com `sample_size`);
  estourar vira erro da execução, não do app. (Emenda 2b, 2026-12-13: os nomes em `[mongodb]`
  são `memory_limit_mb`, de 16 a 4096, padrão 256, e `stack_limit_kb`, de 512 a 4096, padrão
  1024, ao lado de `sample_size`; os nomes dizem a unidade, como `connect_timeout_secs`. O
  mínimo da pilha é 512 KiB porque as conversões recursivas em Rust gastam a mesma pilha da
  thread que o QuickJS mede; a pilha da thread do motor passa a ser o limite configurado mais
  7 MiB.) A conversão entre JS e BSON tem limite de
  profundidade (100 níveis, como o servidor) e de tamanho (16 MB, o limite de documento do
  MongoDB) e olha o cancelamento durante a conversão: um objeto cíclico ou aninhado demais é
  erro do statement, nunca um estouro de pilha do app. O script roda em modo não estrito,
  como no mongosh.
- **O que existe no escopo global:**
  - `db` (o database atual), `db.getSiblingDB(nome)`, `db.<coleção>` e
    `db.getCollection(nome)` (para nomes com ponto ou espaço, a pendência que o
    DataGrip documentou);
  - em coleção: `find`, `findOne`, `aggregate`, `countDocuments`,
    `estimatedDocumentCount`, `distinct`, `getIndexes`, `stats`; e, na etapa 3,
    `insertOne`, `insertMany`, `updateOne`, `updateMany`, `replaceOne`, `deleteOne`,
    `deleteMany`, `findOneAndUpdate`, `findOneAndReplace`, `findOneAndDelete`,
    `bulkWrite`, `createIndex`, `dropIndex`, `drop`, `renameCollection`;
  - em cursor: `sort`, `limit`, `skip`, `project`/projeção como segundo argumento,
    `hint`, `maxTimeMS`, `batchSize`, `toArray`, `forEach`, `map`, `hasNext`, `next`,
    `count` (como o mongosh, via `countDocuments`); `explain` na etapa 4;
  - em database: `getCollectionNames`, `getCollectionInfos`, `runCommand` (§7.8),
    `stats`, `createCollection`, `createView` e `dropDatabase` (etapa 3);
  - construtores do shell: `ObjectId`, `ISODate`, `Date`, `NumberInt`, `NumberLong`,
    `NumberDecimal`, `UUID`, `BinData`, `Timestamp`, `MinKey`, `MaxKey`; `print`,
    `printjson` (vão para a visão de texto do resultado, §7.6).
- **Comandos do shell que não são JS** (`use loja`, `show dbs`, `show databases`,
  `show collections`, `it`) são reconhecidos pelo lexer quando ocupam o statement
  inteiro e traduzidos antes do motor: `use` vira `UseDatabase` (como o `USE` do MySQL,
  o banco da aba muda), `show ...` vira a consulta correspondente.
- Método que não existe: erro com a lista do que existe naquele objeto (o mongosh faz
  parecido), localizado.
- **Conversão de valores** entre JS e BSON: objetos JS viram documentos na ordem das
  chaves; números inteiros que cabem em 32 bits viram Int32, os outros Double, como no
  mongosh; `NumberLong` e `NumberDecimal` preservam o tipo. Na volta, cada tipo BSON
  tem uma classe JS que o representa e volta igual. (Emenda 2a, 2026-12-13: esses objetos
  levam uma marca, a propriedade própria `__bson`, e qualquer propriedade própria com esse
  nome, enumerável ou não, conta como marca. Um campo de documento chamado `__bson` é
  portanto reservado: o objeto converte como o tipo que a marca diz, ou falha com
  `TypeError` se o conteúdo não servir.)

### 7.5 Script, statements e execução

- **Lexer de JavaScript** em `src/mongo/lexer.rs`, tolerante como o de SQL: strings
  com aspas simples, duplas e template literals (com `${}` aninhado), regex literal
  (decidido pelo token anterior), comentários, números, identificadores, pontuação.
  Produz `TokenKind` (§6.2) e o estado entre linhas para o `TokenCache`.
- **Statements:** os statements de nível zero do script, separados por `;` ou por
  quebra de linha onde o JS inseriria ponto e vírgula. Uma regra simples cobre o uso
  real: uma quebra de linha fecha o statement quando os parênteses, colchetes e chaves
  estão fechados e a próxima linha não começa com `.`, operador ou `,`. Isso mantém
  junto o encadeamento em várias linhas:

  ```js
  db.pedidos
    .find({ status: "pago" })
    .sort({ criado_em: -1 })
  ```

- **F5** roda o statement sob o cursor, e a seleção roda os statements dela em ordem,
  cada um com a sua aba de resultado, como no SQL. Como o contexto é da aba, uma
  variável definida num statement serve aos seguintes.
- **Qual valor vira resultado:** o valor final do statement. Cursor (de `find` ou
  `aggregate`) é lido em lotes e vai para a grade com paginação. Array de documentos e
  documento único também vão para a grade. Um escalar vira uma linha e uma coluna
  (`result`). `undefined` (uma atribuição, `forEach`) e as saídas de `print` vão para a
  visão de texto. O resultado de uma escrita vira `ExecSummary` com `rows_affected`
  (`insertedCount`, `modifiedCount`, `deletedCount`) e o documento de resposta na
  visão de texto.
- **`StatementKind` e a paginação do worker.** Hoje o worker classifica cada statement
  pelo texto antes de rodar (`classify(&sql, dialect)` em `src/db/worker.rs`), e isso
  decide a paginação: um `Select` que não é o último da execução é cortado depois da
  primeira página (cancelado), e uma escrita roda até o fim com as linhas excedentes
  descartadas. Em JS o texto não diz o que o script faz. A regra:
  - `lang::classify` de um statement JS responde `Select`, como **dica de paginação**.
    Isso é seguro porque a sessão Mongo só manda linhas depois que o JavaScript do
    statement terminou: as linhas vêm do cursor de leitura que é o valor final, e
    todas as escritas do statement já aconteceram. Cortar ali só fecha o cursor
    (`killCursors`), nunca interrompe uma escrita.
  - O tipo que aparece no `Done`, no histórico e no resumo vem do `ExecSummary` da
    sessão, que sabe o que rodou: `Select` para leituras, `Insert`/`Update`/`Delete`
    para as escritas correspondentes, `Ddl` para índices, coleções e drop, `Other` para
    o resto (com várias operações, a mais forte na ordem `Ddl` > `Delete` > `Update` >
    `Insert` > `Select`).
  - O comentário do trait (`Session::execute`) e do topo do worker registram essa
    garantia, e um teste do worker com o driver falso cobre um statement que escreve e
    devolve um cursor, não sendo o último.
- **Cancelar no meio de um script que escreve** para o script naquele ponto. O que já
  foi escrito fica, porque sem transação o Mongo não desfaz (§7.11); o resultado diz
  quantas operações de escrita completaram antes do cancelamento.

(Emenda 3, 2026-12-22, decisões 8, 9, 10 e 25 do plano da etapa 3:
- o valor final que é a **resposta de uma escrita** vai para o log, não para a grade, marcado
  por um `WeakSet` do prelúdio, porque é um recibo e não dados. Escalares (`true` de `drop`, o
  nome de `createIndex`) não podem ser marcados e viram a linha `result`; `findOneAnd*`
  devolve um documento, que vai para a grade. Custo: duas apresentações, uma para CRUD e outra
  para DDL;
- **`rows_affected`** é a soma de inseridos, modificados, upserts e apagados (`findOneAnd*`: 1
  quando devolve documento), para o resumo e o histórico dizerem um número só. DDL e
  `runCommand` administrativo não contam documentos (`None`). Custo: um `findOneAndUpdate` com
  upsert e `returnDocument: "before"` conta 0;
- um **erro no meio de um statement que já escreveu** ganha uma última linha no log
  ("operações de escrita completadas antes do erro: N"), e o cancelamento um erro próprio
  (`DbError::CancelledAfterWrites`), porque o worker descarta o log depois de um
  cancelamento. Os dois também dizem quando uma operação ficou sem resposta e pode ter sido
  aplicada. A contagem é de operações completas: um `updateMany` que para numa chave
  duplicada já mudou os documentos anteriores, e o driver não diz quantos. Por isso a falha
  de um `updateMany`, um `deleteMany`, um `$out` ou um `$merge` fora de uma transação ganha
  mais uma linha no log quando o statement ou o script termina em erro (um que captura a falha
  e segue não a mostra), mesmo com N zero (um `insertMany` já diz quantos entraram). Custo:
  a linha também aparece quando o servidor recusou a operação antes de começar; uma variante
  a mais, que todo `== Cancelled` precisa conhecer (`is_cancelled()`);
- um **statement que falha com log abre a visão em texto**, no fim, que termina com o erro,
  como num shell: o painel só mostrava o erro, e a linha do que ficou gravado ninguém via.
  Custo: uma janela a mais depois de um script que imprimiu e falhou;
- uma **rejeição de promise que ninguém trata encerra o statement com esse erro** (revisão
  final): um `throw` num callback `async` sem `await` sumia, e o script era confirmado como
  sucesso. O erro próprio do statement, uma recusa e um cancelamento têm prioridade. Custo: um
  `catch` ligado só num statement seguinte chega tarde, e um script que contava com o silêncio
  passa a falhar.)

### 7.6 Resultado: grade e texto

- **Colunas:** as chaves de primeiro nível, na ordem em que aparecem, a partir dos
  documentos do primeiro lote (até 100), com `_id` sempre primeiro. Chaves novas nos
  lotes seguintes chegam por `MoreColumns` (§6.4). O `type_name` da coluna é o tipo
  BSON visto (`objectId`, `string`, `int`, `long`, `double`, `decimal`, `bool`, `date`,
  `object`, `array`, `binData`, ...), ou `mixed`.
- **Valores:**

  | BSON | `Value` | Na grade |
  |---|---|---|
  | ausente | `Missing` | vazio, apagado |
  | null | `Null` | `NULL` |
  | bool | `Bool` | `true` |
  | int32, int64 | `Int` | `42` |
  | double | `Float` | `3.14` |
  | decimal128 | `Decimal` | `10.50` |
  | string | `Text` | texto |
  | date | `Timestamp` | ISO 8601 em UTC (`2026-12-12T10:00:00.000Z`) |
  | objectId | `Other` | `ObjectId("65f0…")` |
  | binData subtipo 4 | `Uuid` | o UUID, como nos outros bancos |
  | binData subtipo 0 | `Bytes` | `0x…` |
  | binData outros subtipos | `Json` | `{"$binary": …}`, com o subtipo |
  | documento, array | `Json` | Extended JSON relaxado, compacto |
  | timestamp, regex, minKey, maxKey, código | `Other` | Extended JSON relaxado |

  A exportação JSON de uma conexão Mongo (etapa 2c, junto com a saída JSON do CLI) escreve
  cada linha como documento em Extended JSON relaxado, remontado das colunas: `Json` entra como objeto, não como texto;
  `Timestamp` de coluna `date` vira `{"$date": …}`; `Other` de `objectId` vira
  `{"$oid": …}`; `Missing` omite a chave. É exato para o Extended JSON relaxado, que
  já não distingue int32 de int64. O modo canônico (com `$numberLong`) não é oferecido.
  (Emenda 2c, 2026-12-20: o Extended JSON vale só para resultados do Mongo e só nos formatos
  JSON: `-f json`/`jsonl` do CLI, a resposta do MCP e, na TUI, a exportação para arquivo e o
  "copiar como" em JSON e JSON Lines. CSV, TSV, Markdown, HTML, texto, `table` e `sql` ficam
  com os valores da grade. Uma fonte só: `db::mongo::convert::document_json`, chamada pelo
  `Exporter` quando `ExportOptions::documents` está ligado.)
- **Saída de texto do statement:** `print`, `printjson`, um valor `undefined` e a
  resposta do servidor a uma escrita chegam por uma mensagem nova, `SinkMsg::Log(String)`
  → `SessionEvent::Log`, guardada no `ResultSet` (`log: Vec<String>`, com teto de 1 MB
  por statement, depois disso a linha "… saída cortada"). SQL não emite `Log`.
- **Visão de texto:** uma tecla (e o botão no cabeçalho do Result) alterna a aba de
  resultado entre a grade e o texto: os documentos carregados em Extended JSON relaxado,
  indentados, com realce, mais o que `print`/`printjson` escreveram. É a "Text view" do
  DataGrip. A visão é montada das linhas carregadas (sem guardar uma segunda cópia dos
  documentos), e a rolagem pede mais páginas como a grade. Vale também para resultados
  SQL, onde mostra as linhas como objetos JSON. (Emenda 2a, 2026-12-13: num statement que
  falhou, a visão de texto mostra o que ele imprimiu, seguido do erro.)
- A visão em árvore com expandir e recolher fica para depois do MVP; o visualizador de
  texto que já existe abre uma célula `Json` formatada.

### 7.7 Estrutura: árvore, descrição e autocomplete

- **Árvore** (modelo MySQL, §4.4): conexão → databases (`listDatabaseNames`; sem
  permissão para listar, o database da conexão) → coleções e views
  (`listCollections`, `TableType::Table` e `View`; `system.*` escondidas) → campos e
  índices.
- **Campos inferidos por amostra:** `$sample` de **100** documentos por coleção
  (`[mongodb] sample_size` no `config.toml`, de 1 a 10000), em vez dos 10 primeiros do
  DataGrip, que erra muito em coleções heterogêneas. Campos aninhados aparecem com
  caminho (`endereco.cidade`) até 3 níveis; arrays de documentos com `[]`
  (`itens[].sku`). O tipo é a união dos tipos vistos (`string|null`) e `nullable` é
  verdadeiro quando algum documento não tem o campo ou tem `null`. (Emenda 2b, 2026-12-13:
  **nível** é cada nome do caminho, e `[]` não conta: `a.b.c` tem 3 e é o último listado; só
  arrays percorrem elementos que são documentos, os 100 primeiros, e no máximo 1000 caminhos
  por coleção. O tipo une os nomes da grade na ordem em que aparecem, com `null` por último.
  Para caminhos aninhados, `nullable` é "não chega a um valor": o campo foi visto `null`,
  apareceu menos vezes que o pai (no nível zero, os documentos amostrados; abaixo de `pai.`,
  as vezes em que `pai` apareceu; abaixo de `pai[].`, os elementos vistos dos arrays `pai`)
  ou o pai é anulável. Motivo: o texto acima fixava o formato, não uma regra que um teste
  pudesse fixar para campos aninhados e arrays.)
- `describe_table` responde com esses campos (`ColumnInfo`) e os índices de
  `listIndexes` (`IndexInfo`; únicos, TTL e parciais marcados). `foreign_keys`
  responde vazio. `schema_columns` faz a amostra de todas as coleções do database, em
  paralelo com no máximo 4 por vez. (Emenda 2b, 2026-12-13: `IndexInfo` ganha
  `ttl_seconds: Option<i64>`, de `expireAfterSeconds`, e `partial: bool`; as colunas de um
  índice do Mongo seguem o `key` (`a`, `a -1`, `a 2dsphere`), um índice de texto lista as
  chaves de `weights` como `campo text` no lugar de `_fts`/`_ftsx`, e `_id_` é único.
  Motivo: o `IndexInfo` só tinha `unique`, e campos tipados são mais claros que um texto
  livre. A saída do CLI e do MCP não muda na 2b.)
- **Realce** pelo lexer de §7.5.
- **Autocomplete, etapa 2b:** depois de `db.`, as coleções e os métodos de database;
  depois de `db.<coleção>.`, os métodos de coleção; depois de `).`, os de cursor; e
  `use ` → databases. Vem da mesma `Catalog`, com uma análise de contexto própria em
  `src/mongo/complete.rs`, no molde de `sql::complete` (pura, sem I/O). (Emenda 2b,
  2026-12-13: o autocomplete do Mongo carrega só os nomes das coleções, nunca os campos:
  pedir campos amostraria todas as coleções do database a cada aba aberta, e a 2b não
  completa campos. Depois de `).`, os métodos de cursor só vêm depois de uma chamada que
  devolve cursor (`find`, `aggregate` e os modificadores de cursor; sem `sort`, `limit`,
  `skip` e `project` no de `aggregate`); depois de qualquer outra chamada (`findOne().`,
  `countDocuments().`), nada, porque `findOne()` devolve documento e oferecer `sort` ali
  seria errado. `show ` → `collections`, `databases`, `dbs`, `tables` entra também.)
- **Autocomplete, etapa 4:** dentro de um filtro ou de um estágio de pipeline, os campos
  da coleção e os operadores `$` que cabem naquela posição.
  (Emenda 4, 2026-12-23, decisões 15 e 16 do plano da etapa 4:
  - a análise fica em `src/mongo/complete/` (uma pasta) e os nomes dos estágios e operadores em
    `src/mongo/operators.rs`;
  - **só a coleção citada é amostrada**, uma vez por coleção e conexão, pelo mesmo pedido da
    árvore (`MetadataRequest::Table`) e no mesmo worker de metadados: quem pedir primeiro serve
    aos dois. Só se ela está na lista já carregada, porque a amostra lê documentos da pessoa e um
    nome pela metade não é uma coleção; e não enquanto a aba conecta nem depois de a sessão cair.
    Custo: um `$sample` de `sample_size` documentos por coleção usada;
  - **digitar nunca abre conexão para uma amostra**; `Ctrl+Space` pode abrir, e também repete uma
    amostra que falhou. A que parou por falta de conexão é repetida quando ela volta, e um DDL ou
    um recarregar esquecem a anterior. Custo: um `Ctrl+Space` a mais;
  - **depois de um estágio que troca os documentos** (`$group`, `$bucket`, `$bucketAuto`,
    `$sortByCount`, `$count`, `$replaceRoot`, `$replaceWith`, `$facet`), valem só os campos que ele
    e os seguintes nomeiam no texto; `$project`, `$addFields`, `$set`, `$lookup` e `$unwind` somam.
    Custo: depois de `$replaceRoot` a lista pode ficar vazia;
  - os estágios que só o Atlas ou um cluster shardado têm não são oferecidos, e rodam se escritos
    à mão. Custo: quem usa o Atlas digita cinco nomes inteiros.)

### 7.8 Segurança: a barreira por operação

Toda função Rust exposta ao JS que chega ao servidor declara a classe da operação antes
de qualquer I/O:

| Classe | Exemplos |
|---|---|
| `Read` | `find`, `aggregate` sem `$out`/`$merge`, `countDocuments`, `distinct`, `listCollections`, `listIndexes`, `stats`, `explain` |
| `Write` | `insert*`, `update*` com filtro não vazio, `replaceOne`, `delete*` com filtro não vazio, `findOneAnd*`, `bulkWrite`, `aggregate` com `$out`/`$merge`, `createIndex`, `createCollection`, `createView` |
| `Destructive` | `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, ...)` e `bulkWrite` com algum desses |
| `Admin` | `runCommand` fora da lista de leitura, `killOp`, comandos de usuário, papel e configuração |

`runCommand` só é `Read` para uma lista fechada (`ping`, `buildInfo`, `hello`,
`serverStatus`, `dbStats`, `collStats`, `listCollections`, `listIndexes`,
`listDatabases`, `count`, `distinct`, `find` e `aggregate` sem `$out`/`$merge`,
`explain` de um deles). Qualquer outro nome é `Admin`. O nome do comando é a primeira chave
do documento, como o servidor o lê; um `comment` do usuário é trocado pelo da sessão (o
cancelamento o procura).

O que cada modo faz com cada classe:

| Sessão | `Read` | `Write` | `Destructive` | `Admin` |
|---|---|---|---|---|
| Somente leitura (CLI padrão, MCP sem escrita, IA modo Leitura) | roda | recusa | recusa | recusa |
| TUI, conexão comum | roda | roda | roda | roda |
| TUI, produção | roda | roda | **pergunta** | **pergunta** |
| CLI `--write` e MCP com escrita, comum | roda | roda | roda | recusa |
| CLI e MCP em produção, sem `--allow-production` | roda | recusa | recusa | recusa |
| CLI e MCP em produção, com `--allow-production` | roda | roda | **recusa** (como hoje) | recusa |

O MCP segue exatamente as regras do CLI, como hoje (`src/mcp/access.rs` delega a
`headless::access::decide`): operações destrutivas nunca rodam em produção pelo CLI
nem pelo MCP, e a mensagem manda usar a TUI, que pergunta.

- "Recusa" é um erro localizado (`DbError::OpRefused`, decidido no plano da 2a, porque o
  `Unsupported` só aceita texto fixo) que aborta o script naquele ponto: é lançado como erro
  não capturável do QuickJS-ng (`try/catch`, `finally` e `async` não o seguram), e a
  classificação e o envio usam o mesmo BSON, convertido uma vez. Tudo isso antes de
  qualquer byte ir ao servidor. A mensagem diz qual operação e por quê.
  (Emenda 2a, 2026-12-13, limite da garantia: o QuickJS-ng engole o erro não capturável no
  executor de uma `Promise`, em geradores assíncronos e em thenables. A garantia passa a
  ser: nenhum I/O depois de uma recusa, e o resultado do statement é a recusa; JavaScript
  puro pode correr até a próxima checagem de interrupção ou de alocação. Para que o
  cancelamento e a recusa terminem o statement mesmo nesses caminhos, a partir da segunda
  vez que o interrupt handler para o statement o motor alterna o limite de memória entre
  1 byte e o normal: a alocação falha de forma não capturável, e a checagem seguinte volta
  a lançar um erro não capturável. Tudo volta ao normal no fim do statement. Um job que se
  reenfileira dentro de um laço que captura tudo ainda gira; o cão de guarda da sessão
  (§7.9) cobre esse caso.)
- **"Pergunta" acontece no meio do script.** Diferente do SQL, onde a confirmação é
  feita antes de rodar (`sql::safety::destructive` sobre o texto), aqui a classe só é
  conhecida quando a função é chamada. A thread do motor fica parada num canal; o
  worker emite `SessionEvent::ConfirmOp { run_id, op, detail }`; o app abre o mesmo
  `Modal::ConfirmDestructive` com o texto da operação e responde com
  `SessionCommand::ConfirmOpAnswer { run_id, allow }`. Cancelar ou fechar a aba
  responde `false`. Esse protocolo é a peça nova do worker e entra na etapa 3.
  (Emenda 3, 2026-12-22, decisão 19 do plano da etapa 3: o modal é próprio,
  `Modal::ConfirmOp`, e a pergunta leva um número, que a resposta repete, para um `sim`
  atrasado nunca valer para a pergunta seguinte. A confirmação é `y`, nunca `Enter`, e só
  depois de 400 ms sem nenhuma tecla e de 1 s desde o último `y`, onde quer que ele tenha
  caído: o modal abre sozinho, no meio da digitação, ao contrário do `ConfirmDestructive`, que
  responde à tecla de rodar do próprio usuário, e uma tecla segurada se repete como tecla nova.
  Um prazo fixo desde a abertura não basta, porque quem continua digitando passa por ele. O
  precedente é o `Modal::SshHostKey`. Custo: um gesto diferente entre as duas confirmações de
  produção, e quem aperta `y` cedo demais espera um segundo. Cancelar ou fechar a aba cancela
  o script, em vez de responder `false`: ele termina como cancelado, não como recusado.)
- O filtro "vazio" é checado depois da conversão para BSON e é literal: filtro ausente
  ou documento sem chaves. Um filtro com chaves que casa tudo
  (`{_id: {$exists: true}}`) não conta, como o `DELETE ... WHERE 1=1` também não conta
  no SQL.
- **A garantia completa continua sendo um usuário do banco sem permissão de escrita**,
  como a documentação já diz para os bancos SQL. O guia do Mongo recomenda o papel
  `read`.
- Testes de tabela cobrem cada método e cada caso de `runCommand`, `aggregate` e
  `bulkWrite`, e um teste roda scripts adversariais (o método guardado numa variável,
  chamado por `apply`/`call`, por índice `db["c"]`, dentro de um loop, por
  `getSiblingDB`) e confirma que nenhum chega ao servidor numa sessão somente leitura.

(Emenda 3, 2026-12-22, decisões 3, 6, 22, 23 e 24 do plano da etapa 3:
- **`bulkWrite` roda item a item**, porque o `bulk_write` do driver exige servidor 8.0;
  `insertOne` seguidos viram um `insertMany`. Ele é validado inteiro antes do primeiro envio e
  tem uma pergunta só, com quantos itens são destrutivos. Custo: lento em lotes grandes de
  updates, com uma ida ao servidor por item;
- **a ordem numa escrita é recusa, validação dos argumentos, pergunta, envio**: uma sessão
  somente leitura responde sempre a recusa, e ninguém confirma uma chamada malformada. Custo:
  um `deleteMany()` sem filtro é erro de argumento, não uma pergunta (mais seguro);
- **escrever em `admin`, `config`, `local` ou numa coleção `system.*` é `Admin`**, qualquer que
  seja o método: apagar um documento de `admin.system.users` apaga um usuário, o que a tabela
  acima já trata como administrativo quando é um comando. Custo: quem guarda dados comuns em
  `admin` não os escreve pelo CLI nem pelo MCP;
- **`undefined` num filtro de escrita é erro de argumento**; em qualquer outro lugar vira
  `null`, como no mongosh. Até a 2c a chave sumia, e `deleteMany({_id: doc.typo})` viraria
  `deleteMany({})`; `null` num filtro também seria perigoso, porque casa com todo documento sem
  o campo. Custo: um filtro que dependia da chave sumir precisa ser montado sem ela;
- **a chamada é validada por inteiro** antes da pergunta e do envio, inclusive o que o driver só
  confere na hora (tipos das opções, update sem `$`, substituição com `$`, `insertMany([])`,
  `w: 0`), por `client::validate(&WriteOp)`, para a pergunta nunca ser sobre algo que não
  rodaria. Custo: as opções são lidas duas vezes.)

(Emenda 4, 2026-12-23, decisões 12, 13 e 17 do plano da etapa 4:
- **o agente de IA em modo Livre tem duas políticas**, `Agent` e `AgentProduction`, que olham
  também onde a operação roda. "Fora" é o que a transação não leva, o tipo da coleção incluído
  (capped e time-series):

  | Classe | dentro da transação | fora dela |
  |---|---|---|
  | `Read` | roda | roda |
  | `Write` | roda | pergunta |
  | `Destructive` | roda; em produção pergunta | pergunta |
  | `Admin` | — | pergunta |

  Motivo: o que está na transação ainda espera o commit da pessoa, e o que está fora não volta.
  Custo: um `createIndex` do agente sempre para numa pergunta. O lugar é decidido antes da
  pergunta, e a operação roda nele ou falha: um sim nunca vale para outro lugar;
- **`Explain`** é a política de um statement que está sendo explicado, em qualquer sessão: só
  leituras, sem perguntar (§7.12);
- **a pergunta do agente usa o diálogo dele** (`Modal::AiConfirm`), com a regra de silêncio do `y`,
  e a espera não conta no limite de tempo do statement;
- **nada do que a pergunta decide é cortado**, em nenhuma sessão, porque qualquer corte é um lugar
  para esconder um efeito. Há duas exceções. Dos documentos de um insert comum aparecem quantos
  são, o tamanho e o primeiro, com os textos cortados em 80 caracteres. E um `bulkWrite` que
  pergunta por causa dos itens destrutivos mostra esses e a primeira inserção, e só conta os
  outros: eles não precisam de pergunta e, na transação do agente, ainda podem ser desfeitos (fora
  da transação, todos aparecem, menos as outras inserções). Custo da segunda: alguém aprova um
  lote sem ler os itens comuns. Acima de 4.000 caracteres a chamada do agente é recusada, e a aba,
  onde a própria pessoa escreveu o script, mostra o começo e avisa que é uma parte. A pergunta
  também diz quando a coleção é capped, que os documentos mais antigos dela saem, e quando o
  servidor não tem transações. **A pergunta de uma aba no modo manual diz o mesmo que a do
  agente**: que a operação roda fora da transação e não pode ser desfeita, que também salva o que
  a pessoa escreveu antes, e todos os itens de um `bulkWrite` que roda fora. O lugar é decidido
  antes da pergunta, como no agente; se o tipo da coleção não pode ser descoberto e nada está
  aberto, a operação conta como fora. Custo: um `listCollections` antes da pergunta, perguntas
  longas, e o agente não faz uma única operação muito longa que precise de aprovação;
- **em produção, no modo manual, o que faria commit das escritas anteriores pergunta**, seja qual
  for a classe (`Policy::asks_before_saving`, §7.11);
- **`find`, `findOne`, `countDocuments` e `distinct` recusam uma opção desconhecida**, como as
  escritas. Custo: um script que passava uma opção ignorada passa a falhar, com a lista das
  aceitas.)

### 7.9 Cancelamento

- **No motor:** o `CancelHandle` liga uma flag que o interrupt handler do QuickJS lê, o
  que interrompe também um loop que não fala com o banco.
- **No servidor:** cada operação leva `comment: "dbtui:<sessão>:<geração>"`. O cancel
  roda `killOp` por outra conexão do pool do próprio `Client` da sessão (que já é uma
  conexão lateral, como a do `pg_cancel_backend`, sem um handshake novo) para as
  operações com esse comentário em `$currentOp`. Sem permissão para `killOp`, o
  cancel ainda solta o motor, e a operação no servidor termina sozinha. A mensagem
  avisa. (Emenda 2a, 2026-12-13, medido contra o MongoDB 6.0 e 8.0: quem para a operação
  no servidor é o fechamento da conexão. O cancelamento interrompe a geração no motor,
  que solta o future da chamada em andamento; o driver fecha aquela conexão, e o servidor
  interrompe a operação de um cliente que desconectou (`ClientDisconnect`). O `killOp` pelo
  comentário `dbtui:<tag>:<geração>` ainda roda depois e fica como reserva para quando a
  conexão não é fechada.)
- **Cão de guarda** (emenda 2a, 2026-12-13): se o motor não responde 3 s depois de um
  cancelamento (um caminho em que o QuickJS-ng perde a interrupção, §7.8), a sessão responde
  `Cancelled`, dá o motor por perdido e cria outro no próximo statement, que avisa que as
  variáveis anteriores se perderam.
- `maxTimeMS` não é posto por padrão. O tempo limite do agente de IA e do MCP usa o
  mesmo cancelamento.
- `cancel_retry` é `None`; `release_policy` é `CancelThenDrain` (sem transação aberta,
  cancelar só descarta o cursor). (Emenda 4, 2026-12-23, decisão 3 do plano da etapa 4, como
  ficou na execução: **com uma transação aberta a resposta é `DrainOnly`**, porque um
  cancelamento a encerraria; sem nenhuma, `CancelThenDrain`, em modo manual também, porque uma
  leitura fora dela não perde nada. O texto do script não diz se ele abre uma transação, então
  o worker pergunta na hora de soltar a sessão. "Drenar" não lê o resto da coleção: o envio
  para assim que ninguém mais recebe. Custo: soltar uma página espera o lote em voo, de até 100
  documentos.)
- `SessionCommand::StopReading` (emenda 4, 2026-12-23): encerra um resultado que já basta sem
  cancelar o que a transação lê, e o statement termina como feito. Existe para o limite de
  linhas do agente, porque um cancelamento perderia o que o script escreveu antes de ler. Custo:
  mais um comando do worker.

### 7.10 CLI e MCP (etapa 2c, escrita na etapa 3)

- `databasetui query -c meu-mongo 'db.pedidos.find({status: "pago"})'` roda o script
  numa sessão somente leitura (§7.8), com a saída nos formatos de hoje (JSON com o
  documento original, Markdown e CSV pelas colunas). `tables` lista coleções e
  `describe` mostra campos inferidos e índices.
- No MCP, `list_connections` informa a linguagem de cada conexão (`sql` ou
  `mongodb-shell`), e a descrição da ferramenta `query` diz que conexões MongoDB
  recebem JavaScript do shell. O parâmetro continua se chamando `sql`, por
  compatibilidade com quem já usa, e um `script` sinônimo é aceito. As outras
  ferramentas não mudam de nome.
- As regras de escrita (`--write`, `--allow-production`) seguem a tabela de §7.8.
- **Um script por chamada, com vários statements.** Para SQL, o CLI e o MCP aceitam um
  statement só, porque a garantia vem do banco. Para o Mongo a garantia vem da barreira
  por operação, então um script inteiro é aceito, que é o que um agente escreve
  naturalmente:

  ```js
  const ids = db.clientes.distinct("_id", { uf: "SP" });
  db.pedidos.find({ cliente_id: { $in: ids } })
  ```

  O resultado é o valor do **último** statement, com a mesma conversão da TUI (§7.5).
  A saída de `print` e as respostas de escrita vão num campo `log` (JSON do CLI e
  resposta do MCP) ou para stderr (Markdown e CSV). Cada chamada usa um contexto JS
  novo: nada passa de uma chamada do MCP para a seguinte, mesmo com a conexão aberta.
  Uma chamada fica previsível e repetível.
- **Escritas são tudo ou nada sempre que o servidor permite.** Hoje o CLI e o MCP fazem
  commit no sucesso e rollback no erro ou no tempo limite (`src/headless/run.rs`), e a
  descrição da ferramenta do MCP promete isso. No Mongo:
  - em replica set ou cluster shardado (o que inclui todo o Atlas), o script de escrita
    roda numa transação (`ClientSession` + `startTransaction`), com commit no sucesso e
    `abortTransaction` no erro, no cancelamento e no tempo limite. Isso entra na
    etapa 3, antes das transações da TUI (§7.11);
  - num servidor standalone não há transação. A escrita roda assim mesmo, mas a
    resposta traz `atomic: false`, e a descrição da ferramenta e a ajuda do CLI dizem
    que, se o script falhar no meio, o que já foi escrito fica. O modo `--write` não
    muda de nome.

(Emenda 2c, 2026-12-20, decisões 3, 4, 5, 6, 7 e 9 do plano da 2c:
- o script é dividido com `mongo::split_statements` e cada statement roda na mesma sessão;
  um statement antes do último guarda o log e larga o resultado no primeiro lote (a sessão
  fecha o cursor); o prazo e a interrupção valem para o script inteiro;
- o contexto novo é `Session::reset_context`, chamado no começo e no fim de cada chamada
  (sucesso ou erro): larga o motor e volta ao database da conexão, então a sessão em cache
  do MCP pode ser reusada;
- `log` sempre existe no JSON do Mongo (talvez vazio) e nunca no SQL; em `jsonl` é uma
  primeira linha `{"log": [...]}` só quando há log; em `table`, acima da grade; nos outros
  formatos, no stderr. Teto de 1 MiB somado na chamada; no MCP o log é sempre cortado em
  16 KiB, antes de cortar linhas;
- um erro de script carrega o log até ali (`"log"` dentro de `error`, só quando não está
  vazio) e, quando o banco dá a posição, a linha e a coluna no script inteiro;
- `script` é sinônimo de `sql` em `query` e `execute`, com exatamente um dos dois;
- o nome da coleção no `describe` é inteiro (`a.b`); o database vem de `-d`, `database` ou
  `schema`.
Na 2c tudo isso é somente leitura: `--write`, `--allow-production` e `execute` não mudam
nada no Mongo, e a recusa da barreira sai com o código `read_only`.)

(Emenda 3, 2026-12-22, decisões 13, 14, 15, 16, 21 e 26 do plano da etapa 3:
- **o que não roda em transação faz commit do que veio antes e roda fora**: DDL, `drop*`,
  `renameCollection`, `$out`/`$merge`, escritas em coleções time-series e capped e as em
  `admin`, `config`, `local` e `system.*` (que o CLI e o MCP já recusam), que o servidor
  recusa em transação. A resposta diz `atomic: false`. O precedente é o commit implícito de
  DDL no MySQL, e recusar o script tornaria `drop` impossível pelo CLI. Um cursor aberto na
  transação que terminou não lê mais, e a mensagem manda usar `toArray()` antes. Custo: um
  script que mistura inserts e um `drop` perde o tudo ou nada, e diz isso;
- **as leituras vão na mesma transação** quando o servidor deixa, para o script ver o que
  escreveu; as outras (`runCommand` de leitura, `estimatedDocumentCount`, `getIndexes`,
  listagens, stats, `aggregate` de database, estágios como `$collStats` e `$unionWith`, e o
  `distinct` num cluster shardado) vão fora, sem commit, e podem não ver o que ainda não foi
  confirmado. A transação lê sempre do primário. Custo: ela dura o script inteiro, e o
  servidor a aborta aos 60 s (`transactionLifetimeLimitSeconds`);
- **`atomic` só aparece quando o script tentou escrever**, no sucesso e no erro: `true` quando
  tudo rodou na transação (num erro, nada ficou), `false` quando algo rodou fora (num erro, algo
  pode ter ficado). SQL não ganha o campo, porque lá a promessa é sempre a mesma. Custo: quem
  consome precisa tratar a ausência;
- **um commit sem resposta** (`UnknownTransactionCommitResult`, ou o prazo, o Ctrl+C ou o
  cancelamento no meio dele) tem mensagem própria, "pode ter sido aplicado", e sai sem `atomic`,
  porque ninguém sabe. Não há repetição automática do script. Custo: o chamador confere e
  repete. Um `w` que o servidor não consegue cumprir também termina assim;
- **`aggregate(pipeline, opções)` passa a ler as opções**, por lista fechada; antes as ignorava
  em silêncio. Vale em toda sessão. Custo: um script com opção desconhecida, que rodava, passa
  a dar erro;
- **qualquer falha dentro da transação a encerra de vez**, mesmo capturada pelo script: a de uma
  escrita, de uma leitura, de um lote de cursor ou da consulta que decide onde a escrita roda. O
  servidor não garante isso (ele recusa alguns comandos antes de entrar na transação, e o commit
  seguinte daria certo com metade do script; medido). Uma falha fora dela não encerra nada.
  Custo: um script que captura de propósito uma leitura que falha perde o que escreveu;
- **o fim da entrada do servidor MCP interrompe na hora as chamadas em andamento** e espera
  o rollback delas, com prazo, antes de sair (revisão final, vale também para SQL): o processo
  saía antes, e a transação ficava aberta, com os locks, até o limite do servidor. Custo: um
  cliente que envia os pedidos por um pipe e fecha a entrada logo em seguida não recebe mais o
  resultado das chamadas que ainda rodavam; elas voltam como interrompidas.)

### 7.11 Transações (etapa 4)

- Só em replica set ou cluster shardado (`hello` informa). Em standalone,
  `set_tx_mode(Manual)` devolve `Unsupported`, e a aba fica sempre em autocommit, com o
  motivo na dica do indicador.
- Em replica set, o modo manual abre uma `ClientSession` e chama `startTransaction`
  na primeira operação; F7 e F8 fazem `commitTransaction` e `abortTransaction`;
  `TxState` vem de um tracker próprio (o `db::tx::Tracker` é de SQL).
- O agente de IA no modo Livre só fica disponível em conexões com transação.

(Emenda 3, 2026-12-22, decisões 20 e 27 do plano da etapa 3. A transação em si já existe desde a
etapa 3, para o CLI e o MCP: `db::mongo::tx::TxControl`, por trás de
`Session::set_tx_mode(Manual)`. A etapa 4 leva isso à TUI, onde
`ConnectionConfig::initial_tx_mode` responde `Auto` no Mongo até lá.
- **O `abort` com uma operação interrompida também roda `killSessions`**: o driver só passa a
  transação a "em andamento" quando a primeira operação termina, e antes disso o
  `abort_transaction` e o `Drop` não mandam nada; ela ficaria aberta, com travas, até os 60 s do
  servidor (medido). Custo: um comando a mais no cancelamento;
- **o rollback também impede que uma primeira operação atrasada reabra a transação**: cancelada
  ainda na rede, ela chega depois do `killSessions` e a abre de novo (medido). O rollback abre
  uma transação mais nova na mesma sessão, com uma leitura que falha no planejamento (`hint` de
  um índice que não existe), e o servidor passa a recusar a antiga. Limite de 1 s, duas
  tentativas. Custo: até cerca de 2 s a mais num rollback depois de uma interrupção. Continuam
  descobertos um servidor que não responde nas duas tentativas, uma falha de rede na leitura,
  quem escreve sem poder ler a coleção e uma transação que só usou o banco inteiro; a transação
  reaberta nunca é confirmada, só segura as travas até o servidor encerrá-la.)

(Emenda 4, 2026-12-23, decisões 1, 2, 4, 5, 6 e 7 do plano da etapa 4:
- **na TUI e no agente a transação abre na primeira escrita**, não na primeira operação; uma
  leitura só entra numa já aberta. Motivo: o servidor encerra uma transação cerca de 60 s depois
  de aberta, e em produção o modo manual é o padrão: quem só consulta veria erros a cada minuto.
  O CLI e o MCP seguem abrindo na primeira operação. Custo: um script da TUI que lê e depois
  escreve não tem as duas coisas no mesmo snapshot;
- **falhou o statement que abriu a transação, a sessão a desfaz sozinha**, cancelar incluído: nada
  de outro statement se perde. Com trabalho anterior nela, a falha de qualquer operação de dentro
  (leituras e falhas capturadas também), ou o cancelamento de um statement que escreveu, a deixa em
  `TxState::Failed`, e só a pessoa a termina. Um `throw`, uma pergunta recusada ou uma falha fora
  dela deixam aberta a que já tinha trabalho anterior, e a que o próprio statement
  abriu é desfeita. Uma escrita que não casou com nada conta como escrita. Quando a sessão
  desfaz por conta própria, o próximo commit responde com o motivo em vez de "confirmado". Custo:
  um rollback que ninguém pediu, sempre do que já não podia ser confirmado; cancelar um laço que
  escreve perde o trabalho anterior;
- **o app pergunta à sessão se há modo manual** (`Session::manual_tx`), e `Connected` leva a
  resposta e o prazo. Num servidor standalone a aba abre em autocommit, com o motivo no indicador
  e um aviso ao conectar, e a pergunta de produção também diz isso; a sessão Livre do agente falha
  ao abrir, porque ela promete que só a pessoa confirma. Um servidor que não respondeu não é
  chamado de standalone. Custo: em produção standalone, "manual" vira autocommit;
- **`initial_tx_mode` vale para o Mongo como para os outros bancos**. Custo: em produção num
  replica set, uma escrita na TUI espera o F7, com 60 s de prazo. O erro possível é perder a
  escrita, nunca gravar sem querer;
- **o worker vigia o prazo**: com a sessão parada, lê um documento na transação a partir do prazo
  (`transactionLifetimeLimitSeconds`, ou 60 s se o servidor não deixar ler) e depois a cada 10 s,
  porque o servidor varre com atraso. Cada checagem tem 2 s; sem resposta, nada muda, e um commit
  espera por ela mais 2 s e então diz que não foi enviado, com a transação ainda aberta. Motivo:
  um `TX` que mente faz a pessoa crer que ainda pode confirmar. Custo: quem escreve sem poder ler
  perde a transação na checagem; uma página pendente a adia;
- **ao abrir, a barra de status diz o prazo**; e quando uma operação faz commit do que veio antes
  (`createIndex`, `drop`, `$out`, coleção capped), o painel Saída diz qual foi. Custo: uma linha a
  mais;
- **em produção essa operação pergunta antes** (o plano dizia que a aba não perguntava), com a
  linha de que também salva o que foi escrito antes. Motivo: o modo manual é o padrão de produção,
  e promete que nada é salvo sem um sim. Um não para o script e deixa o trabalho anterior aberto.
  Sem nada para confirmar, só pergunta o que já perguntava; fora de produção, no CLI e no MCP nada
  muda. Custo: um `y` a mais;
- **a transação que o servidor encerrou fica no painel Saída**, além da barra de status, que a
  próxima tecla limpa. Motivo: os statements dela continuam lá sem erro, e o commit seguinte
  pareceria tê-los salvo;
- **só se guarda de uma coleção que ela aceita escritas em transação**; que é capped ou
  time-series é perguntado antes de cada escrita, porque um "capped" velho gravaria o que a pessoa
  não confirmou. Custo: um `listCollections` por escrita nessas coleções.)

### 7.12 Explain (etapa 4)

`Session::explain` roda o comando `explain` com verbosidade `queryPlanner` ou, com
`analyze`, `executionStats`, sobre o `find` ou o `aggregate` do statement. O
conversor `plan::mongo` transforma `winningPlan`/`executionStats` (estágios `COLLSCAN`,
`IXSCAN`, `FETCH`, `SORT`, `PROJECTION_*`, `$lookup` etc.) na árvore `Plan` que a
tela de plano já desenha, com documentos examinados e devolvidos como métricas.
`analyze` de uma escrita é recusado; ~~o Mongo executaria a escrita~~ (emenda 4: medido, o
`explain` de uma escrita não aplica nada; a recusa fica, pelo primeiro item abaixo).

(Emenda 4, 2026-12-23, decisões 8, 9, 10 e 11 do plano da etapa 4:
- **vale para o `find` ou o `aggregate` com que o statement termina, ainda sem nenhuma leitura
  dele.** O statement roda no motor com `Policy::Explain`, porque o cursor pode depender de um
  `findOne` anterior, e por isso toda escrita é recusada. Outro valor final é um erro que diz o que
  fazer. Custo: quem quer o plano de um `updateMany` escreve o `find` com o mesmo filtro;
- **roda fora da transação**, porque o servidor não aceita um `explain` dentro dela (erro 263), e
  não a encerra; as leituras que vêm antes dele no statement também, porque uma que falhasse a
  encerraria. Custo: nem elas nem as medidas veem o que a transação escreveu, e uma nota no plano
  diz isso;
- **`cursor.explain(verbosidade)`** devolve o documento, com `queryPlanner` como padrão e as três
  verbosidades do servidor, também no CLI e no MCP. `db.<coleção>.explain()` não existe. Um
  `aggregate` com `$out` ou `$merge` já rodou quando o `.explain()` é chamado, como no mongosh: a
  mensagem diz que a escrita foi feita. Custo: quem queria só o plano ganha a escrita;
- **a árvore vem do que o servidor escolheu**, com as medidas de `executionStats`. Medidas de uma
  execução que falhou são o erro do statement, embora o servidor responda `ok: 1`
  (`cursor.explain("executionStats")` devolve o documento). No motor SBE cada nó recebe os números
  do primeiro estágio com o seu `planNodeId`; um nó medido em blocos fica sem linhas medidas. Cada
  estágio de pipeline leva o próprio conteúdo como propriedade. Custo: `docsExamined` por nó pode
  faltar em SBE, e os totais ficam na raiz do plano; detalhes mais longos.)

### 7.13 Agente de IA (etapa 4)

As ferramentas de estrutura respondem com coleções e campos inferidos; `run_sql`
ganha o sinônimo `run_query`, e o prompt de sistema diz que a conexão fala JavaScript
do shell e lista os métodos aceitos. O modo Leitura usa a barreira de §7.8. O aviso de
primeiro uso não muda.

(Emenda 4, 2026-12-23, decisões 2, 12, 13 e 14 do plano da etapa 4:
- numa conexão MongoDB a ferramenta **se chama `run_query`** (campo `query`), e `run_sql` é
  sinônimo; é um statement por chamada. O texto impresso e a resposta das escritas vão para o
  modelo, com o mesmo teto dos resultados;
- **o modo Livre pede transações** (replica set ou cluster shardado). O que pergunta está na tabela
  da emenda 4 em §7.8. Sem savepoint, qualquer erro ou tempo esgotado desfaz tudo o que a pessoa
  ainda não confirmou, e o prompt diz isso; uma pergunta recusada mantém o que os
  statements anteriores escreveram, e só desfaz a transação que o próprio statement recusado abriu;
- **o modelo e a pessoa recebem o destino de cada escrita**: salva, não salva, ninguém sabe, ou à
  espera da pessoa. Uma única função monta a lista (`ai::fates`), a partir de um registro que a
  sessão faz enquanto tudo acontece (`db::journal`), e não de deduções do app: frases montadas a
  partir de sinais estavam erradas. Custo: respostas mais longas em scripts mistos;
- **"não salva" só quando é certo que nada mudou**, e fora da transação isso pede duas coisas: uma
  operação que não pode ficar pela metade e um código de erro sobre o que foi pedido, por listas
  fechadas. Uma interrupção ou uma troca de primário pode vir depois da escrita. Dentro da
  transação, a escrita tem o destino dela. Motivo: o modelo repete o que lê como não salvo. Custo:
  algumas falhas certas aparecem como "ninguém sabe".)

## 8. Etapa 5: SQL→Mongo

O desenho detalhado está em `2026-12-23-sql-para-mongo-design.md`, que vale onde os dois diferem.
Em resumo: só `SELECT`, com `JOIN` (vira `$lookup`), `WHERE` (`$match`), `GROUP BY`/`HAVING`
(`$group` e `$match`), `ORDER BY`, `LIMIT` e `OFFSET`. A tradução gera o texto de um `aggregate`,
que roda pelo caminho de um digitado, e o comando "Mostrar o JavaScript gerado" o abre numa aba
nova. O realce, a divisão de statements e o autocomplete são os do SQL, com as coleções e os campos
do MongoDB. Um statement é SQL pela sua primeira palavra; `WITH` é reconhecido e recusado com uma
mensagem.

## 9. Mudanças no núcleo (resumo)

| Onde | O quê | Etapa |
|---|---|---|
| `src/lang/` | `Language`, `Caps`, `TokenKind`, portas de entrada | 1 |
| `src/db/types.rs` | `Value::Missing`, `DriverKind::Mongodb`, `Product::Mongodb` | 1, 2a |
| `src/db/types.rs`, `src/result.rs` | `SinkMsg::MoreColumns`, `ResultSet::extend_columns` | 1 |
| `src/db/worker.rs` | `SessionEvent::MoreColumns`; `SessionEvent::Log`; `ConfirmOp`/`ConfirmOpAnswer` | 1, 2a, 3 |
| `src/db/types.rs`, `src/result.rs` | `SinkMsg::Log`, `ResultSet::log` | 2a |
| `src/ssh/tunnel/` | frente SOCKS5 por lease (loopback, credenciais aleatórias, destino fixo) | 2a |
| `src/headless/run.rs` | script com vários statements, transação em replica set, `atomic` | 2c, 3 |
| `src/db/mongo/` | `MongoDriver`, `MongoSession`, motor, barreira, conversão BSON | 2a |
| `src/mongo/` | lexer, statements, autocomplete (puros) | 2a, 2b |
| `src/config/connections.rs` | `[connection.mongo]` | 2a |
| `src/ui/modal/connection_form.rs` | campos do Mongo, "Colar URI" | 2a |
| `src/ui/` | visão de texto do Result | 2a |
| `src/docker/detect.rs` | imagens do Mongo | 2a |
| `src/headless/`, `src/cli/`, `src/mcp/` | linguagem por conexão, barreira | 2c, 3 |
| `src/plan/mongo.rs` | conversor do explain | 4 |

## 10. Testes

- **Unidade, sem servidor:** lexer de JS (tabela de entradas, inclusive regex contra
  divisão, template literal aninhado, comentário não fechado), divisão de statements
  (encadeamento em várias linhas), comandos de shell, conversão BSON↔`Value`↔JS em
  ida e volta, classe de cada operação (§7.8), parse da URI (inclusive senha nunca
  gravada), `ResultSet::extend_columns`, exportação com `Missing`.
- **Motor com servidor falso:** o `db::testing` ganha um modo documento, que permite
  rodar o motor, a barreira e o cancelamento (loop infinito interrompido) sem Docker.
- **Integração** (`tests/net_mongo*.rs`, `DBTUI_IT=1`): serviços novos no
  `compose.yaml`:

  | Serviço | Imagem | Porta |
  |---|---|---|
  | `mongo60` | `mongo:6.0` | 27060 |
  | `mongo80` | `mongo:8.0` | 27080 |
  | `mongo80-rs` | `mongo:8.0` com `--replSet rs0`, nó único iniciado no healthcheck (entra na etapa 3) | 27081 |

  `mongo60` roda sem autenticação e sem TLS (o caminho "sem senha"); `mongo80` tem
  SCRAM e TLS em `preferTLS` com uma CA de teste versionada em `tests/fixtures/tls/`
  (plano da 2a).

  Cobrem conexão com e sem senha, TLS com CA própria (certificados gerados como os de
  hoje), túnel SSH pelo `ssh-bastion` **com e sem TLS** (o certificado é verificado
  com o nome do host de destino, não com `127.0.0.1`), a frente SOCKS5 recusando
  credencial errada e destino diferente, paginação de cursor grande, colunas que
  aparecem tarde, cancelamento com `killOp`, a barreira contra o servidor de verdade e,
  na etapa 4, transações no `mongo80-rs`. Os dados de teste usam coleções com nomes
  únicos por teste, que são apagadas no fim.
- **Snapshots** (`insta`) do formulário com os campos do Mongo, da árvore, da grade com
  `Missing` e da visão de texto, em 80x24, en e pt-BR.
- **CI:** o job que confere o binário de release ganha a checagem de que nem aws-lc nem
  OpenSSL entraram (§7.3).

## 11. Documentação

- `docs/en/guides/mongodb.md` e `docs/pt-BR/guides/mongodb.md`: conectar (URI, Atlas,
  SSH), o que o editor aceita (a lista de métodos), resultado e visão de texto,
  segurança (a tabela de §7.8 e a recomendação do papel `read`), limitações.
- README (en e pt-BR): MongoDB na frase de abertura e na lista de conexões.
- `docs/ARCHITECTURE.md`: os módulos `lang`, `mongo` e `db::mongo`, a thread do motor e
  a barreira.
- `CONTRIBUTING.md`: os serviços novos do `compose.yaml` e por que o `mongodb` está fixado
  na 3.10.x (e o que fazer para subir de versão).
- `CHANGELOG.md` em cada PR.
- Um GIF de demonstração, `docs/media/mongodb.gif`, com o roteiro de
  `scripts/demos.sh`, junto da 2c.

## 12. Decisões tomadas pelo arquiteto (delegadas pelo usuário)

O usuário decidiu: suporte a MongoDB com o DataGrip como referência; motor JavaScript
embutido com a API do shell em Rust; SQL→Mongo numa etapa posterior; entregas em
etapas, começando pela refatoração. O resto foi delegado ao arquiteto:

1. **QuickJS via `rquickjs`** como motor: +1,2 MB contra +9,1 MB do Boa, medidos;
   bindings prontos para os quatro alvos de release (§4.2).
2. **TLS pela opção D** (revista no plano da 2a; antes era a C, com fork): `mongodb` fixado
   na 3.10.x, que já usa `ring`, e as raízes do sistema por um arquivo PEM privado passado
   como `tlsCAFile`. Sem fork nem dependência git; o PR upstream fica como caminho para a
   3.11+ (§4.3, §7.3).
3. **Modelo de árvore do MySQL** (databases como schemas, um worker de metadados por
   conexão) (§4.4).
4. **Uma thread de sistema por sessão** para o motor, com chamadas síncronas ao
   driver, como o mongosh (§7.4).
5. **Contexto JS por aba**, que sobrevive entre execuções (§7.4).
6. **Barreira por operação no Rust**, e confirmação de produção no meio do script por um
   evento novo do worker (§7.8).
7. **Amostra de 100 documentos** com `$sample`, configurável, em vez dos 10 primeiros
   (§7.7).
8. **`Value::Missing`** distinto de `Null`, e colunas que crescem durante a leitura
   (§6.4).
9. **Visão de texto antes da árvore**; a árvore fica para depois (§7.6).
10. **MongoDB 6.0** como versão mínima, testes em 6.0 e 8.0 (§7.1).
11. **Autenticação SCRAM** na primeira entrega (§3).
12. **Parâmetro `sql` mantido no MCP**, com `script` como sinônimo, para não quebrar
    clientes (§7.10).
13. **Cancelamento por `comment` + `killOp`** num cliente lateral, além do interrupt do
    motor (§7.9). (Emenda 2a: medido no 6.0 e no 8.0, quem para a operação no servidor é o
    fechamento da conexão quando o motor solta o future do driver; o `killOp` fica como
    reserva, §7.9.)
14. **Regra literal de filtro vazio** para `Destructive`, como a do `DELETE` sem `WHERE`
    (§7.8).
15. **SSH com TLS por uma frente SOCKS5** do túnel, em vez de um fork maior do driver
    (§7.1).
16. **`prefer` vira "Padrão do MongoDB"** (TLS com `srv`, sem TLS sem `srv`), sem queda
    silenciosa para texto puro (§7.1).
17. **Statements JS classificados como `Select` só para a paginação**, com o tipo real
    vindo do `ExecSummary` (§7.5).
18. **CLI e MCP aceitam um script inteiro**, devolvem o último valor e usam um contexto
    novo por chamada (§7.10).
19. **Escritas do CLI e do MCP em transação em replica set** já na etapa 3; em
    standalone rodam com `atomic: false` declarado (§7.10).
20. **O MCP segue as regras do CLI em produção**, como hoje: nada destrutivo (§7.8).
21. **binData de subtipos raros como `Json`**, para a exportação JSON não perder o
    subtipo (§7.6).
22. ~~O fork é criado pelo mantenedor~~: sem fork desde o plano da 2a (decisão 2), não há
    repositório para criar nem condição de merge ligada a ele (§7.3).
23. **`mongodb-internal-macros` fixado em `~3.10.2`** junto com o driver, porque o `^3.10.2`
    resolveria para a 3.11.0 (Rust 1.94.1) (§7.2).
24. **Na etapa 2a a TUI recusa toda operação que não é `Read`**, com a mensagem de que a
    escrita chega numa versão futura; a barreira já classifica tudo e nada vai ao servidor
    (§7.8). Assim nada pela metade entra na 2a. (Emenda 3, 2026-12-22: vale até a etapa 3, que
    põe em vigor a tabela de §7.8.)
25. **Sem `verify-ca` no Mongo**: o driver sem OpenSSL não deixa de conferir o nome do host;
    `verify-ca` no TOML conecta como `verify-full` (§7.1).
26. **Limites do motor constantes na 2a**; `[mongodb]` no `config.toml` entra na 2b com o
    `sample_size` (§7.4).
27. **`killOp` pelo pool do próprio `Client`**, sem um cliente lateral novo (§7.9).
28. **Árvore mínima na 2a** (databases e coleções, as mesmas chamadas de `show dbs` e
    `show collections`); campos e índices na 2b (§5).
29. **UUID na grade como nos outros bancos**, e a exportação JSON em Extended JSON na 2c, com
    a saída JSON do CLI (§7.6).
30. **Limites de profundidade e tamanho na conversão JS↔BSON**, com o cancelamento olhado
    durante a conversão: uma recursão no Rust derrubaria o processo, e o JavaScript não
    pode alcançar o app (§3, §7.4). (Emenda 2a: o nome de campo `__bson` é reservado, por
    ser a marca dos tipos BSON no JS, §7.4.)
31. **Recusa como erro não capturável do QuickJS-ng**: com um erro comum, um script que o
    capturasse ainda conseguiria ler do servidor antes de a interrupção ser notada (§7.8).
    (Emenda 2a: o QuickJS-ng engole esse erro em alguns caminhos; a garantia é nenhum I/O
    depois da recusa e a recusa como resultado do statement, §7.8.)
32. **Extended JSON escrito pelo app, na ordem das chaves**, porque o `serde_json` sem
    `preserve_order` ordena as chaves, o que mudaria a ordem dos documentos e das
    especificações de `sort` (§7.6). (Emenda 2c, 2026-12-20: o `serde_json` passou a ter
    `preserve_order` (decisão 15 do plano da 2c), sem crate nova, porque o JSON do CLI e do
    MCP monta `serde_json::Value`. O escritor de Extended JSON do app continua, mas a ordem
    deixa de depender dele.)
33. **Um PR só no fim de todas as etapas**, por pedido do mantenedor; as etapas continuam
    sendo cortes de revisão, com commits que passam sozinhos no CI (§5).
34. **Uma escrita é recusada, validada, perguntada e enviada, nesta ordem**, com o mesmo BSON, e
    `bulkWrite` vai item a item depois de validado inteiro (§7.8).
35. **`y`, nunca `Enter`, confirma uma operação em produção**, e só depois de um silêncio no
    teclado (§7.8).
36. **A resposta de uma escrita é texto, e o que ficou gravado é sempre dito**, num erro ou num
    cancelamento (§7.5).
37. **Uma falha na transação do script a encerra de vez**, e o que ela não aceita faz commit do
    que veio antes e roda fora, com `atomic: false` (§7.10).
38. **O rollback fecha a transação também no servidor**, com `killSessions` e uma transação mais
    nova, quando uma operação ficou sem resposta (§7.11).
39. **Na TUI e no agente a transação abre na primeira escrita**, e a que falhou no statement que a
    abriu é desfeita pela sessão (§7.11).
40. **O app nunca diz "confirmado" sem saber**: o worker vigia o prazo, um commit sem transação
    aberta responde por que ela acabou, e o painel Saída diz qual operação salvou o que veio antes
    (§7.11).
41. **Standalone abre em autocommit, com aviso, e o agente Livre não abre** (§7.11, §7.13).
42. **`DrainOnly` só com uma transação aberta**, e `StopReading` para parar de ler sem perdê-la
    (§7.9).
43. **O explain é de uma leitura, roda fora da transação e não aplica nada** (§7.12).
44. **O agente Livre escreve sem perguntar só no que a pessoa ainda pode desfazer** (§7.8).
45. **Nada do que a pergunta decide é cortado**, menos os dados de um insert comum; de um `bulkWrite`,
    os itens que não precisam de pergunta são só contados; longa demais, a chamada do agente é
    recusada (§7.8).
46. **O destino de cada escrita vem de um registro da sessão**, e "não salva" só com certeza
    (§7.13).
47. **O autocomplete amostra só a coleção citada e já listada**, com o cache e o worker da árvore
    (§7.7).
48. **As leituras recusam uma opção desconhecida**, como as escritas (§7.8).

As demais decisões do plano da 2a (teclas, mensagens, formato do erro de método
inexistente, certificados de teste, regras de divisão de statements) estão na seção
"Decisões deste plano" de `docs/superpowers/plans/2026-12-12-mongodb-etapa-2a.md`.

## 13. Deixado para o plano

- As features exatas de `mongodb`, `bson` e `rquickjs`, e a decisão sobre o
  `rust-version` (§7.2).
- A ordem dos commits dentro de cada PR e como dividir a etapa 1 se ela ficar grande
  demais para uma revisão.
- Os nomes finais das teclas (alternar grade/texto) e das mensagens em `i18n`.
- O formato exato das mensagens de erro de método inexistente.
- Como gerar e guardar os certificados de teste do Mongo (no molde dos de PostgreSQL e
  MySQL de hoje).

Resolvido no plano da etapa 2a (`docs/superpowers/plans/2026-12-12-mongodb-etapa-2a.md`):
as features e o `rust-version` (§7.2), as teclas da visão de texto, as mensagens em
`i18n`, o formato do erro de método inexistente e os certificados de teste do Mongo.

Resolvido no plano da etapa 2b (`docs/superpowers/plans/2026-12-13-mongodb-etapa-2b.md`):
a regra exata da inferência de campos (nível, tipo, `nullable`, ordem e limites, §7.7), as
marcas de índice no `IndexInfo` (§7.7), os contextos, o filtro e a inserção do autocomplete
(§7.7) e os nomes e faixas de `[mongodb]` (§7.4).

Resolvido no plano da etapa 2c (`docs/superpowers/plans/2026-12-20-mongodb-etapa-2c.md`):
o script do CLI e do MCP (divisão, cursores do meio, contexto novo, o campo `log` e o seu
teto, a posição dos erros, §7.10), o sinônimo `script`, o nome inteiro da coleção no
`describe`, o `[mongodb]` lido sem a UI, o Extended JSON só nos formatos JSON (§7.6) e o
`preserve_order` do `serde_json` (decisão 32).

Resolvido no plano da etapa 3 (`docs/superpowers/plans/2026-12-22-mongodb-etapa-3.md`): o
caminho de uma escrita e o `bulkWrite` (§7.8), a pergunta no meio do script e quando a sua
resposta vale (§7.8), onde aparecem a resposta e o que ficou gravado (§7.5), o que roda dentro e
fora da transação do CLI e do MCP, o campo `atomic` e o commit sem resposta (§7.10), e como um
rollback fecha uma transação interrompida (§7.11).

Resolvido no plano da etapa 4 (`docs/superpowers/plans/2026-12-22-mongodb-etapa-4.md`): quando a
transação de uma aba abre, falha e expira (§7.11), o que o explain aceita e como a resposta vira
árvore (§7.12), o que o agente faz sem perguntar e o que ele fica sabendo das suas escritas (§7.8,
§7.13), e o que o autocomplete oferece nos argumentos e quando ele lê uma amostra (§7.7).

Resolvido no plano da etapa 5 (`docs/superpowers/plans/2026-12-23-mongodb-etapa-5.md`) e no spec próprio
(`2026-12-23-sql-para-mongo-design.md`): quando um statement é SQL e onde ele termina, o que cada nome quer
dizer, a ordem dos estágios, a lógica do `NULL`, o `JOIN`, o que é recusado e o que continua diferente do SQL,
os avisos de uma resposta vazia e o comando que mostra o JavaScript gerado.
