# MongoDB — progresso da execução

Registro do andamento das etapas do spec `docs/superpowers/specs/2026-12-12-mongodb-design.md`,
para quem continua o trabalho (uma sessão nova ou um contribuidor). Cada etapa é executada
com `superpowers:subagent-driven-development`: um implementador e uma revisão por tarefa, e
uma revisão da branch inteira no fim da etapa. Branch: `claude/elegant-wozniak-bfuwz7`.
Entrega: um PR só no fim de todas as etapas (spec §5, decisão 33); nenhum PR é aberto sem
perguntar ao mantenedor.

## Etapa 1 — núcleo neutro: concluída

Plano `2026-12-12-mongodb-etapa-1.md`. Commits `76f5ca7..67bd303`. Revisão da branch inteira
feita, com uma rodada de correção (`67bd303`) e re-revisão limpa. Todos os comandos do
`CONTRIBUTING.md` limpos; nenhum snapshot alterado desde `2b91d64`.

Decisões tomadas na execução (todas registradas no spec §6):

- `Caps` só com `database_level`, `file_based`, `default_port`; as outras capacidades
  entram com quem as usa.
- `Language::for_kind` em vez de `DriverKind::language()`.
- `lang::LexState` com `Default` manual (variante com dado não aceita `derive`).
- O worker completa com `Missing` as linhas que esperam a página quando chegam colunas
  novas; exportar tudo em formato tabular deixa colunas tardias de fora com um aviso
  (`ExportEvent::ColumnsLeftOut`).
- Todo recurso só de SQL e toda barreira de segurança usam `let Language::Sql(d) = …`
  irrefutável, para virar erro de compilação quando outra linguagem entra.

Itens menores deixados de propósito (triados na revisão final):

- O aviso de colunas deixadas de fora é juntado ao "exportado" fora do `i18n`
  (`src/app/results.rs`).
- O braço `MoreColumns` dos resultados do agente de IA não tem teste.
- Checagem dupla em `src/export/job.rs` no tratamento de `MoreColumns`.
- Um teste do worker depende da capacidade 1 do canal sem dizer isso num comentário.
- Sem teste de `App::language_of` para uma aba sem conexão.

## Etapa 2a — conectar e consultar: concluída

Plano `2026-12-12-mongodb-etapa-2a.md` (20 tarefas; revisado por um revisor independente
antes da execução, commit `ae6856a`).

| Task | Estado | Commits |
|---|---|---|
| 1. lexer de JavaScript | concluída, revisão limpa | `7de29b2`, `05c296e` |
| 2. statements e comandos do shell | concluída, revisão limpa | `e3bec5b` |
| 3. `DriverKind::Mongodb`, `[connection.mongo]`, `Language::MongoShell` | concluída, revisão limpa | `b9f2e41`, `758fb5c` |
| 4. URI do MongoDB | concluída, revisão limpa | `e8c0cb7` |
| 5. BSON → `Value` e colunas | concluída, uma rodada de correção, revisão limpa | `072109e`, `e701c3d` |
| 6. barreira (classes de operação) | concluída, revisão limpa | `471957d` |
| 7. saída de texto do statement (`Log`) | concluída, revisão limpa | `ba46db0` |
| 8. backend do Mongo e servidor de documentos falso | concluída, revisão limpa | `a9d5d13` |
| 9. motor JavaScript (QuickJS) | concluída, revisão limpa | `68f69fe` |
| 10. tipos BSON no JavaScript | concluída, uma rodada de correção, revisão limpa | `889165c`, `6dbaa35` |
| 11. API do shell e barreira no motor | concluída, duas rodadas de correção, revisão limpa | `bed0e00`, `a30217f`, `c275a5d` |
| 12. `MongoSession` e `MongoDriver` | concluída, revisão limpa | `529ad00` |
| 13. frente SOCKS5 do túnel SSH | concluída, revisão limpa | `adf2a2b` |
| 14. driver oficial, TLS, SSH, `killOp` e checagem de TLS no CI | concluída, uma rodada de correção, revisão limpa | `bc8b24d`, `cfc2c69`, `82f5eda` |
| 15. formulário de conexão do Mongo | concluída, revisão limpa | `e5843c3` |
| 16. Docker e troca de database pela árvore | concluída, uma rodada de correção, revisão limpa | `af3cb6e`, `8d9395b` |
| 17. guardas do que ainda não fala Mongo | concluída, revisão limpa | `295d9c2` |
| 18. visão de texto do resultado | concluída, uma rodada de correção, revisão limpa | `0dc6e2f`, `ec381d6` |
| 19. serviços do `compose.yaml` e testes de integração | concluída, uma rodada de correção, revisão limpa | `abbda9c`, `3883bad` |
| 20. documentação e verificação final | concluída, revisão limpa | `b32f284` |
| Revisão final da branch (0e03a1a..37e4e66) e uma onda de correção | concluída, re-revisão aprovada | `1336a74`..`d57316d` |

Decisões tomadas na execução:

- `NaN` e `Infinity` são operandos para o lexer (um `/` depois deles divide), e uma
  palavra depois de `.`/`?.` é sempre propriedade (`doc.default / 2`): a regra de palavras
  reservadas do plano produzia regex nesses casos.
- `TokenCache::sync` recomeça do estado inicial da linguagem quando a linguagem da aba
  muda; `lang::tokenize_from` lista os pares de linguagem e estado trocados (com
  `debug_assert!`), sem curinga.
- Até a Task 15 trazer os campos do Mongo, o formulário mantém o `[connection.mongo]` de
  uma conexão editada enquanto o tipo continua `mongodb`.
- Helper público `headless::target::mongodb_unsupported()`, usado pelo CLI, pelo MCP e por
  `ensure_supported`. Chamar `ensure_supported` logo depois de `find_saved` e em
  `run::connect` fica para a Task 17, como o plano diz.
- Tasks 14 e 18 rodam inteiras (dividir a 14 deixaria helpers sem uso entre commits, o que
  quebra o clippy).

Correções do plano decididas na varredura prévia das Tasks 4–20 (antes de executá-las; o
plano é corrigido na execução, sem reescrever o arquivo do plano):

- Task 9: `Interrupter::new()` + `Default`, `is_interrupted(geração)`, `interrupted(geração)`
  assíncrono e o campo `EngineConfig::interrupter`; a sessão cria e é dona do
  `Interrupter`, porque o worker pede o cancelamento antes de o motor existir (ele nasce no
  primeiro `execute`). `backend`, `policy` e `runtime` são campos `pub` do `EngineConfig`
  (senão `dead_code` até a Task 11). Os helpers de teste da Task 9 ficam `pub(super)` para
  as Tasks 10 e 11.
- Tasks 9/10: a forma do valor final (grade, linha, escalar) é decidida depois da conversão,
  pelo tipo BSON, não pelo tipo JS: `ObjectId`, `ISODate` e os outros tipos marcados são
  objetos JS mas valores escalares.
- Task 10: qualquer propriedade própria `__bson` conta como marca, enumerável ou não.
- Task 11: `db.runCommand({ping:1}).ok` é `Int32(1)` (decisão 24: inteiro de 32 bits vira
  Int32); a lista de métodos de um erro de método inexistente traz todos os métodos do
  objeto, inclusive os de escrita (spec §7.4).
- Task 5: o teste usa `2.5` em vez de `3.14` (`clippy::approx_constant`).
- Task 12: `MongoDriver` tem `impl Default` (`clippy::new_without_default`).
- Task 14: o teste de vazamento olha o `Debug` dos `ClientOptions` montados (nem a senha do
  usuário nem a da frente SOCKS aparecem), não o `ConnectTarget`, que nunca tem a senha.
- Task 15: o teste do `connections.toml` carrega um arquivo temporário, salva e lê o texto
  (o `ConnectionStore` não tem `Default` nem `Serialize`); o campo provisório
  `ConnectionFormState::mongo` da Task 3 sai, e o `MongoParams` passa a vir dos campos novos.
- Task 16: `Candidate.user` é `Option<String>` (comparar com `as_deref()`), e um helper de
  teste pequeno monta o contêiner a partir de `fake` + `parse_one`.
- Task 17: o teste olha o bloqueio do agente pelos botões do dock (`dock_buttons`) ou pelo
  texto do painel, porque `App::ai_blocker` não é visível fora de `app`.
- Task 18: `NavInput::once(Nav::Down)` / `once(Nav::LastRow)`; `Home`/`End` rolam a visão
  de texto na horizontal. Os quatro snapshots que a task cita são escritos nela.
- Task 19: o serviço do `compose.yaml` entra no `services:` que já existe.
- Testes que o plano deixa só com um comentário no corpo ganham a asserção que o comentário
  descreve; regras repetidas (opções da URI, armadilhas dos `Proxy`, folhas do Extended
  JSON) têm uma implementação só.

- Task 5: `bson` com `features = ["serde", "serde_json-1"]`: sem `serde` o módulo
  `extjson` (e `into_relaxed_extjson`) não existe; o plano listava só `serde_json-1`.
- Task 5: o escritor de Extended JSON relaxado (`db::mongo::convert::relaxed_json` para um
  valor, `relaxed_json_document` para um documento) é a única implementação; a visão de
  texto da Task 18 o reusa. Datas fora dos anos 0000–9999 vão para a grade como texto em
  Extended JSON.

- Task 6: a barreira falha fechado também onde o plano não dizia (aggregate sem pipeline
  ou com estágio que não é documento → `Admin`; corpo de item de `bulkWrite` que não é
  documento → `Destructive`). `DbError::OpRefused` vira `ErrorCode::ReadOnly` no CLI/MCP.

- Task 9: o motor ganhou a mensagem `MongoUnsupportedValue` (função ou `Symbol` não
  convertem para BSON), que o plano exigia sem dar o texto. As colunas de erro do QuickJS-ng
  já são deslocamentos em bytes UTF-8, o que a decisão 26 pede.
- Task 10: os tipos BSON são construídos em Rust (`__dbtui.bson`) e os protótipos ficam
  num registro somente leitura `__dbtui.types` (não em `Persistent`, que poderia sobreviver
  ao runtime). `new NumberInt(n)` dá Int32, como no mongosh, por um valor marcado `"int"`
  (sem isso virava `{}` em silêncio). Qualquer propriedade própria `__bson` é marca: um campo
  de usuário com esse nome é reservado. Datas e regex reais são reconhecidas por
  `JS_IsDate`/`JS_IsRegExp` (duas chamadas `unsafe` com comentário `SAFETY`).
- Task 11, barreira: os argumentos viram BSON uma vez só, e o mesmo BSON é classificado e
  enviado. O estado de todo cursor fica numa tabela em Rust, com teto de cursores vivos e de
  bytes (64 MiB) e leitura de um documento por vez até `min(batchSize, 1000)` ou o orçamento
  de bytes. `Error.prepareStackTrace` e `Error.stackTraceLimit` são travados no prelúdio
  (o QuickJS-ng os roda até ao montar a recusa). Erros do servidor são capturáveis; erros
  do backend e o cancelamento terminam o statement. Cursores sem referência são fechados
  por um `FinalizationRegistry`. `Engine::set_database` é assíncrona e devolve `Result`.
- Task 11, limite da garantia da recusa (muda o texto do spec §7.8, ajustado na Task 20): o
  QuickJS-ng engole o erro não capturável no executor de `Promise`, em geradores assíncronos
  e em thenables. A garantia passa a ser: nenhum I/O depois de uma recusa, e o resultado do
  statement é a recusa; JavaScript puro pode correr até a próxima checagem de interrupção.
  Para que o cancelamento e a recusa terminem o statement mesmo nesses caminhos, a partir
  da segunda checagem o motor alterna o limite de memória entre 1 byte e o normal (a
  alocação falha de forma não capturável, e a checagem seguinte volta a lançar um erro não
  capturável); tudo volta ao normal no fim do statement. Um job que se reenfileira dentro
  de um laço que captura tudo ainda gira: o cão de guarda da Task 12 cobre esse caso.
- Task 12: o cão de guarda espera 3 s (abaixo dos 5 s do worker); a sessão é dona do
  `Interrupter` e troca por um novo quando dá o motor por perdido; o statement seguinte
  avisa que o contexto foi perdido (`MongoContextLost`). `FakeDocs::deny_kill_ops()` testa a
  falta de permissão de `killOp`. Um cursor lido num statement seguinte mantém o comentário
  da geração em que nasceu (limite documentado).
- Task 13: as credenciais da frente SOCKS5 são comparadas com uma dobra XOR de tempo
  constante (a função de `ring::constant_time` está obsoleta e o clippy recusa). Um host
  IPv6 é passado sem colchetes a `SocksFront::start`.
- Task 14: decisão 20 emendada (`authSource` do TXT do SRV; texto no plano). O driver
  desiste um pouco antes do timeout do app (`driver_limit`: seleção de servidor abaixo do
  timeout da conexão e `connect_timeout` abaixo da seleção), para o motivo real (porta
  recusada, certificado, nome) chegar ao usuário. Um erro do `kill_ops` que não é recusa
  de permissão guarda o próprio motivo. `scripts/check-tls-deps.sh` roda no CI e no
  release; os certificados de teste estão em `tests/fixtures/tls/`.
- Task 15: o formulário lê a URI ao colar, ao sair do campo e no Enter/Ctrl+T; uma conexão
  Mongo sempre grava `transactions = default` (o campo fica escondido) e um `verify-ca`
  salvo volta como `verify-full` ao editar (decisão 19). `cargo-insta` instalado.
- Task 16: "escolher um database na árvore" é o seletor de conexão/database (F6): a árvore
  não tem ação de escolher. Um contêiner Mongo sem `MONGO_INITDB_ROOT_*` não tem usuário
  (`None`); com elas, `auth_source = "admin"`. Colar uma URI num formulário ligado a
  contêiner desliga o contêiner. A regra de pedir senha (só com usuário no Mongo) é uma só,
  `connect::asks_password` sobre `ConnectionFormState::saved_password_mode`.
- Task 17: a guarda de explain fica em `run_active`, antes de parâmetros e confirmação;
  alternar o modo do agente numa aba Mongo também mostra `AiMongoLater`.
- Task 18: o botão ¶ Texto fica sempre habilitado (fora de abas de plano), como no plano. A
  visão de texto de um statement que falhou mostra o log já recebido (decisão 13) e depois
  o erro; é o único lugar da TUI que desenha o log. Para o teste, `{ print('a'); throw 1 }`
  é um statement só (`print('a'); throw 1` vira dois). O texto só é tokenizado e desenhado
  até a borda direita (mais 64 bytes de folga para a cor), e a cópia do texto usa o mesmo
  teto do OSC 52 da grade (`App::copy_cap`). Datas: forma relaxada só de 1970 até onde o
  `jiff` alcança (cerca de um dia antes do fim de 9999); fora disso, a canônica
  `{"$numberLong": ...}`; a relaxada sempre com milissegundos (`.000`), como o mongosh.
- Task 19: o cancelamento medido contra o MongoDB 6.0 e 8.0 para a operação no servidor
  pelo fechamento da conexão (`ClientDisconnect`), quando o motor solta o future do driver;
  o `killOp` pelo comentário roda depois e fica como rede de segurança para quando a
  conexão não fecha. O objetivo da decisão 15 (o servidor para em menos de 5 s) está
  cumprido; o spec ganhou a nota na Task 20. O `mongo80` tem o alias `mongo80-unlisted`,
  fora do certificado de teste, para provar que o TLS pelo bastion confere o nome do
  destino. A imagem do `ssh-bastion` não constrói no ambiente desta execução (o `apk` busca
  `dl-cdn.alpinelinux.org`, fora da lista de hosts liberados): os dois testes do bastion em
  `net_mongo` e os de `net_ssh` só compilaram aqui e rodam no CI. Os outros 7 testes de
  `net_mongo` e as suítes de PostgreSQL, MySQL, CLI, Docker e MCP passaram contra
  servidores reais.
- Task 20: binário de release com 31.277.464 bytes (29,8 MiB); o crescimento em relação à
  0.12.0 não foi medido aqui. `cargo-deny` não está instalado neste ambiente (o CI roda).
  `docs/*/guides/mouse.md` ganhou a linha do botão ¶.
- Disco: o `target/` passou de 50 GB com a compilação incremental; a execução usa
  `CARGO_INCREMENTAL=0`.

Revisão final da etapa 2a (sobre `0e03a1a..37e4e66`): nenhum crítico, cinco importantes,
corrigidos numa onda só e aprovados numa re-revisão (`1336a74`..`d57316d`):

- o texto da URI colada não aparece mais com a senha (o `Debug` do formulário a omite, e o
  campo é desenhado com `:senha@` e as opções secretas mascaradas);
- um item de `bulkWrite` que não é documento, ou com filtro que não é documento, é
  `Destructive` (falha fechada), com uma tabela de testes dos ramos que falham fechado;
- o teste do cão de guarda roda sozinho em `tests/mongo_watchdog.rs` (a thread solta não
  disputa mais CPU com os testes de tempo da lib);
- um `;` antes de `else`, `catch` ou `finally` não divide o statement (mesma regra das
  quebras de linha);
- opções legadas (`sslClientCertificateKeyPassword`, `sslPEMKeyPassword`, ...) e qualquer
  opção com "password" no nome são recusadas, nunca gravadas no `connections.toml`.

Também entraram: pausa de 50 ms no `accept` do SOCKS5 depois de uma falha;
`MongoDriver::with_backend` só em builds de teste; "Texto copiado (n linhas)" ao copiar a
visão de texto; o healthcheck do `mongo80` só passa no servidor definitivo (não no
temporário do initdb); ajustes de texto nos guias e no ARCHITECTURE. O comentário de
`credential_source` estava certo (o driver 3.10.2 preenche a base da credencial no parse) e
ficou, agora com a referência ao código do driver.

Integração: com a rede liberada, a suíte inteira (`scripts/it.sh`) rodou em `d57316d` com o
bastion: `net_mongo` 9, `net_pg` 35, `net_mysql` 37, `net_ssh` 7, `net_cli`, `net_docker` e
`net_mcp` 4 cada, nenhum pulado. Neste ambiente os contêineres de build não passam pelo
proxy da sessão; a imagem do sshd foi construída com um override local do compose (fora do
repositório).

Decisões tomadas pelo executor em nome do mantenedor (cada uma com o custo se estiver
errada):

- Pacote de correções da varredura prévia do plano (F1–F20): só fazem o plano compilar,
  passar no clippy e seguir o spec §7.4. Custo: retrabalho local.
- `new NumberInt(n)` dá Int32 por um valor marcado, como no mongosh. Custo: pequeno.
- Cancelamento e recusa terminam o statement mesmo onde o QuickJS-ng engole o erro: limite
  de memória alternado a partir da segunda parada; a garantia da recusa passa a ser "nenhum
  I/O depois dela, e o resultado é a recusa" (nota no spec §7.8). Custo: um caminho JS puro
  pode rodar até a próxima checagem.
- Tetos de cursores vivos e de bytes guardados (64 MiB); leitura por lote limitada. Custo:
  um script legítimo com muitos cursores abertos recebe erro capturável.
- `server_selection_timeout` abaixo do timeout do app e `connect_timeout` abaixo dele (o erro
  real aparece em vez de "timed out"). Custo: mensagem diferente num caso de borda.
- Decisão 20 emendada: base da credencial = `auth_source` explícito → `authSource` do TXT
  do SRV → database → `admin`. Custo: baixo; segue a especificação de URI do MongoDB.
- Os snapshots `buttons_flow__full_screen_{80x24,120x40}_pt` mudaram na Task 18 (só o botão
  ¶ novo), como o plano permite para telas com botões de resultado.
- Cancelamento: o fechamento da conexão (`ClientDisconnect`) para a operação no servidor
  antes do `killOp`, que fica como rede de segurança (nota no spec, decisão 15). Mudar a
  ordem fica fora da 2a.
- Residuais da re-revisão final levados para a 2b: a máscara da URI falha aberta com `@` cru
  num valor de opção depois do `?` (só exibição, URI já recusada); `Shape::of` clona o array
  duas vezes; o campo "Mongo options" não é mascarado enquanto se digita uma opção secreta
  (recusada ao salvar); `do f(); while (x)` vira dois statements.

Avisos para as próximas tasks:

- O teto de 1 MiB do `Log` por statement (com a linha de corte) fica no motor (Tasks 9 e
  11): o worker e o app repassam as entradas sem limite.
- Task 11 recebe três ajustes do motor: avaliar o prelúdio com `filename` próprio (senão a
  posição de erro pega uma linha do prelúdio); checar o cancelamento depois de rodar a fila
  de jobs (senão um cancelamento durante os jobs vira sucesso); e tornar observável, no
  teste, que a recusa não é capturável.
- Task 12: cão de guarda — se a resposta de um statement cancelado não chega em alguns
  segundos, a sessão responde `Cancelled`, dá o motor por perdido e cria outro no próximo
  `execute`; o teste usa o job que se reenfileira dentro de um laço que captura tudo.
  `Engine::set_database` é `async` e fica na fila atrás de um statement em andamento. Um
  cursor lido num statement seguinte mantém o comentário da geração em que nasceu (o
  `killOp` do cancelamento da geração nova não o encontra).
- Task 14: os streams são soltos na thread do motor, fora do contexto do tokio; o `Drop` do
  `DocStream` do driver não pode precisar do runtime.
- Task 12: depois do `Drop` do motor, o `Interrupter` compartilhado fica em `u64::MAX`;
  nunca reusar um `Interrupter` entre motores.

- `lang::classify` responde `Select` para todo statement Mongo, menos `use`: serve só como
  dica de paginação (spec §7.5) e nunca como sinal de "seguro". A única garantia é a
  barreira por operação (Tasks 6 e 11).

Itens menores deixados para a revisão final da etapa 2a:

- Lexer: marcas combinantes e ZWJ/ZWNJ em identificadores, `#private`, escape de `\r`
  isolado.
- Divisão de statements: `!`, `~`, `++`, `--` no começo da linha seguinte continuam o
  statement (a regra literal do spec); `;` separa um `if (x) f(); else g()` de uma linha;
  o comentário depois de `;` vai para o statement seguinte de forma inconsistente;
  `use ""` é aceito (recusar aqui ou na sessão); o reexport `crate::mongo::parse` tem um
  nome genérico demais; quebra de linha irregular num doc comment de `split.rs`.
- URI (Task 4): `mongodb+srv://` com porta ou com vários hosts é aceito (a porta some na
  string do driver; a especificação do MongoDB recusa os dois); `tls`/`ssl` repetidos ou
  com valor inválido ficam com o último; `authMechanism=` vazio gera mensagem com espaço
  duplo; `mongodb://:senha@h` guarda a senha com usuário vazio (decisão 21: sem
  autenticação); `tr` chamado pelo caminho completo; as mensagens `FormUri*` ficaram no
  meio do grupo SSH do `i18n`; faltam testes de `@` não codificado na senha, usuário vazio,
  `[::1` e `h:`; os nomes antigos `sslClientCertificateKey*` não estão entre as opções
  recusadas.
- BSON (Task 5): `MAX_BSON` é conferido no início de cada valor (um valor grande passa um
  pouco do teto) e não tem teste; `admit` não põe `_id` primeiro quando o primeiro lote não
  tinha `_id`; o teste `later_keys` não confere o tipo da coluna nova; a faixa de anos das
  datas não é uma constante nomeada; `$binary` clona o valor para gerar o base64.
- Barreira (Task 6), prioritários na triagem: os ramos que falham fechado (aggregate sem
  pipeline ou com pipeline inválido, `{explain: 1}`, item de `bulkWrite` que não é
  documento, nomes com outra caixa, `mapReduce`, `findAndModify`, `bulkWrite`, `$out` numa
  chave que não é a primeira do estágio via `runCommand`) não têm teste; um `filter` que
  não é documento num item `deleteMany`/`updateMany` conta como `Write`, não `Destructive`,
  contra o doc comment. Outros: `OpClass::Read.localized()` devolve `"read"` fixo;
  `command_class` clona os estágios; o teste da mensagem não distingue as duas políticas.
- `Log` (Task 7): o "tira o log, troca o resultado, devolve o log" aparece em
  `app/exec.rs` e em `result.rs`; o teste da aba com log não tem o caso negativo; falta uma
  linha `///` em branco no doc novo de `Session::execute`.
- Servidor falso (Task 8): filtros com operador (`$gt`), caminho com ponto e `{a: null}`
  são tratados como igualdade simples em silêncio (um teste com eles passaria com resultado
  vazio em vez de falhar); a projeção `{_id: 1}` devolve o documento inteiro; `hold_reads`,
  views em `listCollections`, o comentário de `run_command` e o `close` de cursor de
  `aggregate` não têm teste; o comentário do `allow(clippy::large_enum_variant)` em
  `CursorRequest` é fraco.
- Motor (Task 9): `printjson` monta o texto inteiro antes do teto de 1 MiB do log, e `print`
  copia a string antes de olhar o limite (memória Rust fora do limite do QuickJS); `to_js`
  usa a mensagem `MongoUnsupportedValue`, que fala da direção JS→BSON, e os nomes de tipo
  nela não são traduzidos; um valor final que não converte vira erro sem o prefixo
  `TypeError` e sem posição, diferente do mesmo erro dentro de `print`; o doc de
  `Engine::start` não diz que bloqueia alguns milissegundos até o motor ficar pronto.
- ~~Prioritário (achado na Task 10, código da Task 5): `relaxed_json` escreve datas depois
  do ano 9999 como 9999-12-31~~ — corrigido na Task 18.
- Tipos BSON no JS (Task 10): o base64 de `BinData`/`UUID` é decodificado antes do teto de
  tamanho; uma regex do BSON não volta byte a byte (o `source` do JS escapa `/` e troca o
  padrão vazio por `(?:)`, como no mongosh); um `Proxy` com `has` falso esconde a marca
  `__bson`; faltam testes de adulteração (valor marcado dentro de `Proxy`,
  `Object.prototype.__bson`, `Date.prototype.getTime` trocado, `ObjectId.prototype`
  mudado, reatribuir `__dbtui.types`); o escopo de um `Code` com escopo volta com as chaves
  ordenadas; `NumberLong.toJSON` perde precisão acima de 2^53; uma closure `text` sombreia a
  função `text` em `engine/convert.rs`.
- API do shell (Task 11): um `__dbtui.cursor` chamado direto lista métodos internos no erro
  de método inexistente; `Shared::throw` ainda usa `throw_type`/`throw_range` do `rquickjs`
  (mensagem cortada em 256 bytes) ao lado do `throw_error` novo; enquanto o limite de
  memória está baixo (ver decisões), um cursor solto perde o job de fechamento e a entrada
  fica até o fim do motor (limitado pelos tetos).
- Sessão (Task 12), prioritário: o teste do cão de guarda deixa uma thread a 100% de CPU
  até o fim do binário de testes da lib (pode deixar testes de tempo instáveis num CI de
  dois núcleos); mover para um binário de integração próprio. Outros: todo erro do
  `kill_ops` vira "sem permissão de killOp", até perda de conexão; um lote ainda é lido
  depois de o receptor sumir; os lotes de 100 documentos não têm teto de bytes; um
  `target.database` vazio pula o database da conexão; um resultado já em memória
  cancelado ainda manda todas as linhas; `[]`/`{}` dão uma coluna `_id` sem estar no doc.
- SOCKS5 (Task 13): a resposta de sucesso sai antes de conectar ao socket do lease (túnel
  perdido aparece como EOF, não como recusa SOCKS); o laço de `accept` gira num erro
  persistente (EMFILE) e não limita conexões; faltam testes de ATYP 4, ATYP desconhecido,
  entradas truncadas, timeout e dos bytes das recusas.
- Driver (Task 14): a frente SOCKS5 vive com a sessão, não com o `DriverBackend` (clones
  do `Arc` no motor ou num `CancelHandle` podem falar com uma porta já fechada); arquivos
  `mongo-ca-*.pem` antigos e `.tmp` de uma escrita interrompida se acumulam no diretório
  dos sockets; uma versão ausente vira `""` em silêncio; os erros de `load_native_certs`
  são descartados; o doc de `credential_source` diz que o driver resolve database e
  `admin` no parse (só resolve o `authSource` do TXT). Uma execução do `cargo test` teve
  uma falha não identificada na lib (provável o teste de contrato com 500 ms, já alargado).
- Prioritário (Task 15): o texto da URI digitada (com a senha) fica numa `String` comum do
  estado do formulário, aparece no `Debug` derivado e é desenhado sem máscara depois de um
  erro. Outros: um clique numa linha que some depois da leitura da URI deixa o foco num
  campo escondido; uma URI inválida é ignorada ao salvar de outro campo;
  `i18n::with_locale` (só de teste) não restaura o idioma num pânico.
- Docker e árvore (Task 16): o braço `Schemas` de `completion_answer` (aba Mongo sem
  database) não tem teste; `refresh_completion` só roda depois de DDL (vivo na 2b);
  `contains("mongo")` também casa `mongo-express` (segue a decisão 30).
- Visão de texto (Task 18): copiar o texto inteiro mostra "Valor copiado"; o sabor do texto
  é escolhido em dois lugares (`app/exec.rs` e `app/results.rs`); os helpers
  `without_timing` e `rerun_in_english` estão duplicados entre `tests/*_flow.rs`; `lines()`
  reformata o documento visível a cada quadro; o teste de corte do `text_line` não exercita
  a folga do lexer.
- Integração (Task 19): o `Home` do bastion é cópia reduzida do de `tests/net_ssh.rs` (ir
  para `tests/common/ssh.rs`); o healthcheck do `mongo80` pode passar durante o `mongod`
  temporário do initdb (corrida possível no CI); uma frase do `CONTRIBUTING.md` editada não
  foi re-quebrada.
- Guardas (Task 17): os testes do CLI e do MCP não distinguem o `ensure_supported` novo
  (logo depois de `find_saved`) dos braços `MongoShell` da Task 3; o dock da IA ainda mostra
  os botões de conversa com o bloqueio do Mongo; a guarda extra em `ai/free.rs` não tem
  teste.

## Etapa 2b — navegar: concluída

Plano `2026-12-13-mongodb-etapa-2b.md` (16 tarefas; revisado por um revisor independente
antes da execução, correções em `a1e94f5`, seção "Revisão independente do plano").

| Task | Estado | Commits |
|---|---|---|
| 1. helpers de teste compartilhados | concluída, revisão limpa | `104cd27` |
| 2. trocar um resultado mantendo o log | concluída, revisão limpa | `f011b57` |
| 3. servidor falso estrito, `$sample` e índices | concluída, revisão limpa | `6fd5a5a` |
| 4. frente SOCKS5 no `DriverBackend` | concluída, revisão limpa | `b7cb0f7` |
| 5. limpar arquivos de CA antigos | concluída, revisão limpa | `a54e016` |
| 6. `class` no nível zero roda de novo | concluída, revisão limpa | `8cc8b37` |
| 7. `[mongodb]` no `config.toml` | concluída, revisão limpa | `cd333b1` |
| 8. inferir campos de uma amostra | concluída, revisão limpa | `c4aba02` |
| 9. índices com TTL e parcial | concluída, revisão limpa | `18c19d8` |
| 10. `describe_table` e `schema_columns` | concluída, revisão limpa | `5111fdf` |
| 11. campos e índices na árvore | concluída, revisão limpa | `f8bce33` |
| 12. autocomplete do shell, puro | concluída, revisão limpa | `9a46db4` |
| 13. autocomplete do Mongo no editor | concluída, revisão limpa | `4a340d0`, `351c620` |
| 14. estrutura contra MongoDB 6.0 e 8.0 | concluída, revisão limpa | `ccdb0cc` |
| 15. resíduos da revisão final da 2a | concluída, revisão limpa | `d98d297` |
| 16. documentação e verificação final | concluída, revisão limpa | `d3a619a` |

Merge da `main` 0.16.0 entre as Tasks 3 e 4: `c12b0ba`, adaptações `d9a097e`..`2d64013`,
revisão limpa. Correções para as tasks seguintes na seção "Integração da main" do plano.

Decisões de execução da 2b:

- O merge `c12b0ba` sozinho falha dois snapshots de `mongo_flow` (a marca de execução da
  `main`), corrigidos logo depois em `d9a097e`. Fica como exceção registrada à regra "cada
  commit passa sozinho": a branch já é pública e reescrever o merge exigiria force-push.
  Custo: um commit que não serve para `git bisect`.
- `scripts/check-tls-deps.sh` roda só nas tasks que mudam `Cargo.toml` ou `Cargo.lock`, e uma
  vez na verificação final (Task 16): o script só olha a árvore de dependências, que sem essas
  mudanças não muda.
- Task 11: o painel Databases tem 24 colunas no layout padrão, então campos e índices longos
  aparecem cortados (como as colunas SQL). O teste de integração do plano esperava ver os
  rótulos inteiros na tela, o que nunca passaria; ele passou a afirmar a sequência exata de
  linhas da árvore (os rótulos inteiros) e, na tela 80x24, só o que cabe. Os snapshots mostram
  o corte, que é o que o usuário vê.
- Task 13, desempenho do autocomplete do Mongo (decisão 24 do plano): o plano B como escrito
  ficava em ~7,5 ms por tecla num script de 10 000 linhas; os começos de statement passaram a
  ser reaproveitados entre edições, e cada lista cai para 0,1–0,7 ms (release). Um teste
  compara o caminho incremental com a divisão do zero depois de 15 tipos de edição.
- Itens menores das revisões ficam para a triagem do fim da etapa. Prioritários: o servidor
  falso trata regex e arrays no filtro como igualdade (Task 3); `class A extends class {} {}`
  deixou de rodar (Task 6, raro); `select_tree_row` duplicado entre dois testes (merge); uma
  chave com ponto (`"a.b"`) e o caminho `a` → `b` dão o mesmo nome de coluna (Task 8); os
  caminhos de erro de `describe_table` sem teste (Task 10); a análise do autocomplete do
  Mongo entra em pânico com um cursor fora de um limite de caractere (Task 12).

Revisão final da branch inteira (2b): pronta, sem Critical nem Important, 8 Minors. Um teste
aleatório do revisor (3000 scripts × 40 edições) achou uma divergência no reaproveitamento dos
começos de statement, só em template malformado. A onda final `933cc7c`..`ec4e5ca` corrigiu os
8 Minors e os itens baratos da triagem, com nova revisão limpa:

- nenhum statement termina dentro de `${...}` (o divisor segue a substituição como o lexer, numa
  função compartilhada); um teste aleatório com semente fixa compara o caminho incremental com a
  divisão do zero. Código válido divide como antes; em código quebrado, um `)` ou `]` que fecha
  além de um `${` já não termina o statement;
- depois de `new`, `await`, `typeof`, `void`, `delete`, `throw`, `case`, `in`, `of`, `yield`,
  `else` e `do` o autocomplete oferece os globais;
- a análise do autocomplete aceita qualquer cursor (limita ao texto e ao limite de caractere);
- a amostra para em `size` documentos; `unique` numérico (drivers antigos) conta como único;
- classes e `let` chamados `of`, `async` ou `await` rodam de novo, sem `;` dobrado;
- Tab sem efeito numa aba Mongo não roda a análise; `select_tree_row` em `tests/common`;
  testes dos caminhos de erro de `describe_table`; docs do motor (pilha) e da conexão
  (os monitores do driver conectam na hora) corrigidos.

Ficam para o início da 2c: o servidor falso recusar regex e arrays no filtro (a 2c traz testes
de CLI/MCP com filtros); CLI e MCP lerem `[mongodb]` (decisão 8); `class A extends class {} {}`;
"unique" sem tradução em pt-BR; `let static`/`let yield` (raros, a nova revisão os achou). A
chave com ponto (Task 8) fica como limitação documentada. Os demais Minors são cosméticos, só
de teste ou inalcançáveis pelo app, e ficam como estão.

## Etapa 2c — CLI, MCP e guia: concluída

Plano `2026-12-20-mongodb-etapa-2c.md` (14 tarefas; revisado por um revisor independente
antes da execução, correções em `3a34671`, seção "Revisão independente do plano"). Uma
varredura de conflitos antes da Task 1 achou 18 ajustes (2 graves: um teste existente que
quebraria com "único" e um teste de ordem de chaves que passava antes da mudança); cada um
vai com a sua task.

| Task | Estado | Commits |
|---|---|---|
| 1. servidor falso estrito (regex e arrays) e lotes contados | concluída, revisão limpa | `e57ee04` |
| 2. `class extends class`/`function` e `let static`/`let yield` | concluída, revisão limpa | `f3ccfeb` |
| 3. marcas de índice (TTL, parcial) no CLI e no MCP, "único" na árvore | concluída, revisão limpa | `905df95` |
| 4. JSON na ordem em que foi montado (`preserve_order`) | concluída, revisão limpa | `18a03c9` |
| 5. Extended JSON na exportação e no copiar como JSON | concluída, revisão limpa | `8872791` |
| 6. `[mongodb]` lido sem a UI | concluída, revisão limpa | `550fcad` |
| 7. um contexto limpo por chamada (`Session::reset_context`) | concluída, revisão limpa | `00cd74a` |
| 8. scripts Mongo no núcleo sem UI (vários statements, log, contexto limpo, só leitura) | concluída, revisão limpa | `a60347f` |
| 9. `--url mongodb://` e `mongodb+srv://` | concluída, revisão limpa | `1e48a88` |
| 10. a frente do CLI | concluída, revisão limpa | `2216415` |
| 11. a frente do MCP | concluída, revisão limpa | `70a948d` |
| 12. CLI e MCP contra o MongoDB 6.0 e 8.0 | concluída, revisão limpa | `d00fc12` |
| 13. o GIF do MongoDB | concluída, uma rodada de correção, revisão limpa | `ff2adce`, `2b4fc7f` |
| 14. documentação e verificação final | concluída, revisão limpa | `a1afa3d` |

O que a 2c entrega: o `databasetui query/tables/schemas/describe` e o servidor MCP abrem
conexões MongoDB, sempre somente leitura (`decide_in` dá `Plan::ReadOnly`, e a barreira
recusa o resto antes do I/O, com o código `read_only` e a dica de que a escrita vem depois);
um script por chamada, com vários statements, o resultado do último e o que o `print`
escreveu num campo `log`; contexto JavaScript novo a cada chamada (`reset_context`);
documentos em Extended JSON relaxado no JSON do CLI, do MCP e na exportação JSON da TUI;
`serde_json` com `preserve_order`; `[mongodb]` lido pelo CLI e pelo MCP; `--url mongodb://`
e `mongodb+srv://`; `script` como sinônimo de `sql` e `language` no `list_connections`;
marcas TTL e parcial nos índices; as pendências da 2b (falso estrito, `class extends class`,
`let static`, "único"); testes contra o MongoDB 6.0 e 8.0; o GIF `docs/media/mongodb.gif`; o
guia `docs/{en,pt-BR}/guides/mongodb.md`, o README, o site e as emendas 2c do spec.

Decisões de execução da 2c:

- Task 2: o `const` nunca chama `is_binding_name` (vira sempre `var`); só o `let` passa
  `for_let = true`.
- Task 8: um tempo esgotado ou uma interrupção no meio do script também devolvem o log até
  ali (a decisão 6 do plano lida como valendo para todo erro). O teto do log do script
  reaproveita o `Log` do motor.
- Task 11: o `cap_log` do MCP conta a linha de corte dentro dos 16 KiB e mede bytes UTF-8, não
  o JSON escapado: um log só de caracteres de controle pode passar dos 64 KiB da resposta.
- Task 12: deixar `Policy::check` aceitar escrita não deixa vermelho o teste de que nada foi
  escrito, porque o shell tem uma segunda guarda (`refuse` em `engine/shell.rs`: não há
  caminho de escrita nesta etapa). É defesa em profundidade, não falta de teste.
- Task 13: o seed roda por `mongosh --eval` (por pipe o mongosh age como sessão interativa) e
  usa datas relativas por causa do índice TTL; a gravação local funcionou na primeira
  tentativa.
- Task 14: o `docs/ARCHITECTURE.md` não tinha linha `headless` na tabela de módulos; ela foi
  criada, com os scripts do MongoDB. A seção `## MongoDB` do README fica depois de "Three
  ways to use it", cuja última parte é o MCP.

Revisão final da etapa 2c inteira (`5c51c96`..`3802612`): pronta com correções. Um item crítico
de segurança: uma senha com `/`, `?` ou `@` sem codificar (`ana:12/ss@h`) passava por
`mongo::uri::parse` e virava host, database ou opção, e pelo formulário chegaria ao
`connections.toml` (o buraco vinha da 2a). Três importantes: a resposta de erro do MCP sem teto de
log; `is_cut_line` dependendo do idioma (teste instável); `run_query` abrindo o Mongo sem
`read_only` num caminho inalcançável. A onda final `1586785`..`8f8d0d8` (16 commits) corrigiu os
quatro e mais:
- `mongo::uri::parse`, a fonte única do formulário e do `--url`, recusa `@` depois do primeiro `/`
  ou `?` (o `@` que fecha usuário e senha vem antes deles), com mensagem fixa que não repete a URI;
  um `@` literal em database ou opção passa a ser escrito `%40`;
- `mongodb+srv://` com porta é recusado (o spec §7.1 dizia que a porta era ignorada);
- o erro do MCP corta o log em 16 KiB; a linha de corte do motor é reconhecida pelo tamanho, não
  pelo texto; toda sessão Mongo do `run_query` abre somente leitura;
- README, visão geral e site dizem que o MongoDB é só leitura, ainda sem agente nem EXPLAIN;
- testes e comentários baratos da triagem.
A nova revisão deu 17/17 resolvidos e passou 31 URIs (IPv6, vários hosts, sem senha, `%40`
seguido de `/`, srv) sem vazamento. Testes: 2679 passando; integração com MongoDB 6.0 e 8.0,
PostgreSQL, MySQL e SSH verde.

Decisões do controlador na 2c, com o custo se erradas:
- a recusa da barreira continua impossível de capturar com `try/catch` (decisão 31 do spec),
  mesmo no CLI e no MCP — custo: um script que quisesse tratar a recusa não consegue;
- as 18 correções da varredura de conflitos foram aceitas como propostas (só fazem o plano
  compilar, passar e testar o que diz) — custo: retrabalho local;
- o aviso de `[mongodb]` inválido no MCP sai mesmo sem conexão Mongo (só stderr) — custo: um
  aviso a mais;
- a mudança extra no `features.ts` da Task 14 ficou — custo: reverter uma linha;
- os Minors cosméticos ou só de teste ficaram como estão (lote vazio do contador, comentários de
  `class`, teste do `Tunneled` sem barreira, placeholder `Err(no_statement())`, `localhost` no
  `--url` dos testes de integração, pôster PNG com a CLI, linhas longas do ARCHITECTURE).

Para o início da etapa 3: nota do invariante de `is_cut_line` (um `MongoContextLost` antes das
linhas do motor inflaria a conta; inalcançável no CLI e no MCP); emenda no spec §7.1 sobre srv com
porta recusado; as mensagens de `UriError` são traduzidas, mas o CLI e o MCP iniciam em inglês.

Fica para as próximas etapas: a escrita no Mongo pelo CLI e pelo MCP (`--write`, `execute`,
produção, transação em replica set e `atomic: false` em standalone) e a confirmação de
operações destrutivas na TUI (etapa 3); explain, transações da TUI e o agente de IA sobre
conexões Mongo (etapa 4). Sem etapa: resultados intermediários de um script, a chave de
documento com ponto (`"a.b"`) e o `describe` de coleções `system.*`.

## Etapa 3 — escrita: concluída

Plano `2026-12-22-mongodb-etapa-3.md` (15 tarefas).

| Task | Estado | Commits |
|---|---|---|
| 1. itens de abertura e a conexão de produção | concluída | `5574d9e` |
| 2. `WriteOp` e o driver | concluída | `958cc12`, `cd94df9`, `831a6d9` |
| 3. o servidor falso escreve | concluída | `0ad8b9e`, `5a1e4f7`, `dfc39a1` |
| 4. políticas e recusas | concluída | `252ec07` |
| 5. escrita de documentos no motor | concluída | `b1a8711`, `03aa79d`, `ca11fb0`, `6fb2857`, `992b91e`, `8574f6f` |
| 6. `bulkWrite`, DDL, `$out`/`$merge` e `runCommand` | concluída | `2a544b1`, `fa7e213`, `84a75bc`, `341ce9f` |
| 7. a sessão escreve | concluída | `df0ed93`, `c79c358`, `bbf35bf` |
| 8. a pergunta, do motor ao worker | concluída | `98edb63`, `8692d1a`, `d71272c` |
| 9. a confirmação na TUI | concluída | `9b343e4`, `34dfae7`, `954e904`, `948b233` |
| 10. transações na sessão | concluída | `844b569`, `b25202b` |
| 11. escrita sem interface | concluída | `4ff541f`, `d6615d9`, `b816de7` |
| 12. o CLI | concluída | `7a74242` |
| 13. o MCP | concluída | `34470fe`, `0599121`, `2f8a1e5`, `924b50c` |
| 14. `mongo80-rs` e os testes de integração | concluída | `a47f26f`, `3b83863`, `1f8f589`, `156d837` |
| 15. documentação e verificação final | concluída | `65f0fb6`, `7d91b65`, `d63d13c`, `bf14253`, `e3888c3` |

Sobre as mensagens de `UriError`: elas são traduzidas, mas o CLI e o MCP rodam em inglês, e
por isso saem em inglês lá. Nenhuma mudança de código.

Revisão final da etapa 3 inteira, em duas partes (núcleo; app e linha de comando): pronta com
correções, nenhum item crítico. A onda final `4f2c434`..`cd4f515` (15 commits) corrigiu:
- uma falha de uma função assíncrona que ninguém espera (`await`) aparecia como sucesso, e o script
  era confirmado; agora ela é o erro do statement;
- fechar o cliente MCP no meio de uma escrita deixava a transação aberta; agora o fim da entrada
  cancela o que roda e espera o rollback (vale também para SQL);
- `drop()` respondia `false` num cluster com shards, depois de apagar a coleção;
- a pergunta de produção não dizia o nome da conexão; o histórico e o painel Saída não diziam o que
  um script que falhou deixou gravado; o status dizia "Executando" enquanto a pergunta esperava;
- o cancelamento do resto de um resultado cortado podia atingir o statement seguinte da mesma sessão
  MCP. Num PostgreSQL 16 real, 25 de 40 statements seguintes caíam; depois da correção, nenhum;
- e mais: falta de memória sem texto de erro, `w=0` na URI, `Error: Error:`, a mensagem do F9
  cortada, a frase do CLI para um script desfeito.
A nova revisão deu tudo como resolvido, sem defeito novo crítico ou importante. Testes: 2970
passando; integração com MongoDB 6.0, 8.0 e replica set 8.0 verde. **Não rodaram** nesta onda o MySQL,
o MariaDB e a imagem de PostgreSQL do compose (limite de downloads do Docker Hub); a correção do
cancelamento foi conferida neles só por leitura.

Decisões do controlador na etapa 3, com o custo se erradas (as do plano estão no próprio plano):
- o motor tira o `comment` da pessoa das opções e põe o da sessão — custo: nenhum;
- `writeConcernError` na resposta do DDL do motor é erro; num `runCommand` da pessoa, a resposta sai
  como o servidor a deu — custo: nenhum;
- chaves desconhecidas dentro de `writeConcern` e `collation` são recusadas — custo: uma chave nova do
  servidor precisa de uma entrada;
- escrever em `admin`, `config`, `local` e `system.*` é da classe administrativa — custo: dados comuns
  em `admin` não são escritos pelo CLI nem pelo MCP;
- `undefined` num filtro de escrita, no `bulkWrite`, em `arrayFilters` e num `runCommand` que escreve é
  erro; em outros lugares vira `null` — custo: um script que contava com isso falha;
- um statement que falha depois de imprimir abre a visão de texto, com o erro no fim — custo: uma
  janela a mais;
- as sessões de exportação e de metadados do Mongo só leem — custo: nenhum;
- cada pergunta tem um número, e uma resposta atrasada não vale para a seguinte — custo: nenhum;
- a pergunta mostra `banco.coleção` inteiro, até o limite de 255 bytes do servidor; o corte de 200
  caracteres vale só para o resto — custo: um diálogo mais alto;
- o `y` só vale depois de 400 ms sem nenhuma tecla, e 1 s depois do último `y` no app; um clique fora é
  "não" — custo: quem responde rápido repete a tecla;
- no `bulkWrite` a pergunta mostra as contagens e o primeiro item destrutivo; a leitura antecipada
  atrás de uma página cheia saiu; o tempo de um SQL cancelado não conta a pausa da página — custo:
  nenhum;
- qualquer falha de uma operação da transação do script a encerra, mesmo capturada — custo: um script
  que tratava a falha precisa ser reescrito;
- a nota de erro é "parte do que o script escreveu pode ter ficado", e no painel Saída a marca
  "parcial: " vem antes — custo: um aviso a mais;
- um `updateMany`, `deleteMany` ou `$merge` que falha fora de transação, sozinho ou num `bulkWrite`,
  ganha a linha "pode ter alterado alguns documentos", só quando o statement termina em erro — custo:
  uma linha a mais quando nada mudou.

Limites aceitos na etapa 3, sem etapa marcada:
- mais de 100 mil documentos num `insertMany`: um erro num lote posterior que não seja de escrita não
  diz quantos entraram;
- uma aba aberta mantém a política antiga se a marca de produção da conexão for editada;
- uma falha capturada seguida de um cancelamento na TUI não mostra a linha de efeito parcial;
- fechar a aba com uma página pendente deixa o histórico como leitura; a árvore não é recarregada
  quando o statement falha depois do DDL dele;
- o botão Executar espera 1 s depois de um `y` digitado; o instante da tecla é o do processamento;
- a detecção de resposta desatualizada tem limite em agregações de banco e em usuário que só escreve;
- não há cluster com shards no compose; o que é dele foi conferido em contêineres descartáveis;
- `while (true);` numa linha é erro de sintaxe do divisor (documentado);
- `docs/media/mongodb.gif` ainda mostra o app sem escrita;
- fora do Mongo: o editor some com o texto depois de trocar uma linha muito longa (já existia).

Passam para a etapa 4: num servidor standalone, uma escrita que falhou sem deixar nada entra no
histórico do CLI e do MCP com "parcial: " (Task 5); o tempo informado de um resultado cortado inclui o
do cancelamento (Task 5); o guia do MCP ainda não diz que fechar a entrada interrompe o que roda
(Task 12).

## Etapa 4 — transações, explain, agente e autocomplete: concluída

Plano `2026-12-22-mongodb-etapa-4.md` (12 tarefas), com a revisão independente já aplicada. Varredura de
conflitos feita sobre `cd4f515`: os nomes que o plano cita existem, e cinco ambiguidades foram
decididas:
- a sessão desfaz a transação antes de contar o que ficou gravado — custo: um "ficou" falso;
- na Task 2 a sessão de escrita do agente no Mongo ainda falha em qualquer servidor; a Task 7 a libera
  no replica set — custo: nenhum, o app só chega nela na Task 8;
- a Task 4 prova o diálogo do agente com uma sessão SQL; a Task 8, com Mongo — custo: nenhum;
- `Policy::Explain` responde igual dentro e fora da transação — custo: nenhum;
- `cursor.explain()` sempre roda fora da transação, não abre uma nem a encerra (o servidor o recusa
  dentro, erro 263) — custo: o plano não vê o que o script escreveu.

| Task | Estado | Commits |
|---|---|---|
| 1. a transação da TUI na sessão | concluída | `aea740a`, `68cbb57`, `31241ab` |
| 2. o worker e o modo manual | concluída | `a98372a`, `7cbe77a` |
| 3. a transação que o servidor encerra | concluída | `fd5d020`, `5e7025d`, `2c9606a` |
| 4. modo manual na TUI | concluída | `823b01a`, `203d97b`, `63b9d3e` |
| 5. o comando `explain` | concluída | `f18f34d`, `ef2abcf`, `2e7e2a7`, `e54cfdd` |
| 6. o plano na tela | concluída | `b590378`, `2f74df2`, `aa13017` |
| 7. a política do agente | concluída | `cd5d998`, `ec56b3b`, `e559e1c`, `297b27d` |
| 8. o agente numa conexão Mongo | concluída | `b1f9be9`, `9cd9790`, `709f409`, `bba5b18`, `087a9e2`, `6be2b31`, `826faab`, `add64d8`, `c92881e`, `25a4f9b`, `824d892`, `03c35eb`, `68b52df` |
| 9. autocomplete dentro dos argumentos | concluída | `f32a7ab`, `1677d89`, `e435222` |
| 10. os campos no app | concluída | `33bc9fd`, `78d2da8`, `bc362ac`, `49d9c1c` |
| 11. servidor real | concluída | `85a7793`, `6b6100e`, `82ad01f`, `b77d9fc`, `a6b519d` |
| 12. documentação e verificação final | concluída | `d6506d9`, `218ba2e`, `1f74446`, `11b67d6`, `ba0e665`, `99622f6`, `9b28765` |

Revisão da branch inteira: três achados importantes (o diálogo de sair oferecia desfazer um trabalho já
salvo; a pergunta de produção não dizia que a escrita rodava fora da transação; uma transação expirada
não deixava rastro) e os menores, corrigidos em `df62a5e..02c8474` (12 commits), com uma nova revisão
da correção. Em `af9bedf` sozinho, um teste de `tests/net_mongo_tx.rs` falha num servidor real; o commit
seguinte o corrige.

Decisões do controlador na etapa 4 que continuam valendo, com o motivo e o custo se erradas (as do
plano estão no próprio plano; as cinco acima também valem).

Transação da aba:
- a sessão desfaz a transação antes de contar o que ficou gravado, e uma escrita desfeita não conta
  como "ficou" nem como parcial, salvo a que rodou fora — custo: uma linha "ficou" falsa;
- "o statement que a abriu" segue a transação: a que abriu depois de um DDL do próprio statement é
  desfeita pela sessão, porque o trabalho anterior já está salvo — custo: nenhum;
- com trabalho anterior, um `throw` ou uma pergunta recusada deixa a transação aberta, porque nada
  nela falhou e a pessoa decide; a que o próprio statement abriu é desfeita — custo: um script pela
  metade espera o F8;
- cancelar um statement que escreveu nela a encerra, e uma escrita que não casou com nada conta,
  para nunca salvar meio laço sem saber — custo: perde-se o trabalho anterior;
- depois de um commit sem resposta, todo commit seguinte repete "ninguém sabe", porque um
  "confirmado" falso é a pior resposta — custo: nenhum;
- `DrainOnly` só com uma transação aberta (muda a decisão 3 do plano), porque cancelar uma leitura
  fora dela não perde nada — custo: um cancelamento que pega uma transação aberta nesse meio-tempo
  (há testes);
- só "aceita escritas em transação" fica guardado de uma coleção; "capped" e "time-series" são
  perguntados antes de cada escrita, e um `bulkWrite` inteiro vai para um lado só, porque um "capped"
  velho salva o que a pessoa não confirmou — custo: um `listCollections` por escrita nelas;
- a aba ganha uma linha no painel Saída quando uma operação salva o que veio antes, e um F8 sem nada
  aberto não diz "desfeita", porque o único sinal era o indicador sumir — custo: uma linha a mais;
- a pergunta de produção diz que um servidor standalone não tem transações, porque a pessoa conta com
  o F8 — custo: uma linha a mais no diálogo;
- numa aba de produção em modo manual, a pergunta sobre uma escrita diz se ela roda fora da transação,
  se salva o que veio antes e se a coleção é capped, porque ninguém deve dizer sim sem saber que o F8
  não desfaz — custo: um `listCollections` antes da pergunta;
- na mesma aba, uma operação que salvaria o que veio antes sempre pergunta, seja de que classe for
  (muda o spec §7.11), porque o modo manual promete que nada é salvo sem um sim — custo: um "y" a mais
  quando há trabalho pendente;
- se o tipo da coleção não pode ser lido e nada está aberto, a pergunta diz que a escrita roda fora, e
  ela roda fora; com uma transação aberta, a escrita falha — custo: uma escrita recusada;
- um clique que muda de aba limpa a barra de status, em todos os bancos, como uma tecla já fazia —
  custo: uma mensagem some antes de ser lida.

Worker e prazo:
- uma checagem que passa dos 2 s é uma leitura que não mudou nada, e a transação fica como estava —
  custo: se o servidor a encerrou, a próxima operação ou checagem diz;
- um commit espera no máximo 2 s por uma checagem sem resposta e então diz que não foi enviado, com a
  transação aberta e o F8 livre — custo: um segundo F7 num servidor lento;
- um comando de transação enviado depois de um statement novo espera por ele, em todos os bancos,
  porque o F7 dizia "confirmado" com o insert ainda aberto — custo: metadados e troca de database
  enviados atrás de um statement também esperam;
- `Connected.manual_tx` tem um "não se sabe", para nunca chamar um replica set de standalone, e pedir
  o modo manual pergunta de novo — custo: nenhum;
- `StopReading` para de ler e guarda a transação; a chamada do agente espera a sessão confirmar —
  custo: mais um comando do worker.

Explain:
- `aggregate([... $merge]).explain()` executa a escrita, como o mongosh, e a mensagem diz isso, porque
  um `aggregate` preguiçoso mudaria quando todo pipeline que escreve roda — custo: quem queria o plano
  ganha a escrita;
- um nó medido em blocos não tem linhas medidas, e cada estágio de pipeline leva o conteúdo como
  propriedade (muda a decisão 11 do plano) — custo: detalhes mais longos.

Perguntas e agente:
- nada do que a pergunta decide é cortado, menos os dados de um insert comum (e a exceção do
  `bulkWrite`, abaixo); acima de 4.000 caracteres o agente é recusado e a aba é avisada, porque
  qualquer corte esconde um efeito — custo: perguntas longas, e o agente não faz uma operação muito
  longa que precise de aprovação;
- um `bulkWrite` que fica na transação mostra os itens de que a pergunta trata (os que esvaziam
  ou mudam uma coleção inteira) e a primeira inserção, e só conta os outros, porque esses não precisam
  de pergunta e ainda podem ser desfeitos — custo: alguém aprova um lote sem ler os itens comuns;
- a pergunta sobre uma coleção capped diz que os documentos mais antigos saem e o tamanho do que
  entra, porque um insert ali apagou 500 documentos sem a pergunta dizer — custo: uma linha a mais;
- o que o modelo lê é uma lista de escritas com o destino de cada uma, feita por uma função pura a
  partir de um registro da sessão, porque um sim não é um resultado e as frases feitas de sinais
  erraram duas vezes — custo: respostas mais longas em scripts mistos;
- uma escrita de dentro da transação tem o destino dela, mesmo sem resposta; "ninguém sabe" é para as
  de fora ou para um commit sem resposta — custo: nenhum conhecido;
- "não salva" pede uma operação que não fica pela metade e um código de erro sobre o que foi pedido,
  porque o modelo repete o que lê como não salvo — custo: algumas falhas certas ditas como "ninguém
  sabe".

Autocomplete:
- a amostra sai com a sessão da aba aberta, ou quando nenhuma foi precisa ainda e o worker de metadados
  está conectado; não enquanto conecta nem depois de a sessão cair. A sessão só abre na primeira
  execução, e exigi-la esconderia os campos até lá — custo: uma linha em `connection_open`;
- `Ctrl+Space` repete uma amostra que falhou e pode abrir a conexão de metadados; digitar nunca faz uma
  coisa nem outra, em nenhuma aba — custo: uma leitura recusada, ou uma conexão aberta, por tecla
  pedida;
- a resposta sobre uma tabela não envelhece quando as listas são recarregadas, só com um DDL, em todos
  os bancos — custo: uma descrição de logo antes de um recarregar fica até o próximo;
- uma aba SQL deixada com o mouse enquanto a lista esperava não a abre na volta — custo: uma tecla a
  mais;
- os estágios que só o Atlas ou um cluster shardado têm não são oferecidos — custo: quem usa o Atlas
  digita cinco nomes inteiros.

Verificado em servidor real (`DBTUI_IT=1 scripts/it.sh` com `mongo60`, `mongo80` e `mongo80-rs`, na
Task 11, tudo verde: `net_mongo` 36 testes, `net_mongo_tx` 17, `net_mongo_explain` 4, `net_cli` 14,
`net_mcp` 9):
- commit e rollback de uma aba, e um commit com uma página pendente, que salva;
- com o prazo do servidor em 3 s, o fim da transação é avisado sozinho, e o commit seguinte diz que
  ela expirou;
- uma checagem sem resposta não perde nada: o commit diz que não foi enviado e o próximo salva (a
  resposta foi segura por um proxy do teste);
- um standalone não tem modo manual, e a sessão Livre do agente não abre nele;
- o que o modelo lê de cada escrita bate com os documentos antes e depois, dentro e fora da transação;
- o explain com medidas não muda nada (`dbHash` igual antes e depois, com seis escritas recusadas);
- todo estágio e operador oferecido existe no 8.0; a conferência tirou da lista quatro estágios que só
  o Atlas tem e um que só um cluster shardado tem.

Não verificado: um cluster shardado (não há um no compose) e uma checagem que o próprio servidor demora
a responder.

Fica para depois (limites aceitos, sem etapa marcada):
- quem pode escrever e não pode ler perde a transação na primeira checagem;
- numa conexão de produção standalone, o indicador diz `MANUAL` até a primeira conexão;
- um DDL do MySQL que faz o commit implícito enquanto a ação de fechar (ou sair) espera também a
  interrompe, embora o trabalho esteja salvo; a barra diz que não há transação aberta;
- `{0x10: …}` num documento é oferecido como o campo "0x10";
- uma pergunta de muitos megabytes leva segundos para ser montada;
- um `F7` que descobre sozinho que a transação expirou diz isso só na barra de status;
- a conexão que cai com a aba parada e uma transação aberta aparece só na barra de status, em todos os
  bancos;
- um `createIndexes`, `dropIndexes` ou `collMod` recusado num replica set é dito ao modelo como "ninguém
  sabe", porque num cluster shardado ele pode ficar pela metade; medido: num replica set, nada muda.
  Custo: uma conferência a mais do modelo;
- quando o script salva o trabalho da transação e depois falha, com um diálogo de sair respondido, a
  barra mostra só o erro do script, e o que foi salvo aparece só na Saída;
- em produção, com trabalho pendente, uma escrita numa coleção cujo tipo o usuário não pode ler falha
  antes da pergunta e encerra a transação;
- um `:q!` durante um commit sem resposta fecha sem dizer que ninguém sabe se ele valeu;
- o driver (3.10.2, `connection_requester.rs:42`) entra em pânico quando o runtime termina logo depois
  do último cliente: 2 vezes em 400, e 11 em 400 com uma transação aberta (e em 31 dos 400 a transação
  ficou aberta no servidor, até o prazo dele). Nenhuma escrita confirmada se perdeu. Com 0,5 s antes do fim, ou com
  `Client::shutdown()`, nenhum em 400. O app já termina com `shutdown_timeout(500ms)`, e o CLI não
  mostrou nenhum em 750 execuções.

## Etapa 5 — SQL→Mongo: concluída

Spec próprio: `../specs/2026-12-23-sql-para-mongo-design.md`. Plano `2026-12-23-mongodb-etapa-5.md`
(10 tarefas), com a revisão independente e a varredura de conflitos já aplicadas aos dois textos.

| Task | Estado | Commits |
|---|---|---|
| 1. SQL no meio do JavaScript | concluída | `8dc36a4`, `bcf6180` |
| 2. ler o `SELECT` | concluída | `76aea4e`, `b635875`, `5183961` |
| 3. uma coleção | concluída | `96223e0`, `e39125c`, `e7bed84`, `2e2319a` |
| 4. agregados | concluída | `cd4b3d0`, `635fd0a`, `622f2e4`, `f07b1f6` |
| 5. `JOIN` | concluída | `8918bc7`, `03abf82`, `810ae3b`, `d183378` |
| 6. rodar, explicar, avisar | concluída | `5ffc52c`, `451d8a9`, `6f27387` |
| 7. mostrar o JavaScript gerado | concluída | `d463d2d`, `199054a`, `da4c129`, `8dba7b2`, `e425454`, `401e5b1`, `4c5c8b9` |
| 8. autocomplete | concluída | `4a0409a`, `1ea59bb`, `b6b74e8`, `11def39`, `bf0945e`, `cfe5e10`, `047ebf9` |
| 9. servidor real | concluída | `70d1f05`, `605ee5a`, `982f5f6`, `9ff4607`, `08a516b` |
| 10. documentação e verificação final | concluída | `e81fede`, `df6bc0f`, `e89be05`, `b0a8728`, `657518e` |
| Correções da revisão final | concluída | `0a4656a`, `ddd112f`, `f0c4d02`, `249275c`, `d90f819`, `4e273af` |
| Observações menores e merge da main (0.18.0) | concluída | `c71ddeb`, `3228476`, `3903b3a`, `3d3959d`, `78d7a6a`, `e78df7c`, `c7f03b8` (merge), `db78b08`, `3a1ed77`, `57a75c7`, `0ae64fe`, `fee6e99` |

Verificado em servidor real (`DBTUI_IT=1 scripts/it.sh`, com os três do MongoDB, e uma vez com todos os
serviços, PostgreSQL, MySQL, MariaDB e SSH incluídos; tudo verde):
- os mesmos `SELECT`s no SQLite e no MongoDB, escritos à mão e sorteados, com `NULL`, campos ausentes,
  grupos e `JOIN`: as respostas são iguais, fora o que §6 do spec lista; os exemplos do guia mostraram
  que `LOWER`, `UPPER` e `SUBSTRING` aceitam um número ou uma data, e §6 foi corrigido;
- cada função da lista, sobre um valor, um `NULL` e um campo ausente;
- o índice é usado no `WHERE`, no `ORDER BY` com `LIMIT` e no `JOIN`; um `SELECT` lê dentro de uma
  transação;
- cada exemplo do guia roda e responde o que o texto diz (`tests/net_mongo_guide.rs`);
- 20 `SELECT`s com o JavaScript copiado para o `mongosh` 2.8.3 (6.0) e 2.14.4 (8.0): os mesmos
  documentos (conferência feita uma vez, fora do repositório).

Decisões do controlador na etapa 5, com o motivo e o custo se erradas (as do spec estão em §9 dele, e
as do plano, no próprio plano). O número é o da decisão no registro da execução.

Como o trabalho foi dividido:
- (1) a leitura do `SELECT` foi um commit antes da tradução, para ser revisada sozinha — custo: um
  atributo por uma tarefa;
- (2) o lugar do `$sort` é decidido em `translate` desde a primeira coleção, para o `JOIN` não reordenar
  estágios — custo: nenhum;
- (3) as listas de `Dialect::Mongodb` começaram mínimas e ficaram exatas no autocomplete, com um teste
  contra o tradutor — custo: nenhum;
- (4) quem pergunta se um statement é SQL dá sempre a primeira linha inteira, para a resposta não mudar
  com o cursor — custo: nenhum;
- (5) nenhum texto cru chega ao JavaScript: só os construtores de `js` — custo: nenhum;
- (9) a cópia do lexer de antes do SQL guardou os scripts sem SQL até o fim e virou um snapshot — custo:
  o snapshot só vê os textos da lista dele; o resto é a leitura por partes, feita com o lexer atual;
- os testes que comparam com o SQLite têm um arquivo por assunto, pelo limite de 1.000 linhas — custo:
  nenhum.

SQL no meio do JavaScript:
- (6) um `--` seguido de um espaço, ou no fim da linha, onde um statement pode começar, é um comentário,
  porque quem escreve SQL põe `-- nota` acima do `SELECT`; ele termina o statement anterior e não chega ao
  motor — custo: `x = 5\n-- x` não decrementa mais;
- (10) uma linha que começa com três traços ou mais também é, como separador — custo: nenhum, nunca foi
  JavaScript válido;
- (7) um `select` sozinho continua um nome do JavaScript (a primeira decisão, que era o contrário, foi
  retirada), e o erro do motor ganha uma dica — custo: nenhum;
- (8) um template com a etiqueta `select` é lido como SQL — custo: esse JavaScript raro falha;
- (12) `INSERT`, `DELETE` e `EXPLAIN` sozinhos numa linha são nomes do JavaScript — custo: o erro do motor
  em vez da dica de SQL;
- (13) um `//` termina em U+2028 e U+2029, como no JavaScript, porque o que aparece como comentário não
  pode rodar — custo: nenhum.

O que o tradutor aceita:
- (14) `OFFSET n LIMIT m` também, porque o PostgreSQL aceita as duas ordens — custo: nenhum;
- (16) uma parte de um caminho só com dígitos é recusada, porque seria a posição de um array num lugar e
  um campo em outro — custo: um campo chamado "0" pede JavaScript;
- (17) 16 níveis, e não 32, e `+` e `-` numa lista só, pelos 100 níveis do motor e pela pilha — custo: uma
  consulta mais funda é recusada, com uma mensagem;
- (18) uma data é calculada sem a biblioteca de datas, porque `DATE '9999-12-31'` é um "sem fim" comum e
  ela para um dia antes — custo: nenhum;
- (35) `SUBSTR` é outro nome de `SUBSTRING`, porque os três bancos SQL o têm — custo: nenhum;
- (34) `CONCAT` com um `NULL` é `NULL`, como no MySQL e como `||`, para as duas formas terem uma regra só —
  custo: quem vem do PostgreSQL precisa de `COALESCE` (está no guia);
- (36) `LOWER`, `UPPER` e `SUBSTRING` leem um número ou uma data como texto, porque o servidor faz assim e
  recusar pediria uma guarda em toda consulta; §6 do spec e o guia dizem isso — custo: o PostgreSQL recusa
  um número ali (o MySQL e o SQLite não).

Nomes:
- (19) uma coluna com o nome da expressão perde os qualificadores e troca os outros pontos por `_`, porque
  recusar `SUM(p.total)` recusaria consultas de todo dia — custo: o título difere um pouco do texto;
- (22) num `GROUP BY`, um nome é o campo quando as colunas podem ser calculadas dele, e senão é a coluna;
  dois que se excluem são recusados, porque não há esquema para perguntar — custo: uma recusa que `t.x`
  resolve;
- (23) num `ORDER BY`, a expressão de uma coluna é a coluna, em todo nível, como no SQLite — custo: nenhum
  conhecido;
- (24) um nome dentro de uma expressão do `GROUP BY` é um campo, como no PostgreSQL — custo: um texto raro
  ordena por nada;
- (25) com `JOIN`, um nome sozinho é um erro, menos o de uma coluna no `GROUP BY` ou no `ORDER BY`, porque
  adivinhar mudaria os grupos — custo: mais rígido do que sem `JOIN`; a mensagem mostra o que escrever.

O JavaScript gerado:
- (20) `LIKE 'a%z'` testa o fim primeiro, numa condição só dele: de segundos a milissegundos em textos
  longos, e nenhuma falha — custo: um texto gerado mais longo;
- (21) `[\s\S]` em vez da opção `s`, que o `mongosh` tira — custo: um padrão menos legível;
- (26) uma expressão que pode falhar e cita uma coleção anterior vai num `$let`, porque o servidor a
  calcula antes da guarda — custo: essa condição não usa índice, e depende do otimizador do 6.0 e do 8.0
  (há testes);
- (29) uma coleção com o nome de um método do `db` do `mongosh` é escrita com `getCollection`, por uma
  lista fixa (2.8.3 e 2.14.4) — custo: um nome novo falha lá com um erro, nunca com outra resposta;
- o valor de um `WHEN` com mais de 24 níveis de JavaScript é calculado antes, pelo limite do motor — custo:
  um erro nele falha a consulta mesmo quando um ramo anterior vale.

Avisos:
- (15) um nome entre aspas duplas comparado com um campo ganha um aviso quando nada é achado, pelo hábito
  do MySQL; não quando o outro lado é um valor escrito — custo: uma linha a mais quando era mesmo o campo;
- (27) os avisos ficam abaixo da grade na TUI, porque a grade nunca mostra o log e uma grade vazia não diz
  por quê — custo: um elemento a mais no painel;
- (28) com uma linha só de agregados, o aviso aparece só quando uma coluna prova que nada foi achado,
  porque um aviso à toa faz duvidar de um número certo — custo: `COALESCE(MAX(b), 7)` de nada fica sem
  explicação;
- (37) o aviso de um nome entre aspas duplas ou de uma data como texto aparece também com linhas quando a
  comparação não é uma parte ligada por `AND` do `WHERE` (amplia a 15 e a 28), porque ali ela dá um número
  errado com linhas — custo: quem guarda datas como texto vê, num `OR` ou num `CASE`, um aviso com um "se"
  que não vale para ele;
- (40) o `<>` e o `!=` com uma data como texto ou com um nome entre aspas duplas contam como um `NOT … =`, e o
  aviso aparece também com linhas numa parte de um `AND` (corrige a 37), porque linhas encontradas não provam que
  um "diferente" foi lido como a pessoa queria — custo: um aviso debaixo de uma resposta certa quando as datas
  são guardadas como texto.

O database da sessão e o agente:
- (30) o database atual segue o `db` depois de cada statement, como o `mongosh` — custo: uma leitura do
  motor por statement; muda o comportamento de quem atribui `db`;
- (31) o prompt e as respostas do agente dizem o database da sessão dele, e escolher outro na aba também a
  leva, porque um modelo com o `db` errado propõe escritas em outro lugar — custo: algumas linhas;
- (32) um sim vale só para o database que o diálogo disse; se a sessão está em outro, nada roda e a
  pergunta volta, porque o diálogo é a última proteção — custo: uma segunda pergunta em casos raros.

Autocomplete:
- (33) nenhum snippet dentro de um `SELECT` no MongoDB, nem os da pessoa, porque um snippet não tem como
  dizer que serve ali, e a maioria seria recusada — custo: quem tem snippets de SQL não os vê.

Fechamento da etapa:
- (39) as cinco observações menores da última revisão e o resto da B-M1 (um database escolhido logo antes de
  a conexão cair) são corrigidos junto com o merge da main, embora não impedissem a entrega, porque duas delas
  davam um conselho falso e cada uma são poucas linhas — custo: um diff pequeno revisado com o merge, e não
  sozinho;
- (41) a main (0.17.0 e 0.18.0) entra no branch por um commit de merge antes do PR, porque sem isso ele não
  poderia ser mesclado — custo: mais uma verificação completa.

Limites / fica para depois:
- (11) no lexer linha a linha das abas SQL, `${"a\` seguido de uma quebra de linha é colorido de outro
  jeito que no texto inteiro (anterior à etapa);
- `braced_parameter_end` é quadrático com muitos `${` sem fim (20 mil levam 1 s), também nas abas SQL
  (anterior à etapa);
- `ISODate("9999-12-31")` digitado em JavaScript falha, pelo limite da biblioteca de datas (de uma etapa
  anterior); num `SELECT` funciona;
- `ssh_completion_lease_ends_with_its_tab` (`tests/completion_flow.rs`) estourou o tempo uma vez, numa
  execução inteira com a máquina ocupada, e passou 10 de 10 depois;
- o tipo de uma coluna de um `SELECT` cujo primeiro valor vem depois de 100 documentos é "null" no JSON do
  CLI e do MCP;
- (38) `if (1) {} const db = …getSiblingDB('x')` numa linha só cria um `db` que esconde o global: o `SELECT` lê o
  `x`, a sessão diz o nome antigo e o `use` não muda nada (raro, anterior à etapa; a correção mexe em como
  todo script é reescrito — custo: o nome mostrado está errado com esse texto);
- no MySQL, quando a leitura do estado depois de um `USE` falha, a aba parece estar no database padrão até
  o próximo statement;
- a pergunta ao servidor sobre onde a sessão do agente está não tem limite de tempo quando a rede para; o
  F9 a interrompe;
- com linhas, um `ObjectId` escrito como texto e um apelido no `WHERE` continuam sem aviso num `OR` ou num
  `CASE`: a (37) é só das datas e dos nomes entre aspas duplas. O mesmo vale para `campo <> '65a1…'` com um
  `ObjectId` escrito como texto, também numa parte de um `AND`: as linhas incluem o documento que a pessoa
  queria tirar;
- no MySQL e no MariaDB, quando o servidor recusa o `USE` de um database recém-escolhido, um statement que já
  esperava atrás dele roda no database antigo, o que o cabeçalho ainda mostra (raro, anterior a este
  trabalho; `src/db/worker.rs`, `serve`: o statement que espera devia falhar com o erro do `USE`);
- o autocomplete fica em "precisa de login" quando a falha da conexão dele sem senha chega depois que a
  aba já conectou, e nenhum `F5` o tira de lá; recarregar com `Ctrl+Space` conserta (raro, anterior à
  etapa). É isto que o teste `missing_password_prompts_then_runs` (`tests/app_flow.rs`) mostra em cerca de
  1 de cada 75 execuções, e não o limite de tempo dele: um limite maior não ajuda;
- snippets para o MongoDB: aceitar "mongodb" em `dialects` e oferecer num `SELECT` só os da pessoa que o
  citam;
- a pergunta de produção de um SQL rodado numa aba não diz a conexão nem o database;
- no MongoDB, `db.getSiblingDB('loja').c.drop()` do agente mostra o database da sessão no título e
  `loja.c.drop()` como a operação (a operação está certa);
- um commit que o servidor nunca responde faz as chamadas do agente atrás dele esperarem sem limite; o F9
  para cada uma.

## Fork do driver

Não é mais necessário (spec §4.3 e §7.3, decisão 2): o `mongodb` 3.10.x já usa `ring`, e as
raízes do sistema entram por um arquivo de CA. O repositório `brabao/mongo-rust-driver`
não precisa ser criado.
