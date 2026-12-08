# Parâmetros na query — Design

Data: 2026-12-08
Status: aprovado (o usuário aprovou as decisões na conversa e delegou o resto).

## 1. Intenção

O usuário copia queries do código TypeScript para o editor. Elas vêm com interpolações
(`${userId}`) e, em outras bibliotecas, com marcadores como `$1`, `:id` ou `?`. Hoje é
preciso editar a query antes de rodar. Como no DataGrip, ao executar o app deve abrir um
diálogo pedindo o valor de cada parâmetro e rodar a query com os valores no lugar, **sem
mudar o texto do editor**.

## 2. Objetivos, não objetivos e anti-objetivos

**Objetivos**

1. Reconhecer cinco formatos, fora de strings e comentários:

   | Formato | Origem | Regra |
   |---|---|---|
   | `${expr}` | template string TS/JS, Prisma | todos os bancos; também dentro de strings `'…'` |
   | `#{nome}` | MyBatis | todos, menos MySQL/MariaDB (`#` é comentário lá) |
   | `:nome`, `:...nome` | TypeORM, Knex, JDBC | todos; não depois de identificador, `)`, `]`, aspas ou `:` (`::int`, `arr[a:b]`) |
   | `$1`, `$2` | node-postgres, postgres.js | todos |
   | `?` | mysql2, Knex, JDBC | todos, menos PostgreSQL (operadores JSONB) |

2. Ao executar (`F5`, EXPLAIN e EXPLAIN ANALYZE), se a execução tem parâmetros, abre o
   diálogo **Parâmetros** antes de qualquer outra confirmação. `Enter` executa, `Tab` /
   `Shift+Tab` / `↑` / `↓` trocam de campo, `Esc` cancela.
3. **Substituição literal**: o texto digitado entra exatamente como está (`'pago'` com
   aspas para string, `criado_em` para coluna, `1,2,3` para uma lista).
4. Mesmo parâmetro (mesmo texto normalizado: `${ id }` = `${id}`) aparece uma vez e vale
   para todas as ocorrências da execução, inclusive em vários statements. Cada `?` é um
   campo próprio, numerado na ordem da execução (`?1`, `?2`…).
5. O diálogo pré-preenche o último valor de cada parâmetro (memória da sessão do app, não
   gravada em disco: valores podem ser sensíveis).
6. Configuração em `[parameters]` no `config.toml`: `formats` (todos os bancos) e listas
   por banco (`postgres`, `mysql`, `mariadb`, `sqlite`) que substituem `formats` naquele
   banco. Lista vazia desliga o recurso.
7. Os parâmetros ficam destacados no editor (cor de destaque do tema).
8. A posição de um erro do banco (linha:coluna na barra de status) aponta para o texto do
   editor, não para o texto substituído.

**Não objetivos**

- Tipar valores ou usar bind de driver (decisão do usuário: texto literal, como DataGrip).
- `@nome` (variável real do MySQL), `?` no PostgreSQL e `#{}` no MySQL/MariaDB: a
  configuração não consegue ligá-los, porque mudariam o significado de SQL válido.
- Gravar os valores entre execuções do app.
- O agente de IA: o SQL dele não passa por esse fluxo.

**Anti-objetivos**

- Mudar o texto do editor.
- Pedir parâmetro para SQL válido sem parâmetros (`x::int`, `a[1:2]`, `@v := 1`,
  `data ? 'k'` no PostgreSQL, `$tag$ … $tag$`, `$1` dentro de corpo de função).
- Pedir os valores duas vezes numa mesma execução (por exemplo depois da confirmação de
  produção).

## 3. Abordagens consideradas

1. **Texto literal (escolhida pelo usuário).** Funciona para valores e para pedaços de
   SQL (colunas, `IN (…)`, `ORDER BY`), em todos os bancos, sem mexer nos drivers.
2. **Bind do driver.** Aspas automáticas, mas quebra em qualquer trecho que não seja um
   valor e exige mudança nos quatro drivers.

## 4. Como funciona

- **Lexer** (`src/sql/lexer.rs`): novo `TokenKind::Parameter` para os cinco formatos,
  com as regras de dialeto acima. `${…}` e `#{…}` só viram token quando a `}` que fecha
  está na mesma linha (chaves aninhadas e strings JS contam), para o lexer continuar
  linha a linha; um `;` ou aspas dentro da interpolação não quebram mais o statement.
- **`src/sql/params.rs`**: `find` lista as ocorrências de um statement (tokens
  `Parameter` dos formatos ligados e `${…}` dentro de tokens `String`); `substitute`
  monta o SQL com os valores e guarda os trechos trocados para mapear uma posição do SQL
  executado de volta ao texto original.
- **Execução** (`App::run_active`): depois de achar os statements, procura parâmetros;
  sem consentimento com valores para exatamente esses statements, abre
  `Modal::Params` e para. O envio chama `run_active` de novo com
  `RunConsent::params`. A confirmação de produção, a de ANALYZE e a de transação
  carregam os valores adiante. Daí em diante tudo (classificação, confirmações, worker,
  histórico) usa o SQL substituído; o `PendingStatement` guarda o original para a
  posição do erro.
- **Histórico**: registra o SQL que rodou (substituído). "Ir para o erro" no Output não
  acha esse texto no editor e diz que o statement não está mais lá (limitação aceita).

## 5. Decisões do Claude (delegadas)

- Cor: a de destaque (`accent`) do tema, sem chave nova de tema.
- `?` numerado em toda a execução, não por statement.
- Valor vazio é permitido (o texto some), como no DataGrip.
- Diálogo com no máximo 10 campos visíveis, rolando com o foco.
- Linha de ajuda no diálogo lembrando que o valor entra como texto (strings com aspas).
