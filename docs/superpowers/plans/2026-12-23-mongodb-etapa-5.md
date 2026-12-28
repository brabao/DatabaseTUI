# MongoDB etapa 5 (SQL→Mongo) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rodar um `SELECT` numa conexão MongoDB, traduzido para um `aggregate` do shell, na TUI, no CLI, no MCP e no agente, com realce, autocomplete, plano e um comando que mostra o JavaScript gerado.

**Architecture:** Um módulo puro, `src/mongo/sql/`, lê o `SELECT` com o lexer de SQL que já existe, monta uma árvore e escreve o texto de um `aggregate`. O lexer e a divisão de statements do Mongo passam a reconhecer um statement SQL no meio do JavaScript. A sessão traduz e entrega o texto ao motor de sempre, com a mesma barreira.

**Tech Stack:** Rust 2021 (1.94), os crates de hoje.

**Spec:** `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` (inteiro). O spec do MongoDB, `docs/superpowers/specs/2026-12-12-mongodb-design.md`, vale para a barreira (§7.8), o CLI e o MCP (§7.10) e o autocomplete (§7.7). Progresso: `docs/superpowers/plans/2026-12-12-mongodb-progresso.md`.

**Pré-requisito:** etapa 4 concluída.

## Global Constraints

- Todo commit compila e passa, com `CARGO_INCREMENTAL=0`: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`,
  `cargo clippy --all-targets --features demo -- -D warnings`, `cargo test`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`. Na Task 10 também
  `cargo +1.94 check --all-targets --locked`, `scripts/check-tls-deps.sh` e
  `shellcheck install.sh scripts/*.sh tests/fixtures/tls/generate.sh`.
- Nenhuma crate nova; `Cargo.toml` e `Cargo.lock` não mudam. `rust-version` continua `1.94`.
- **Nenhuma resposta errada em silêncio:** o que não é traduzido com o mesmo sentido é recusado, ou
  está em §6 do spec.
- **Um script sem SQL é dividido, colorido, completado e executado exatamente como hoje**, salvo os
  custos aceitos em §4 do spec. Nenhum teste ou snapshot de JavaScript muda.
- **Conexões SQL não mudam.** Nenhum snapshot delas muda.
- O texto gerado passa pela barreira como um script digitado. O tradutor só escreve os estágios
  `$match`, `$replaceWith`, `$lookup`, `$unwind`, `$group`, `$facet`, `$set`, `$sort`, `$skip`, `$limit`
  e `$project`.
- Todo nome, texto e número do SQL chega ao JavaScript por `src/mongo/sql/js.rs` (Task 2), que confere e
  escapa. Um nome da pessoa e um operador do MongoDB são construídos por funções diferentes.
- `src/mongo/sql/` é puro: sem I/O e sem `tokio`. Nenhum texto o faz entrar em pânico ou estourar a
  pilha.
- Todo item público tem doc comment em inglês, frases completas. Texto da TUI por `i18n` (en e
  pt-BR), com o erro dizendo primeiro a parte que não foi aceita. Um arquivo novo tem um assunto e
  menos de 1.000 linhas.
- Documentação pública (README, `docs/en`, `docs/pt-BR`, `CHANGELOG.md`, site) não cita outro cliente
  ou ferramenta de banco ("mongosh" pode); os dois idiomas têm os mesmos títulos.
- Testes que rodam o motor ou a sessão Mongo usam `#[tokio::test(flavor = "multi_thread")]`; falsos
  com host único por teste. Teste da biblioteca que confere texto traduzido compara com `tr`/`trf`.
- Commits em inglês, estilo convencional. Nada em `.superpowers/` vai para o git.

## Review Focus

1. **Um campo ausente ou `null` numa condição negada ou entre dois campos** (`NOT (a > 5)`,
   `a <> b`): a linha não aparece, como em SQL. Task 3 e Task 9 (comparação com o SQLite).
2. **JavaScript na linha logo depois de um `SELECT` sem `;`**: um erro que sugere o `;`, na posição do
   JavaScript, e nada roda; com uma linha em branco entre os dois, cada um roda. Tasks 1 e 2
   (`javascript_after_a_select_says_to_end_it`).
3. **A pessoa abre aspas ou um comentário SQL e ainda não fechou**, com JavaScript abaixo: a tela não
   trava, e ao fechar o realce volta ao de antes. Task 1 (`typing_a_select_relexes_to_the_same_tokens`).
4. **`SELECT` de uma coleção sem documentos, ou que não existe:** a grade mostra as colunas e nenhuma
   linha; `COUNT(*)` mostra 0. Tasks 4 e 6.
5. **Um `_id` comparado com texto:** nenhuma linha, e um aviso que diz `ObjectId('…')`. Tasks 3 e 6.

## Decisões deste plano

As do spec (§9) valem. Estas são só de implementação.

1. **O estado do lexer do Mongo passa a dizer se um statement pode começar aqui** (profundidade de
   `(`, `[` e `{`, se já há código, se houve quebra de linha desde ele e se a linha ficou incompleta) e,
   dentro de um `SELECT`, o estado do lexer de SQL. Motivo: o editor colore linha a linha a partir
   desse estado. Custo: a tecla que abre ou fecha um `(` lê de novo as linhas seguintes; as outras, não.
   Medido na Task 1.
2. **Uma função só decide que um statement é SQL**, usada pelo lexer e pela divisão. Ela olha apenas a
   palavra e o resto da mesma linha. Quem analisa um pedaço do texto lhe dá a linha inteira.
3. **`Dialect::Mongodb`:** uma variante nova, para o SQL destas abas: aspas `"` e `` ` `` para nomes,
   maiúsculas sem aspas, e as listas de palavras e funções do que é traduzido.
   `Language::for_kind(Mongodb)` continua `MongoShell`. Custo: mais um braço nos `match` de dialeto.
4. **A árvore guarda a posição de cada parte**, e todo erro tem uma. `AND`, `OR`, `+` com `-`, `*` e `||`
   em sequência são uma lista plana, não uma árvore funda. A profundidade da árvore vai até 16 níveis,
   verificada na leitura, para o texto gerado caber no limite de 100 do motor (uma comparação ou um
   `CASE` custa uns 4 níveis de JavaScript) e a leitura caber na pilha de um worker.
5. **As colunas conhecidas vão ao resultado antes das linhas** (`Shape` com nomes dados), e nelas um
   campo ausente é `Value::Null`. Sem elas, vale a regra de hoje.
6. **O módulo `parse` nasce antes de quem o usa** (Task 2 antes da 3), com
   `#[cfg_attr(not(test), expect(dead_code))]`, tirado na Task 3. Motivo: revisar a leitura separada da
   tradução.
7. **Tasks 3, 4 e 5 terminam comparando com o SQLite**, com uma amostra das consultas da Task 9, num
   MongoDB 8.0 (`scripts/it.sh mongo80`). Motivo: uma resposta errada custa menos na tarefa que a criou.

## Mapa de arquivos

| Arquivo | O quê | Task |
|---|---|---|
| `src/mongo/{lexer,split,starts}.rs`, `src/mongo/sql/mod.rs`, `src/sql/{mod,lexer}.rs` e os `match` de dialeto | SQL no meio do JavaScript | 1 |
| `src/mongo/sql/{ast,parse,js,error}.rs` | árvore, leitura, escrita segura, erros | 2 |
| `src/mongo/sql/{names,cond,expr,translate}.rs` | uma coleção: condições, expressões, colunas | 3 |
| `src/mongo/sql/group.rs` | agregados, `HAVING`, `DISTINCT` | 4 |
| `src/mongo/sql/join.rs` | `JOIN` | 5 |
| `src/db/mongo/session.rs`, `structure.rs` ou onde está `Shape`, `src/headless/`, `src/mcp/`, `src/i18n.rs` | rodar, explicar, avisos, colunas | 6 |
| `src/app/{keys,exec,mod}.rs` | mostrar o JavaScript gerado | 7 |
| `src/app/completion/`, `src/sql/complete/` | autocomplete | 8 |
| `tests/net_mongo_sql.rs`, `tests/common/` | servidor real e comparação com o SQLite | 9 |
| `docs/`, `README.md`, `CHANGELOG.md`, `site/`, specs, progresso | documentação | 10 |

---

### Task 1: SQL no meio do JavaScript

**Files:** Modify `src/mongo/lexer.rs`, `src/mongo/split.rs`, `src/mongo/starts.rs`, `src/mongo/mod.rs`, `src/sql/mod.rs`, `src/sql/lexer.rs`, os `match` de `Dialect`; Create `src/mongo/sql/mod.rs`.

**Interfaces — Produces:**
```rust
// crate::mongo::sql
pub enum Kind { Script, Select, OtherSql(&'static str) }
/// O que `statement` é; `OtherSql` traz a palavra (`"INSERT"`, …).
pub fn kind(statement: &str) -> Kind;
/// Se a palavra em `at`, no começo de um statement, abre um SELECT. Lê até o fim da linha.
pub(crate) fn opens_select(src: &str, at: usize) -> bool;
// crate::sql::Dialect::Mongodb
```

- [ ] **Step 1: testes da decisão**, em `src/mongo/sql/mod.rs`. `opens_select` verdadeiro: `select 1`, `SELECT\n`, `SELECT * FROM a`, `Select (a) from b`, `SELECT/**/a`, `SELECT 'x'`, `SELECT -1`, `WITH x AS (`, `with "a" as`. Falso: `select`, no fim do texto; `select;`, `select = 1`, `select.x`, `select(x)`, `select => 1`, `select, b`, `select ? a : b`, `selected x`, `with (o) {}`, `with(o)`, `WITH\n(`. `kind`: `INSERT INTO a`, `DELETE FROM a`, `UPDATE a SET b = 1`, `UPDATE "a" SET`, `CREATE TABLE x`, `DROP TABLE x`, `ALTER TABLE x`, `TRUNCATE TABLE x` e `EXPLAIN SELECT 1` são `OtherSql`; `delete a.b`, `update(a)`, `insert = 1` são `Script`; um comentário antes não muda a resposta.
- [ ] **Step 2: testes da divisão**, em `split.rs`:
  - `db.a.find()\nSELECT *\nFROM b\nWHERE c = ';'; db.d.find()` → três statements, com o `SELECT` inteiro no meio;
  - `SELECT *\nFROM a\n\ndb.b.find()` → dois: uma linha em branco termina o `SELECT`, pela mesma regra de `sql::split_statements` (um branco com duas quebras de linha), e não dentro de aspas nem de um comentário;
  - `const s = select\nFROM` não abre SQL; `f(\nselect 1\n)` também não (dentro de parênteses); `a +\nselect b` também não (linha incompleta);
  - `SELECT 'it''s; "' -- ; '\nFROM a; x()` → dois;
  - `` SELECT `a;b` FROM c; `t${1}` `` → dois.
- [ ] **Step 3: propriedade `a_script_without_sql_is_read_as_before`:** guarde o lexer e a divisão de hoje num módulo só de teste, e compare tokens e statements sobre o corpus de testes do lexer do Mongo, os textos de `tests/mongo_flow.rs` que couberem e 20.000 textos gerados de pedaços de JavaScript, sem `select` nem `with` no começo de um statement.
- [ ] **Step 4: propriedade `typing_a_select_relexes_to_the_same_tokens`**, em `src/editor/tokens.rs`: a cada edição (abrir e fechar `'`, `"`, `/*`, `(`, `;`, apagar o `SELECT`) num texto misto, o cache dá os mesmos tokens que ler o texto inteiro. Os testes de propriedade que já existem ali ganham os pedaços SQL.
- [ ] **Step 5: `StatementStarts`** com SQL: a mesma propriedade que já o testa (janela igual ao texto inteiro), com pedaços SQL e com o corte em qualquer byte de um `SELECT` (hoje `window_start` só lê até o corte, e a decisão precisa da linha inteira da primeira palavra). O prefixo de que um começo depende vai até o fim dessa linha.
- [ ] **Step 6: implemente.** Dentro de um `SELECT`, os tokens vêm do lexer de SQL com `Dialect::Mongodb`, por uma entrada nova que **para** no primeiro `;` ou linha em branco (`sql::tokenize_from` lê até o fim, e chamá-la a cada `SELECT` seria quadrático); ali o lexer volta ao JavaScript, no começo de um statement. `classify` de um `Select` é `StatementKind::Select`. `Dialect::Mongodb` ganha listas mínimas de palavras e funções, e os testes que percorrem todos os dialetos exigindo, por exemplo, `INSERT INTO`, dizem que ele tem o seu (Task 8).
- [ ] **Step 7: medição.** `tests/editor_bench.rs` é `#[ignore]` e só mede SQL: acrescente casos de `Language::MongoShell` com 10.000 linhas de JavaScript, de `SELECT`s e de texto misto, cada um com uma tecla comum e com a que abre um `(` na primeira linha, no limite dos casos de hoje. `cargo test --release --test editor_bench -- --ignored --nocapture`; números no relatório. Gate. Commit `feat(mongo): SELECT statements among the script's`.

### Task 2: ler o `SELECT`

**Files:** Create `src/mongo/sql/{ast,parse,js,error}.rs`; Modify `src/mongo/sql/mod.rs`, `src/i18n.rs`.

**Interfaces — Consumes:** `Dialect::Mongodb`. **Produces:**
```rust
pub struct SqlError { pub what: SqlErrorKind, pub at: usize } // `message()` por i18n; `at` em bytes do statement
pub(crate) fn parse(statement: &str) -> Result<Select, SqlError>;
pub(crate) struct Select { pub(crate) distinct: bool, pub(crate) items: Vec<Item>,
    pub(crate) from: Source, pub(crate) joins: Vec<Join>, pub(crate) filter: Option<Cond>,
    pub(crate) group: Vec<Expr>, pub(crate) having: Option<Cond>, pub(crate) order: Vec<Order>,
    pub(crate) limit: Option<u64>, pub(crate) offset: Option<u64> }
/// Uma parte de um caminho, um apelido ou um qualificador, já conferida (spec §5.1).
pub(crate) struct Name(String);
impl Name { pub(crate) fn new(text: &str, at: usize) -> Result<Name, SqlError>; }

// js.rs: o único lugar que escreve texto da pessoa
pub(crate) enum Key { Op(&'static str), Path(Vec<Name>), Internal(&'static str, usize) }
pub(crate) enum Js { Null, Bool(bool), Int(i64), Double(f64), Str(String), Regex { source: String, ignore_case: bool },
    Field(Vec<Name>), Var(&'static str, Vec<Name>), Call(&'static str, Vec<Js>), Object(Vec<(Key, Js)>), Array(Vec<Js>) }
impl Display for Js;                            // de várias linhas, uma por estágio
pub(crate) fn collection(name: &str) -> String; // db.nome ou db.getCollection("…")
```
`Cond` e `Expr` são tipos separados: uma condição não é um valor (spec §5.3). Nenhuma variante de `Js` leva
um texto cru. O nome de uma coleção não é um `Name`: pode ter pontos, também entre aspas.

- [ ] **Step 1: testes de leitura**, uma tabela texto → `Debug` da árvore: a consulta da §1 do spec; caminhos (`a.b.c`, `"a b".c`, `` `order` ``); palavras não reservadas como nome (`date`, `key`, `name`, `count` sem parênteses); precedência (`a OR b AND NOT c`, `1 + 2 * 3`, `-a`, `a || b`); `BETWEEN 1 AND 2 AND b`; `NOT IN`, `NOT LIKE`, `IS NOT NULL`; `!=` e `<>`; `LIMIT 5, 10`; `COUNT(DISTINCT a)`; `CASE` com e sem operando; `CAST(a AS INT)`; `DATE '2026-01-01'`; comentários em todo lugar; `INTERVAL '7 days'` e `INTERVAL 7 DAY`; `EXTRACT(YEAR FROM a)`; `NULLS FIRST` crescente e `NULLS LAST` decrescente; números `1`, `1.5`, `.5`, `1e3`, `010` (10); `a || b || …` com 5.000 partes é uma lista.
- [ ] **Step 2: testes de erro**, texto → tipo e posição: `WITH`, `UNION`, subquery no `FROM`, no `IN`, no `JOIN`; `RIGHT`/`FULL`/`CROSS JOIN`, `,` no `FROM`, `NATURAL`, `USING`; `OVER (`; `SELECT 1` sem `FROM`; `a[0]`; `a = NULL`, `a IN (1, NULL)` sob `NOT IN`; `SELECT a > 5`; `WHERE ativo`, `a IS TRUE`, `a::date`, `SELECT DISTINCT *`, `SUM(DISTINCT a)`, `LIKE b`, `ESCAPE`, `CAST(a AS BOOLEAN)`, `DECIMAL(10,2)`; os números `5n`, `0x1F`, `1_000`, `1..a` e 99999999999999999999; `DATE '2026-13-01'`, `ObjectId('x')`; os nomes `"$expr"`, `"$comment"`, `"$ROOT"`, `"a.b"`, `""`, no `SELECT`, `WHERE`, `GROUP BY`, `ORDER BY` e `ON`; `NULLS LAST` crescente; `FETCH FIRST`; `FOR UPDATE`; texto sem fim; `:x` e `?`; fim inesperado; `javascript_after_a_select_says_to_end_it` (`SELECT * FROM a\ndb.b.find()`, `SELECT * FROM a\nids` e `… LIMIT 5\nconst x = 1` → "termine o SELECT com `;`", na posição de `db`, `ids` e `const`: um apelido sem `AS` fica na mesma linha, e um token inesperado numa linha que não começa com uma palavra do SQL aponta para o começo dela). Cada mensagem cita a parte como a pessoa a escreveu e, quando há, o que usar no lugar.
- [ ] **Step 3: testes de `js.rs`:** aspas, `\`, quebras de linha, `\0`, U+2028, emoji, em textos, chaves e regex (`/` incluído); chaves `a-b`, `__proto__`, `10`; `-(-5)`; `collection`: `app.logs`, `find`, `a b`, `getCollection`, `then`, `toString`, `valueOf` e um nome com U+00A0 usam `getCollection`; só um nome ASCII simples que não é método de database nem um dos que o prelúdio trata fica como `db.nome`. Propriedade, no motor: um texto, uma chave e uma regex escritos voltam a ser os mesmos, para 5.000 textos cada.
- [ ] **Step 4: propriedade `no_text_breaks_the_parser`:** 50.000 textos gerados de pedaços de SQL, cortes de consultas válidas em cada byte, 10.000 `(` seguidos e 10.000 `NOT`: sem pânico (nem ao soltar a árvore), em menos de 2 s, erro com `at` dentro do texto e numa fronteira de caractere.
- [ ] **Step 5: implemente.** Descida recursiva sobre os tokens de SQL, limite de profundidade (decisão 4). Gate. Commit `feat(mongo): parse the SELECT of a MongoDB tab`.

### Task 3: uma coleção

**Files:** Create `src/mongo/sql/{names,cond,expr,translate}.rs`.

**Interfaces — Consumes:** Task 2. **Produces:**
```rust
pub struct Translation { pub js: String, pub columns: Option<Vec<String>>, pub notes: Vec<Note> }
pub enum Note { TextForObjectId { field: String }, TextForDate { field: String }, AliasInWhere { alias: String } } // `message()` por i18n
// `Translation::single_row: bool`: um agregado sem GROUP BY (spec §5.4, avisos)
pub fn translate(statement: &str) -> Result<Translation, SqlError>;
// cond.rs: `truth` = é verdadeira, `!truth` = é falsa (spec §5.3)
pub(crate) fn filter(c: &Cond, truth: bool, names: &Names) -> Result<Js, SqlError>;  // documento de consulta
pub(crate) fn boolean(c: &Cond, truth: bool, names: &Names) -> Result<Js, SqlError>; // expressão: CASE e ON
```
`translate.rs` decide a ordem dos estágios (spec §5.2), com lugar para o `$sort` antes do `$replaceWith`.
Agregados e `JOIN` ainda são um erro "ainda não" só dentro da branch, trocado nas Tasks 4 e 5.

- [ ] **Step 1: testes de condição:** a tabela inteira de §5.3, nas duas formas; `NOT (a > 1 AND b IS NULL)`; `5 < a` vira `a > 5`; `LIKE` com `%`, `_`, `\%` e os caracteres especiais de regex; `ILIKE`; `a = b`, `a < b + 1`, `LOWER(a) = 'x'` em `$expr`, com a guarda dos dois lados, nas duas formas; a guarda é `{$gt: [valor, null]}` no valor de cada lado (`COALESCE(a, 0) > 1` traz o ausente quando deve); `5 NOT BETWEEN a AND 3` com `a` nulo é verdadeiro; `3 IN (a, b)` com `a` nulo e `b` 3 é verdadeiro; `LIKE 'x'` não aceita `"x\n"`; `NOT LIKE` aceita um número; `a = 1 AND b < c`: a primeira parte fora do `$expr`; a mesma chave duas vezes (`a > 1 AND a < 5 AND a <> 3`) vira `$and`, nunca um objeto com a chave repetida.
- [ ] **Step 2: testes de expressão:** cada função de §5.4, com a guarda de `NULL` nas que dariam texto vazio ou erro (`LOWER`, `UPPER`, `SUBSTRING`, `LENGTH`); as que têm o sentido corrigido em §5.4 (`CAST … AS DATE`, `DATE`, `DATE_TRUNC('week', …)`, `TRIM`); `data ± INTERVAL`, e o erro de `NOW() - 7`; `CASE WHEN a > 5` confere o tipo e `CASE WHEN a LIKE` num número não falha; `SUBSTRING` começa em 1; `ROUND(a)` e `ROUND(a, 2)`; `CAST` para `INT`, `BIGINT`, `DOUBLE`, `DECIMAL`, `TEXT`, `DATE`, `TIMESTAMP`; `DATE_TRUNC('month', a)`; um texto com `$` em `$literal` numa expressão, e sem ele num documento de consulta; 9007199254740993 vira `NumberLong("…")`; função desconhecida: erro com a lista.
- [ ] **Step 3: testes do pipeline inteiro**, com snapshot do texto: `SELECT *`; `SELECT a, b.c AS d`; `SELECT *, a + 1 AS b` (com `$ifNull`, e troca um `b` do documento); `SELECT p.* FROM x p`; colunas repetidas (erro que sugere `AS`); `_id` só quando pedido; constante como coluna (`1`, `0`, `TRUE`, em `$literal`); `ORDER BY` por campo fora da lista (o `$sort` vem antes do `$project`), por apelido, por posição, por expressão (o embrulho de §5.2, sem tocar num campo `k0` da pessoa); chave repetida; um nome que é apelido e campo; `LIMIT 0`; `OFFSET` sem `LIMIT`; duas chaves com nome de número (erro); nome com `.` ou `$` (erro). `columns` na ordem do `SELECT`, `None` com `*`.
- [ ] **Step 4: avisos.** `TextForObjectId`: `_id = '64b7…'` (24 hexadecimais), `cliente_id IN ('64b7…')`, dos dois lados; não para 23 dígitos nem para um campo `codigo`. `TextForDate`: `criado_em >= '2026-01-01'`, com e sem hora; não para `'2026'`. `AliasInWhere`. Cada um uma vez por consulta.
- [ ] **Step 5: propriedade `what_is_generated_is_a_read`:** para consultas geradas válidas, o motor aceita o texto, a barreira o classifica como `Read`, e o pipeline só tem estágios da lista das Global Constraints; a consulta mais funda que a leitura aceita roda no motor.
- [ ] **Step 6: implemente.** Compare com o SQLite (decisão 7; o começo de `tests/net_mongo_sql.rs`). Gate. Commit `feat(mongo): translate a SELECT over one collection`.

### Task 4: agregados

**Files:** Create `src/mongo/sql/group.rs`; Modify `translate.rs`.

- [ ] **Step 1: testes**, com snapshot: `COUNT(*)`, `COUNT(a)` (não conta `null` nem ausente), `COUNT(DISTINCT a)`, `SUM`, `AVG`, `MIN`, `MAX`, e um agregado dentro de uma expressão (`SUM(a) / COUNT(*)`); `GROUP BY` por campo, por dois campos, por expressão (`YEAR(a)`), por apelido e por posição; `HAVING` com um agregado que não está na lista; `ORDER BY COUNT(*) DESC`; o mesmo agregado três vezes é calculado uma; `SELECT DISTINCT a, b … ORDER BY b`; `COUNT(*)` com `GROUP BY` e `DISTINCT`; duas chaves, e um `DISTINCT` de duas colunas, com todas as combinações de `null` e ausente (cada chave em `$ifNull`); `GROUP BY` por um nome que é apelido e campo (o campo).
- [ ] **Step 2: testes sem `GROUP BY`:** `$match`, `$group`, e só então o `$facet` de §5.5; a linha padrão (`COUNT` 0, `SUM` 0, `AVG`, `MIN` e `MAX` `null`); `HAVING` sem `GROUP BY` pode tirar a linha; `ORDER BY` e `LIMIT` não a perdem.
- [ ] **Step 3: erros:** coluna fora do `GROUP BY` (cita a coluna), agregado no `WHERE` (sugere `HAVING`), agregado dentro de agregado, `SELECT *` com `GROUP BY`, `DISTINCT` com `ORDER BY` fora da lista, `SUM(DISTINCT a)`.
- [ ] **Step 4: implemente.** Os nomes internos (`_id`, `a0`, `a1`…) nunca aparecem na resposta nem colidem com um campo da pessoa. Compare com o SQLite. Gate. Commit `feat(mongo): aggregates, GROUP BY, HAVING and DISTINCT`.

### Task 5: `JOIN`

**Files:** Create `src/mongo/sql/join.rs`; Modify `names.rs`, `translate.rs`.

- [ ] **Step 1: testes**, com snapshot: a consulta da §1 do spec inteira; `INNER` e `LEFT`; dois `JOIN`, o segundo ligado ao primeiro; a igualdade escrita nos dois sentidos; `ON` com mais uma condição só da coleção nova (vai no `pipeline`), com uma que cita a primeira e uma segunda igualdade (vão com `let` e `$expr`), no `INNER` e no `LEFT`; `WHERE` dividido: a parte só da primeira coleção antes do `$replaceWith`, sem o apelido no caminho, e o resto depois; num `LEFT`, `WHERE c.x IS NULL` fica depois do `$unwind`; `SELECT *`, `SELECT p.*, c.nome` (`c.nome` é `null` na linha sem par, mesmo quando `p` tem `nome`); `ORDER BY p.data DESC LIMIT 20` põe o `$sort` antes do `$replaceWith`, e um por `c.nome`, depois; a mesma coleção duas vezes com apelidos diferentes; `pipeline` com `{$ne: null}` no campo de lá, sempre.
- [ ] **Step 2: erros:** campo sem qualificador; apelido repetido ou desconhecido; `P.total` quando o apelido é `p` (mostra o apelido); `ON` sem igualdade entre as duas; dois `x.*`.
- [ ] **Step 3: implemente.** Compare com o SQLite. Gate. Commit `feat(mongo): JOIN`.

### Task 6: rodar, explicar, avisar

**Files:** Modify `src/db/mongo/session.rs`, `src/db/mongo/convert.rs` (onde estiver `Shape`), `src/headless/{run,script}.rs` se preciso, `src/mcp/`, `src/cli/`, `src/i18n.rs`; Test `src/db/mongo/session/`, `tests/{mongo_flow,cli_flow,mcp_flow,ai_flow}.rs`.

**Interfaces — Consumes:** `kind`, `translate`.

- [ ] **Step 1: testes da sessão** (servidor falso): um `SELECT` manda um `aggregate` com o pipeline esperado; `const x = 1; SELECT …; x` mantém `x`; as colunas chegam na ordem do `SELECT` com zero linhas e quando o primeiro documento não tem a primeira delas; `SELECT *` vazio mostra `_id`, como hoje; um campo ausente numa coluna pedida é `Null`; os avisos vão no log só com zero linhas ou com `single_row`, depois das linhas; `INSERT INTO a …` é um erro que cita `insertOne`, e assim para cada `OtherSql`; um erro de tradução tem a posição e nada vai ao servidor; uma sessão somente leitura roda o `SELECT`; dentro de uma transação aberta ele lê nela; `use x` antes de um `SELECT` vale.
- [ ] **Step 2: testes do explain:** `Ctrl+E` e `Alt+E` num `SELECT` dão o plano do `aggregate`; com `INSERT INTO`, o mesmo erro do Step 1.
- [ ] **Step 3: testes do app:** o cursor vai à posição do erro num arquivo misto; o histórico guarda o SQL; copiar e exportar o que está na grade funcionam ("exportar todas as linhas" continua recusado, como em todo o Mongo); `F5` roda só o `SELECT` sob o cursor.
- [ ] **Step 4: CLI, MCP e agente:** `databasetui query -c m 'SELECT …'` em JSON, tabela e CSV, com as colunas na ordem; um script misto; o aviso no `log`; a descrição da ferramenta do MCP e a ajuda do CLI ganham uma frase ("A `SELECT` is translated"); `run_query` do agente roda um `SELECT` sem perguntar nada. O prompt do agente não muda.
- [ ] **Step 5: implemente.** Um erro do motor sobre o texto gerado é um defeito nosso: a mensagem diz que o `SELECT` não pôde ser rodado, com o erro original, e sem posição. Gate. Commit `feat(mongo): run and explain a SELECT`.

### Task 7: mostrar o JavaScript gerado

**Files:** Modify `src/app/{keys,mod,exec}.rs`, `src/ui/modal.rs` se preciso, `src/i18n.rs`; Test `tests/mongo_flow.rs`.

- [ ] **Step 1: testes:** a paleta tem "Show generated JavaScript" / "Mostrar o JavaScript gerado" só em abas MongoDB, no molde das outras ações que dependem da conexão; abre uma aba nova na mesma conexão e no mesmo database, com o SQL como comentário na frente e o `aggregate` abaixo, sem rodar nem marcar como executado; rodar essa aba dá o mesmo resultado; fora de um `SELECT`, a barra de status diz que o statement já é JavaScript; num `SELECT` com erro, a mesma mensagem e posição de rodá-lo; o SQL vai em `//` por linha, e U+2028, U+2029 e `\r`, que terminam um comentário em JavaScript, não deixam nada dele virar código. Snapshot 80x24 da aba.
- [ ] **Step 2: implemente**, sem tecla padrão (as teclas livres são poucas, e a paleta a encontra); a ação pode ser ligada a uma no `config.toml`, como as outras. `docs_shortcuts` passa. Gate. Commit `feat(tui): show the JavaScript of a SELECT`.

### Task 8: autocomplete

**Files:** Modify `src/app/completion/{keys,meta}.rs`, `src/sql/complete/{dialect,candidates}.rs`, `src/metadata.rs`; Test `tests/completion_fields.rs`, `src/sql/complete/`.

**Interfaces — Consumes:** `Dialect::Mongodb`, `mongo::sql::opens_select`, `Catalog::fields`, `ensure_fields` (etapa 4).

- [ ] **Step 1: testes puros:** as palavras e as funções de `Dialect::Mongodb` são exatamente as que o tradutor aceita (um teste percorre a lista e traduz uma consulta com cada função); um campo `endereco.cidade` é inserido sem aspas, com aspas só na parte que precisa; `itens[].sku` é oferecido como `itens.sku`.
- [ ] **Step 2: testes do app:** depois de `FROM` e `JOIN`, as coleções; em `WHERE`, `SELECT`, `ON p.` os campos da coleção certa, com a amostra pedida uma vez e só para uma coleção da lista; duas coleções no `JOIN`, duas amostras; a falha e `Ctrl+Espaço` como na etapa 4; num statement JavaScript do mesmo texto, tudo como antes; uma aba SQL não muda; nenhuma sugestão de `JOIN` por chave estrangeira nem de snippets SQL que o tradutor recusaria.
- [ ] **Step 3: implemente.** `analyze_at` escolhe a análise pelo statement do cursor: a decisão lê até o fim da linha, e a análise, até o fim do statement. O que o caminho de SQL faz de outro jeito no Mongo, cada um com um teste: as colunas vêm de `Catalog::fields`, não de `columns`; `FROM app.logs` é uma coleção, e não o schema `app` (`named_schemas` não carrega o database `app`); `p.endereco.` são os campos dentro de `endereco`; `resolve_table` diferencia maiúsculas. Gate. Commit `feat(tui): completion inside a SELECT on MongoDB`.

### Task 9: servidor real

**Files:** Create `tests/net_mongo_sql.rs`; Modify `tests/common/`.

- [ ] **Step 1: `the_same_answers_as_sqlite`**, em 6.0 e 8.0: três coleções e as mesmas linhas num SQLite em memória (números, textos, datas como texto ISO, `NULL`; no Mongo, metade dos `NULL` é um campo ausente; no SQLite, `PRAGMA case_sensitive_like = ON`). Pelo menos 80 consultas escritas à mão, que cobrem cada linha de §5.3, cada função que os dois têm, agregados, `JOIN` com chaves nulas, `LEFT JOIN` sem par, `HAVING`, `DISTINCT`, `ORDER BY` com desempate, `LIMIT` e `OFFSET`; e 2.000 condições geradas (`AND`, `OR`, `NOT`, comparações, `IN`, `BETWEEN`, `IS NULL`, `LIKE`) com semente fixa, impressa na falha. Compara as linhas, na ordem quando há `ORDER BY`, como conjunto quando não há. Diferenças só as de §6, cada uma com o seu teste.
- [ ] **Step 2:** `a_select_uses_the_index` (o `WHERE` da primeira coleção com e sem `JOIN`; o `$lookup`), `a_select_reads_inside_a_transaction` (também `COUNT(*)`, em `mongo80-rs`), `counts_of_nothing_are_zero` (coleção vazia e inexistente), `every_function_of_the_list_runs` (com valor, `null` e campo ausente), `text_that_looks_like_code_stays_text` (aspas, `$campo`, `__proto__`, U+2028 no banco e de volta).
- [ ] **Step 3:** `DBTUI_IT=1 scripts/it.sh --down mongo60 mongo80 mongo80-rs` sai com 0. Um defeito achado no tradutor é corrigido em commit próprio, com o teste puro que o mostra. Commit `test(mongo): the same SELECT on SQLite and MongoDB`.

### Task 10: documentação e verificação final

- [ ] **Step 1:** um guia novo, `docs/{en,pt-BR}/guides/mongodb-sql.md`: o que funciona, uma consulta comentada com o JavaScript dela, as diferenças de §6 com exemplos, o `;` entre SQL e JavaScript, `ObjectId('…')` e `DATE '…'`, índices e `JOIN`, o que é recusado. Apontado de `guides/mongodb.md`, `reference/limitations.md`, `guides/{autocomplete-snippets,explain,cli,mcp}.md`, `overview.md`, dos README, do `CHANGELOG.md` e do site (menu e textos). Cada exemplo de SQL do guia está também num teste do tradutor.
- [ ] **Step 2:** `docs/ARCHITECTURE.md` (`mongo::sql`, o lexer misto, `Dialect::Mongodb`); o spec do MongoDB (§5 e §8 apontam para o spec novo, §13); o progresso.
- [ ] **Step 3:** gate completo, `cargo test --test docs_links`, `npm run check` e `npm run build` no site. Commit `docs(mongo): SELECT on MongoDB`.

## Deixado para depois

`WITH` e subqueries, `UNION`, `UNNEST` de arrays, escrita em SQL, formatador e parâmetros em SQL no Mongo, `USING`, `RIGHT JOIN`.

## Revisão independente do plano

A primeira versão deu "não está pronto": 5 críticos, 16 importantes e uma dúzia de menores, com as
traduções rodadas à mão em MongoDB 6.0 e 8.0 e comparadas com o SQLite. Os aceitos estão no texto acima e
no spec:

- **Críticos:** um nome com aspas virava operador (`"$expr"` trazia a coleção inteira); duas chaves de
  `GROUP BY` separavam `null` de ausente; `p.*, c.nome` mostrava o nome da coleção errada numa linha sem
  par; um número ia cru para o JavaScript (`010` era 8); funções com outro sentido (`CAST … AS DATE`,
  semana, `TRIM`, data menos número).
- **Importantes:** a linha em branco, que termina um statement nas abas SQL; o apelido que engolia o
  JavaScript da linha seguinte; tipos no `CASE`; a guarda exata de `null`; o fim do `LIKE`; `$literal` fora
  de lugar; `ORDER BY` que apagava um campo; o `$sort` antes do `$replaceWith` (5 ms em vez de 5,5 s); o
  apelido com outra caixa; o que faltava recusar ou explicar no primeiro dia (`INTERVAL`, `EXTRACT`,
  `WHERE ativo`, data comparada com texto); a medição que não rodava; a leitura quadrática; o `dead_code`
  entre duas tarefas; a profundidade; o que o autocomplete de SQL faz de outro jeito.
- **O que resistiu:** 3.000 condições aleatórias de §5.3 iguais ao SQLite nas duas versões, os `JOIN` com
  chaves nulas, os índices, e nenhum caminho até uma escrita.
- **Não aceito:** arredondar como o MySQL (os bancos SQL diferem entre si; está em §6) e cortar `ILIKE`,
  `CEIL`, `FLOOR` e `HOUR` (custam uma linha cada).
