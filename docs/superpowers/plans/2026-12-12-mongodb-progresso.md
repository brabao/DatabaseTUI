# MongoDB — progresso da execução

Registro do andamento das etapas do spec `docs/superpowers/specs/2026-12-12-mongodb-design.md`,
para quem continua o trabalho (uma sessão nova ou um contribuidor). Cada etapa é executada
com `superpowers:subagent-driven-development`: um implementador e uma revisão por tarefa, e
uma revisão da branch inteira no fim da etapa. Branch: `claude/gallant-goldberg-9rz6zm`.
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

## Etapa 2a — conectar e consultar: em andamento

Plano `2026-12-12-mongodb-etapa-2a.md` (20 tarefas; revisado por um revisor independente
antes da execução, commit `ae6856a`).

| Task | Estado | Commits |
|---|---|---|
| 1. lexer de JavaScript | concluída, revisão limpa | `7de29b2`, `05c296e` |
| 2. statements e comandos do shell | concluída, revisão limpa | `e3bec5b` |
| 3. `DriverKind::Mongodb`, `[connection.mongo]`, `Language::MongoShell` | concluída, revisão limpa | `b9f2e41`, `758fb5c` |
| 4. URI do MongoDB | concluída, revisão limpa | `e8c0cb7` |
| 5–20 | pendentes | — |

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

Avisos para as próximas tasks:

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

## Fork do driver

Não é mais necessário (spec §4.3 e §7.3, decisão 2): o `mongodb` 3.10.x já usa `ring`, e as
raízes do sistema entram por um arquivo de CA. O repositório `brabao/mongo-rust-driver`
não precisa ser criado.
