# M7 — EXPLAIN e formatação — Design

Data: 2026-12-03
Status: implementado (M7 concluído em 2026-12-04). As emendas feitas durante a implementação estão na seção 10; onde o texto acima diz outra coisa, vale a seção 10.
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§7.14, 7.15, 8)
Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` (linha M7)
Pendências incluídas: itens de `2026-11-28-m1-followups.md`,
`2026-11-29-m2-followups.md`, `2026-12-01-m4-followups.md` e
`2026-12-03-m6-followups.md` (mapa na seção 7).

## 1. Intenção

Quem passa o dia num cliente como o DataGrip faz duas coisas o tempo todo além
de rodar queries:

- **olha o plano** de uma query lenta. Um atalho mostra a árvore de operações,
  com o nó mais caro em destaque, sem precisar copiar o JSON do `EXPLAIN` para
  um site;
- **formata** o SQL que colou ou escreveu às pressas, com um atalho.

Hoje o `dbtui` não faz nenhuma das duas. O M7 traz as duas.

O usuário que motivou o marco escreve SQL todo dia em PostgreSQL e MySQL
(alguns via túnel SSH), usa o modo vim e quer a experiência do DataGrip:
EXPLAIN visual e formatação com um atalho. O projeto é open source: o padrão
tem de servir a quem vem do DataGrip, do pgAdmin, do DBeaver ou do vim, e
nenhuma das duas funções pode estragar dados ou texto.

O usuário decidiu três pontos de uso (seção 8): o **layout compacto** do
formatador, as **palavras-chave em MAIÚSCULAS** e o **EXPLAIN ANALYZE sempre
desfeito**. O resto foi delegado ao arquiteto (este documento).

## 2. Objetivos

1. **EXPLAIN do statement sob o cursor** (ou de cada statement da seleção),
   com `Ctrl+E` (`<leader>e` no vim), na forma mais rica de cada banco (§6.3),
   convertido para uma árvore neutra (`PlanNode`).
2. **EXPLAIN ANALYZE** com `Alt+E` (`<leader>E` no vim). Ele executa a query
   de verdade, mas **sempre dentro de uma transação ou de um savepoint que é
   desfeito no fim**, então os dados não mudam. Um statement que modifica dados
   pede confirmação antes.
3. **Aba "Plan"** na área de resultado: árvore que abre e fecha, com operação,
   objeto, custo, linhas estimadas e reais, loops, tempo e a parcela do nó no
   total. O nó mais caro fica em destaque, e linhas muito mal estimadas também.
   A aba tem um modal com todas as propriedades do nó, alterna para o texto
   bruto do banco e copia esse texto.
4. **Formatar SQL** do arquivo inteiro ou da seleção, com `Ctrl+Alt+L` ou
   `Alt+Shift+F` (`<leader>f`, `=` com movimento e `=` em visual no vim), no
   layout compacto (§6.6). A indentação e a largura máxima vêm do
   `.editorconfig`; a caixa das palavras-chave e as linhas entre statements, do
   `config.toml`.
5. **Formatar nunca estraga texto**: strings, comentários, identificadores
   entre aspas e a ordem dos tokens ficam idênticos, e os limites entre
   statements também. Se algo diferir, nada muda e o usuário é avisado.
6. **Editor sem custo por tecla proporcional ao arquivo**: um cache de tokens
   incremental substitui a re-tokenização do buffer inteiro a cada tecla, no
   destaque de sintaxe, no autocomplete e na escolha do statement a executar.
7. **Pendências** escolhidas na seção 7.

## 3. Não-objetivos (M7)

- Diagrama gráfico do plano (caixas e setas, como o "Explain Plan" em diagrama
  do DataGrip). A árvore com colunas é a forma da v1.
- Comparar dois planos, guardar planos, mandar o plano para um site externo
  (copiar o texto bruto cobre isso: o JSON do PostgreSQL cola direto no
  explain.dalibo.com).
- Detectar automaticamente que um resultado de `EXPLAIN` digitado à mão e
  rodado com `F5` é um plano. Ele continua aparecendo na grade, como hoje.
- Outros layouts de formatação (vírgula no início da linha, alinhamento "em
  rio"). A arquitetura do formatador (§6.6) os permite como opção depois.
- Formatar o corpo de funções e procedures (`$$ … $$`, `BEGIN … END`): o
  corpo é string ou um statement não suportado, e fica como está.
- Formatar enquanto se digita ou ao salvar.
- Régua de `max_line_length` no editor.
- Unicode no editor (marcas combinantes, bidi): continua no M8.

## 4. Anti-objetivos (falhas mesmo que funcione)

- **ANALYZE que muda dados**: em nenhum caminho, nem com erro, cancelamento
  (`F9`) ou conexão caindo, um EXPLAIN ANALYZE pode deixar a transação aberta
  ou aplicar a escrita. A única exceção, avisada no diálogo, são tabelas não
  transacionais do MySQL/MariaDB (MyISAM, MEMORY).
- **Formatação que muda o significado**: qualquer diferença de tokens (fora
  espaço em branco e a caixa das palavras-chave) entre a entrada e a saída
  cancela a formatação. Isso inclui tokens que se juntam (`a - -1` virando
  `a--1`, que seria comentário).
- **Formatação que muda o que `F5` executa**: o formatador nunca cria uma
  linha em branco dentro de um statement (linha em branco separa statements,
  §7.7 do spec), nunca remove um `;` e nunca junta dois statements.
- **UI travando**: o EXPLAIN roda no worker da aba, como uma query, e pode ser
  cancelado com `F9`. Formatar um arquivo de 10 mil linhas leva menos de
  100 ms (build de release).
- **Tecla atrasada em arquivo grande**: digitar num arquivo de 10 mil linhas
  (1 MB) não re-tokeniza nem copia o arquivo inteiro. O orçamento é de **1 ms**
  por tecla para atualizar os tokens e achar o statement (teste de desempenho
  em modo `--ignored`, rodado na verificação manual).
- **Destaque de sintaxe errado** depois de uma edição: os tokens do cache são
  sempre iguais aos de tokenizar o texto inteiro.
- **Atalho que dispara sem querer**: `Ctrl+E`/`Alt+E` nunca executam nada que
  escreva sem confirmação, e formatar é uma única etapa de desfazer (`u`/
  `Ctrl+Z` volta tudo).

## 5. Abordagens consideradas

**Formatador**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Formatador próprio sobre o lexer de `crate::sql`** | o mesmo lexer do editor, com as regras de cada dialeto (`$tag$`, crases, `#`, `E''`, comentários aninhados); o layout compacto depende de `max_line_length`, que controlamos; tolera SQL incompleto; sem dependência | mais código nosso | **escolhida** |
| B) Crate `sqlformat` + verificação de tokens | menos código | tokenizer próprio, diferente do nosso nos dialetos (a verificação recusaria muita coisa); não tem a noção de largura de linha; pouco controle do estilo | descartada |
| C) `sqlparser` (AST) e impressão da árvore | estrutura exata | perde comentários; falha em SQL incompleto ou fora do dialeto; reescreve o texto (aspas, casts) | descartada |

Em qualquer abordagem a **verificação de tokens** (§6.6.4) é obrigatória; com
A ela quase nunca recusa, porque formatador e verificação usam o mesmo lexer.

**Onde o EXPLAIN roda e onde vira árvore**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) `Session::explain` em cada driver devolve o texto bruto; `plan::parse` (funções puras) converte, no worker** | o driver garante o `BEGIN`/`SAVEPOINT` e o `ROLLBACK` do ANALYZE em qualquer caminho de erro; os conversores são testados com saídas reais capturadas, sem banco | um método novo no trait | **escolhida** |
| B) EXPLAIN como uma execução normal (`Execute` com `SAVEPOINT`, `EXPLAIN`, `ROLLBACK TO`) e conversão no app | reaproveita tudo | se o `EXPLAIN` falha o run para e o `ROLLBACK` não roda (viola §4); a conversão ficaria na thread da UI | descartada |
| C) O driver devolve `PlanNode` pronto | menos tipos | mistura E/S e conversão; testar a conversão exige banco | descartada |

**Custo por tecla no editor**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Cache de tokens por linha, com o estado do lexer no início de cada linha; uma edição re-tokeniza a partir da linha alterada até o estado voltar a bater** | correto em strings e comentários longos; custo proporcional à edição; o statement sob o cursor sai das linhas vizinhas | o lexer precisa poder começar de um estado | **escolhida** |
| B) Cache do texto inteiro por versão do buffer (como a view já faz) | simples | continua re-tokenizando tudo a cada edição | descartada |
| C) Re-tokenizar só uma janela em volta do cursor | barato | erra dentro de string ou comentário que começa fora da janela | descartada |

**Formato do MySQL**: `EXPLAIN FORMAT=TREE` para o plano estimado e
`EXPLAIN ANALYZE` (que no MySQL 8.0 só sai em `TREE`) para o real. O spec
geral citava `FORMAT=JSON`, mas o JSON "v1" do MySQL 8.0 descreve blocos de
query, não uma árvore de operadores, e não tem par no ANALYZE. Com `TREE` os
dois modos usam o mesmo conversor e mostram a mesma árvore, com custos e linhas
estimadas, e o ANALYZE acrescenta os números reais.

## 6. Desenho

### 6.1 Visão geral

```
 Ctrl+E / Alt+E ─► App::explain(analyze) ─► statements_to_run (cache de tokens)
                       │  confirmação se ANALYZE e escrita
                       ▼
     SessionCommand::Explain { run_id, statements, analyze }
                       │  worker da aba, statement por statement:
                       ▼
     Session::explain(sql, analyze) ──► RawPlan { format, text }
                       │                    (driver: BEGIN/SAVEPOINT … ROLLBACK)
                       ▼
     plan::parse(&RawPlan) ──► Plan { roots: Vec<PlanNode>, totais, raw }
                       ▼
     SessionEvent::Started → Plan { run_id, index, plan } → Done | Failed
                       ▼
     ResultTabs: aba "Plan" (ui::plan_view) ◄── teclas da aba

 Ctrl+Alt+L / Alt+Shift+F / <leader>f / = ─► App::format(range)
     format::format(texto, &FormatOptions, dialeto) ─► FormatOutcome
     verificação de tokens ─► Buffer::replace_chars (um passo de desfazer)

 Buffer (versão, linhas alteradas) ──► editor::tokens::TokenCache
     usado por: EditorView (destaque), statement_at (F5, Ctrl+E,
     autocomplete), formatador do arquivo inteiro
```

Módulos novos (os previstos em §7.2 do spec):

- `src/plan/` — puro, sem UI e sem E/S:
  - `mod.rs`: `Plan`, `PlanNode`, `RawPlan`, `PlanFormat`, métricas derivadas
    (custo/tempo próprio, parcela, nó mais caro, má estimativa);
  - `postgres.rs`, `mysql.rs` (TREE), `mariadb.rs` (JSON), `sqlite.rs`
    (linhas do `EXPLAIN QUERY PLAN`): um conversor por formato.
- `src/format/` — puro:
  - `mod.rs`: `format`, `FormatOptions`, `FormatOutcome`;
  - `structure.rs`: reconhece cláusulas, listas e grupos sobre os tokens;
  - `layout.rs`: o motor "cabe ou quebra" (§6.6.2);
  - `guard.rs`: a verificação de tokens e de statements.
- `src/editor/tokens.rs`: o `TokenCache` (§6.8).
- `src/ui/plan_view.rs`: o widget da aba Plan; o modal de detalhes vai para
  `ui/modal.rs` como os outros.
- `src/app/plan.rs` e `src/app/format.rs`: ligam teclas, worker, abas e
  buffer.

### 6.2 `Plan` e `PlanNode`

```rust
pub struct Plan {
    pub roots: Vec<PlanNode>,        // em geral 1; SQLite e UNION podem dar mais
    pub analyzed: bool,              // números reais presentes
    pub planning_ms: Option<f64>,    // PostgreSQL
    pub execution_ms: Option<f64>,   // PostgreSQL, MariaDB (r_total_time_ms)
    pub raw: RawPlan,                // o que o banco devolveu, para "texto bruto"
    pub notes: Vec<String>,          // ex.: "o SQLite não tem ANALYZE"
}

pub struct PlanNode {
    pub operation: String,           // "Seq Scan", "Nested loop inner join", "SCAN"
    pub object: Option<String>,      // tabela/índice com alias: "orders o", "idx_x"
    pub cost: Option<Cost>,          // startup e total, na unidade do banco
    pub est_rows: Option<f64>,
    pub actual: Option<Actual>,      // só com ANALYZE
    pub props: Vec<(String, String)>,// tudo o mais, na ordem do banco
    pub children: Vec<PlanNode>,
}

pub struct Actual {
    pub rows: f64,                   // por loop, como os bancos informam
    pub loops: u64,
    pub total_ms: Option<f64>,       // tempo TOTAL do nó (já multiplicado pelos loops)
}
```

Métricas derivadas (calculadas uma vez, em `plan`):

- **tempo próprio** = `total_ms` do nó − soma do `total_ms` dos filhos (com
  piso 0, porque os bancos arredondam);
- **custo próprio** = custo total do nó − soma do custo total dos filhos (piso
  0). Serve quando não há ANALYZE;
- **parcela** de um nó = próprio / soma dos próprios da árvore;
- **nó mais caro** = maior tempo próprio (com ANALYZE) ou maior custo próprio
  (sem). Num empate fica o primeiro na ordem da árvore;
- **má estimativa**: com ANALYZE, `max(real, est) / max(min(real, est), 1)
  ≥ 10` (linhas por loop). A célula de linhas fica com cor de aviso.

O custo é a unidade de cada banco (o PostgreSQL usa "páginas" e o MySQL
"unidades de custo"). Não convertemos nada: comparamos só dentro do mesmo plano.

### 6.3 EXPLAIN por banco

`Session` ganha:

```rust
/// Plano de `sql` na forma mais rica do banco. Com `analyze`, executa `sql`
/// dentro de uma transação (ou de um savepoint, se já houver uma aberta) que
/// é sempre desfeita, inclusive em erro e cancelamento.
async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError>;
```

`RawPlan { format: PlanFormat, text: String }`. `PlanFormat` é um de
`PostgresJson`, `MysqlTree`, `MariadbJson` ou `SqliteRows` (o texto do SQLite é
o `id|parent|detail` de cada linha, uma por linha, para o conversor e para o
texto bruto).

| Banco | Estimado | ANALYZE | Texto bruto mostrado |
|---|---|---|---|
| PostgreSQL 13+ | `EXPLAIN (FORMAT JSON) …` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) …` | o JSON indentado |
| MySQL 8.0.18+ | `EXPLAIN FORMAT=TREE …` | `EXPLAIN ANALYZE …` | o texto TREE |
| MySQL 8.0.16–8.0.17 | `EXPLAIN FORMAT=TREE …` | não tem: plano estimado com a nota | o texto TREE |
| MySQL < 8.0.16 | `EXPLAIN FORMAT=JSON …`, sem árvore (só texto bruto, com a nota "versão sem FORMAT=TREE") | não tem | o JSON indentado |
| MariaDB 10.6+ | `EXPLAIN FORMAT=JSON …` | `ANALYZE FORMAT=JSON …` | o JSON indentado |
| SQLite | `EXPLAIN QUERY PLAN …` | não tem: plano estimado com a nota "o SQLite não mede o plano" | a árvore no estilo do `sqlite3` (`QUERY PLAN`, `|--`, `` `-- ``) |

Quem escolhe a forma é o driver, pela `ServerVersion` da sessão; a nota de
"sem ANALYZE" ou "sem FORMAT=TREE" vem no `RawPlan` (`notes`) e passa para o
`Plan`. Assim o worker e o app não conhecem versões.

O EXPLAIN aceita o que cada banco aceita. Nenhum dos três bancos de rede deixa
explicar DDL comum (o servidor responde com erro, mostrado como qualquer
erro), e o que o PostgreSQL aceita (`CREATE TABLE … AS`, `CREATE MATERIALIZED
VIEW … AS`) é transacional nele, então o desfazer vale. O app não filtra por
tipo de statement.

**Conversores** (`plan::parse`), a partir de saídas reais capturadas nos
servidores da matriz (Postgres 13 e 18, MySQL 8.0 e 8.4, MariaDB 10.6 e
11.4) e guardadas como fixtures. O Docker está disponível localmente e na CI;
a **primeira task do marco captura essas fixtures** (com um script em
`scripts/` que roda as queries de §6.11 em cada servidor e grava as saídas em
`tests/fixtures/plan/`), para que os conversores sejam escritos sobre texto
real e não de memória:

- **PostgreSQL**: `[{"Plan": {...}, "Planning Time", "Execution Time"}]`.
  `Node Type` (com `Join Type`, `Strategy`, `Parent Relationship` quando
  ajudam: "Hash Join (Left)") é a operação. `Relation Name`/`Alias`/
  `Index Name` formam o objeto. `Startup Cost`/`Total Cost`/`Plan Rows` e
  `Actual Rows`/`Actual Loops`/`Actual Total Time` (por loop: × loops) vêm
  depois. As outras chaves vão para `props`. `Plans` são os filhos. Os
  subplanos e `InitPlan` aparecem como filhos, com a relação na operação.
- **MySQL TREE**: uma linha por nó, `-> operação  (cost=… rows=…) (actual
  time=a..b rows=r loops=l)`. A indentação (4 espaços por nível) dá a árvore.
  O tempo total é `b × loops`. O objeto é extraído das formas conhecidas
  (`Table scan on o`, `Index lookup on c using PRIMARY (id=o.customer_id)`);
  as linhas de continuação de uma operação longa entram nela. Uma operação que
  o conversor não entende continua sendo um nó, só que sem objeto.
- **MariaDB JSON**: `query_block` com `nested_loop` (tabelas na ordem de
  junção), `filesort`, `temporary_table`, `read_sorted_file`, `subqueries`,
  `union_result` e `having_condition`. Cada objeto vira um nó: `table` dá
  operação = `access_type` (ALL, ref, eq_ref, range…), objeto = `table_name` +
  `key`, linhas = `rows`, real = `r_rows`/`r_loops`/`r_total_time_ms`. Um
  `nested_loop` com N tabelas vira um nó "Nested loop" com N filhos. O que não
  tem representação de árvore (`attached_condition`, `filtered`,
  `r_filtered`, `used_key_parts`…) vai para `props`.
- **SQLite**: as linhas `(id, parent, detail)` montam a árvore pelo `parent`.
  `detail` é a operação inteira; `SCAN x`/`SEARCH x USING …` dão o objeto. Não
  há custo nem linhas.

Se o conversor falhar (formato inesperado, versão nova), o resultado é um
`Plan` sem nós, com o texto bruto e a nota "não consegui ler este plano". A aba
abre direto no texto bruto. Um EXPLAIN nunca falha por causa do conversor.

**ANALYZE desfeito** (decisão do usuário), no driver:

- **PostgreSQL** e **MySQL/MariaDB**: sem transação aberta, `BEGIN` (`START
  TRANSACTION`), o EXPLAIN e `ROLLBACK`. Com transação aberta (modo manual ou
  `BEGIN` digitado), `SAVEPOINT dbtui_explain`, o EXPLAIN, `ROLLBACK TO
  SAVEPOINT dbtui_explain` e `RELEASE SAVEPOINT dbtui_explain`. O desfazer roda
  em qualquer saída: sucesso, erro do servidor ou cancelamento. Se o desfazer
  falhar, o driver devolve o erro, e o estado da transação é sincronizado como
  depois de qualquer statement (`sync_state`/`TxState`), então o `TX` do
  cabeçalho mostra a verdade.
- O ANALYZE é sempre envolvido, **mesmo num `SELECT`**: um `SELECT` pode
  chamar funções que escrevem (`nextval`, funções do usuário), e o custo de
  envolver é desprezível.
- O rastreamento de transação do driver (`db::tx`) não vê esses statements
  internos: o estado depois do EXPLAIN é o de antes.
- **Cancelamento** (`F9`): igual ao de uma query. O pedido vai pela conexão
  lateral (`pg_cancel_backend`/`KILL QUERY`), a sessão continua viva, e o
  driver roda o desfazer na mesma conexão antes de devolver `Cancelled`. Se a
  conexão cair, o servidor desfaz a transação ao perder o cliente, e o worker
  informa a queda como hoje.
- **Transação já com erro** (PostgreSQL, `TxState::Failed`): o `SAVEPOINT`
  falha e o erro do servidor ("current transaction is aborted") aparece como
  qualquer erro. O app não faz rollback sozinho: quem decide é o usuário, como
  em qualquer statement nesse estado.
- Um resultado ainda paginado da execução anterior é tratado como no `Execute`:
  o novo comando o descarta, e se ele estiver sendo drenado numa transação
  manual, vale a mesma confirmação (`ConfirmAbortTx`).
- **SQLite**: não há ANALYZE, então não há o que desfazer.

Um statement que **já começa** com `EXPLAIN`/`DESCRIBE`/`ANALYZE` (MariaDB) não
é explicado de novo. O app avisa na barra de status: "o statement já é um
EXPLAIN; rode com F5".

### 6.4 Fluxo no worker e no app

- `SessionCommand::Explain { run_id, statements, analyze }` é uma execução
  como `Execute`: substitui a anterior da aba, aparece com `▶`, `F9` cancela
  (pelo mesmo `CancelHandle`) e, numa aba sem conexão, abre o seletor de
  conexão. Para cada statement, o worker emite `Started`,
  `SessionEvent::Plan { run_id, index, plan: Box<Plan> }` e `Done`
  (`ExecSummary` sem linhas) ou `Failed` (erro com posição, como hoje). A
  conversão (`plan::parse`) roda no worker.
- **Confirmação**: só para ANALYZE, quando algum statement escreve
  (`classify` ≠ `Select`, ou uma CTE que modifica dados, a mesma regra de
  §7.12 do spec). O diálogo diz que a query vai rodar de verdade e será
  desfeita. No MySQL/MariaDB ele avisa que tabelas não transacionais não são
  desfeitas. Numa conexão de produção vale o mesmo diálogo, com a marca de
  produção. O EXPLAIN sem ANALYZE nunca pergunta: ele não executa nada.
- **Abas de resultado**: o EXPLAIN limpa as abas da aba do editor, como
  qualquer execução, e cria uma aba "Plan" por statement. `ResultTab` ganha um
  conteúdo alternativo (o plano no lugar da grade); o título da aba diz `Plan`.
- **Output**: cada statement explicado vira uma entrada do histórico, com o
  SQL que foi ao servidor (`EXPLAIN (FORMAT JSON) select …`), a duração e
  `ok`/erro/cancelada. O resultado mostra "plano" no lugar de "N linhas". O
  histórico em `history.sqlite` **não muda de schema**: o que for novo é
  guardado nas colunas que já existem, de um jeito que um binário antigo lê
  sem erro (como o `warning` do M6).
- Ir até o erro (`Enter` no Output) funciona igual: a posição de erro do
  servidor é ajustada pelo prefixo `EXPLAIN …` que o driver acrescentou, para
  cair no SQL do usuário.

### 6.5 A aba Plan

Desenho (ANALYZE no PostgreSQL, 80 colunas):

```
├ Result │ Output ─ Plan · ANALYZE desfeito · plan 0.4 ms · exec 12.4 ms ─────┤
│ Operação                   Objeto       Custo  Linhas est/real  Tempo    %  │
│ ▾ Sort                                   45.2      120 / 118    0.3 ms   2% │
│   ▾ Hash Join (Inner)                    40.1      120 / 118    2.9 ms  18% │
│     ▸ Seq Scan               orders o    20.0     1000 / 9871   9.1 ms  74% │◄ destaque
│       Hash                               12.0       50 / 50     0.1 ms   1% │
│ [r] texto  [v] detalhes  [y] copiar                                         │
```

- Colunas: operação (com a indentação da árvore e `▾`/`▸`), objeto, custo
  total, linhas (estimadas, ou "est / real" com ANALYZE), loops (só quando
  algum nó tem mais de um), tempo total do nó e parcela própria. Em telas
  estreitas, as colunas somem nesta ordem: loops, objeto, custo; a operação
  sempre fica.
- O **nó mais caro** tem fundo de destaque na linha inteira. Linhas **mal
  estimadas** ficam com a célula em cor de aviso.
- O título mostra o modo (`estimado`, `ANALYZE desfeito`) e os totais do banco
  (planejamento e execução, quando houver).
- Teclas (os dois esquemas; as setas sempre funcionam):
  - `↑`/`↓`/`j`/`k`, `PageUp`/`PageDown`, `Home`/`End`/`gg`/`G`: navegam;
  - `←`/`h` recolhe o nó (ou vai ao pai), `→`/`l` expande, `Enter` alterna;
  - `v` abre o **modal de detalhes** do nó: todas as `props` (chave: valor),
    com o texto longo quebrado (condições de filtro e de índice);
  - `r` alterna para o **texto bruto** (rolável, com `/` para buscar, como o
    visualizador de texto que já existe);
  - `y` copia o texto bruto (OSC 52/arboard, como o resto);
  - `[`/`]` trocam de aba de resultado, como na grade.
- A árvore abre toda expandida (planos costumam ser pequenos). A posição de
  cada aba Plan fica guardada enquanto a aba existe.
- `F12` e o README listam essas teclas (testes `readme_shortcuts*`, como no
  M6).

### 6.6 O formatador

#### 6.6.1 Layout compacto (decisão do usuário)

- Cada cláusula de topo começa numa linha nova, no nível do statement:
  `WITH`, `SELECT`, `FROM`, `JOIN` (todas as variantes), `WHERE`,
  `GROUP BY`, `HAVING`, `WINDOW`, `ORDER BY`, `LIMIT`, `OFFSET`, `FETCH`,
  `UNION`/`INTERSECT`/`EXCEPT` (`[ALL]`), `INSERT INTO`, `VALUES`, `UPDATE`,
  `SET`, `DELETE FROM`, `USING`, `RETURNING`, `ON CONFLICT`,
  `ON DUPLICATE KEY UPDATE`, `FOR UPDATE`.
- O conteúdo da cláusula fica na mesma linha se couber em `max_line_length`.
  Se não couber, cada item da lista (separado por vírgula) vai para uma linha,
  indentado um nível, com a vírgula no fim da linha:

  ```sql
  SELECT o.id, c.name, sum(i.total) AS total
  FROM orders o
  JOIN customers c ON c.id = o.customer_id
  WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'
  GROUP BY o.id, c.name
  ORDER BY total DESC;

  SELECT
      o.id,
      c.name,
      sum(i.total) AS total,
      …
  FROM …
  ```

- Condições (`WHERE`, `HAVING`, `ON`) que não cabem quebram antes de cada
  `AND`/`OR` do nível de topo da condição, um nível adentro. `ON` que não cabe
  na linha do `JOIN` desce para a linha seguinte, um nível adentro.
- Parênteses são grupos com a mesma regra: cabem na linha ou quebram.
  Subquery (parêntese que começa com `SELECT`/`WITH`/`VALUES`) que quebra abre
  um bloco indentado um nível, com as cláusulas dela nas próprias linhas, e o
  `)` volta ao nível de quem abriu. Chamadas de função e listas de `IN` quebram
  um argumento por linha. `CASE` que não cabe põe cada `WHEN`/`ELSE` numa
  linha, um nível adentro, e o `END` no nível do `CASE`.
- `VALUES` com várias tuplas: na mesma linha se couber; senão, uma tupla por
  linha.
- `CREATE TABLE`: a lista de colunas e restrições quebra uma por linha quando
  não cabe; o resto do DDL fica numa linha só, quebrado só quando não cabe.
- Espaços: um espaço entre tokens, nenhum depois de `(` e antes de `)`,
  nenhum antes de `,`/`;`, nenhum em volta de `.` e `::`, nenhum entre o nome
  de uma função e o seu `(`. Operadores binários ficam com um espaço de cada
  lado. Unários ficam colados no operando.
- Indentação: `indent_style`/`indent_size` do `.editorconfig` (tab ou
  espaços). A largura conta tabs pelo `tab_width` e caracteres largos (CJK)
  como dois.
- Uma cláusula maior que a largura e que não tem onde quebrar (um literal
  enorme, por exemplo) fica longa. O formatador não quebra tokens.

#### 6.6.2 Estrutura do motor

1. **Tokens** do lexer, sem o espaço em branco. Cada comentário fica preso ao
   token vizinho e guarda se estava sozinho na linha.
2. **Estrutura** (`structure.rs`): uma árvore rasa, sem parser completo, que
   reconhece só statements, cláusulas, listas por vírgula, grupos de
   parênteses, condições com `AND`/`OR` e `CASE`. Tudo o que não reconhece é
   uma sequência de tokens ("átomos") que não quebra.
3. **Layout** (`layout.rs`): o algoritmo clássico de "grupo cabe ou quebra"
   (Wadler/Oppen) sobre essa árvore: cada grupo tenta a forma em uma linha e,
   se passar da largura, usa a forma quebrada. Outros layouts (§3) seriam
   outras regras sobre a mesma árvore.

**Comentários**: um comentário de linha (`--`, `#`) sempre termina a linha. Um
comentário que estava sozinho na linha continua sozinho, na indentação atual.
Um comentário que estava no fim de uma linha continua depois do mesmo token.
Um comentário de bloco no meio da linha fica onde estava, entre os mesmos
tokens. Um grupo que contém comentário de linha sempre quebra.

**Statements suportados**: os que começam com `SELECT`, `WITH`, `VALUES`,
`TABLE`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `CREATE [OR REPLACE]
[MATERIALIZED] VIEW`, `CREATE [TEMP] TABLE` e `CREATE [UNIQUE] INDEX`. Os
outros (`ALTER`, `CREATE FUNCTION`, `DO`, `BEGIN … END`, `SET`, `GRANT`…)
**ficam exatamente como estavam**, inclusive a caixa, e entram na contagem da
mensagem final. Um statement suportado que a verificação recusar também fica
como estava.

#### 6.6.3 Caixa das palavras-chave e linhas entre statements

- `keyword_case`: `upper` (padrão, decisão do usuário), `lower` ou
  `preserve`. Vale só para os tokens que o lexer marca como palavra-chave
  (`TokenKind::Keyword`) e que **não estão em posição de nome**. Funções,
  tipos e identificadores mantêm a caixa. Identificadores sem aspas são
  insensíveis à caixa nos quatro bancos, mas nomes de tabela do MySQL no Linux
  não são. Por isso o formatador nunca muda a caixa de um nome. Posição de
  nome:
  - antes ou depois de `.`;
  - depois de `AS`;
  - logo depois de `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE` e `INDEX … ON`
    (posição de tabela);
  - seguida de `(` (chamada de função, como `left(`, `replace(`, `values(`),
    exceto as palavras-chave que levam parênteses: `IN`, `EXISTS`, `ANY`,
    `ALL`, `SOME`, `VALUES` no início de cláusula, `USING`, `ON`, `AS`,
    `OVER`, `FILTER`, `CAST`, `ROW`, `ARRAY`, `NOT`, `AND`, `OR`, `WHEN`,
    `THEN`, `ELSE`, `RETURNING`.

  Num caso de dúvida a palavra fica como está. A verificação compara a caixa
  das palavras-chave sem distinção, então essa regra é o que protege os nomes,
  e tem testes próprios (um por posição).
- `lines_between_statements` (0 a 2, padrão 1): linhas em branco entre
  statements. Um statement **sem** `;` é sempre seguido de pelo menos uma linha
  em branco (é ela que o separa do próximo).
- Final do arquivo: o formatador termina com uma quebra de linha só se o
  original terminava com uma (o `insert_final_newline` continua sendo
  aplicado ao salvar).

#### 6.6.4 Verificação (guard)

Depois de formatar, `guard.rs` re-tokeniza a saída e compara com a entrada:

1. a sequência de tokens sem espaço em branco é idêntica, em tipo e texto. A
   exceção é o texto das palavras-chave, comparado sem caixa;
2. strings, comentários e identificadores entre aspas são idênticos byte a
   byte (já coberto por 1, citado por ser o contrato do spec);
3. `split_statements` da saída dá o mesmo número de statements, com os mesmos
   tokens em cada um;
4. nenhum comentário de linha passou a engolir um token (consequência de 1).

Se a verificação falhar num statement, ele fica como estava e entra na
contagem de "não formatados". A verificação é a última etapa sempre, e os
testes de propriedade (§6.11) tentam quebrá-la.

#### 6.6.5 O que formatar e onde fica o cursor

- **Sem seleção**: o arquivo inteiro.
- **Com seleção** (padrão, visual e visual-line do vim): as linhas inteiras
  que a seleção toca. Estende-se a seleção a linhas inteiras porque formatar
  meia linha não tem resultado bom. A indentação da primeira linha é a base de
  todas as linhas formatadas. Visual block formata as linhas do bloco.
- **Vim**: `<leader>f` formata o arquivo (ou a seleção visual); `=` é um
  operador como `d`/`y`: `==` (linha atual, com contador), `=ip` (o
  parágrafo, que costuma ser o statement), `=G`, `=gg` e `=` em visual. O
  operador é sempre por linhas, como no vim, e `.` repete.
- **Um passo de desfazer**. O texto só é trocado onde mudou (o trecho do
  primeiro ao último caractere diferente), para não mexer em marcas e no
  `scroll` à toa.
- **Cursor**: fica sobre o mesmo token, na mesma posição dentro dele, ou no
  mesmo ponto entre tokens.
- **Mensagem**: "formatado" ou "formatado; 2 statements não suportados
  ficaram como estavam". Se nada mudou: "já está formatado".

### 6.7 Configuração e `.editorconfig`

- `EditorSettings` ganha `max_line_length: Option<usize>` (o
  `max_line_length` do `.editorconfig`; `off` dá `None`, sem limite: as
  cláusulas continuam em linhas próprias, mas as listas nunca quebram).
- Sem `max_line_length` no `.editorconfig`, vale o `config.toml`:

  ```toml
  [format]
  keyword_case = "upper"         # upper | lower | preserve
  lines_between_statements = 1   # 0 a 2
  max_line_length = 120          # sem .editorconfig; 40 a 1000
  ```

  Valores fora do intervalo seguem a regra das outras seções: aviso e padrão.
- Consoles (abas sem arquivo) usam o `[editor]` e o `[format]` do
  `config.toml`.
- O `.editorconfig` é resolvido como hoje (da pasta do arquivo até a raiz do
  workspace) e de novo no "Salvar como".

### 6.8 Cache de tokens do editor

- `sql::lexer` ganha uma forma de começar e terminar num estado: `LexState`
  (normal, dentro de comentário de bloco com profundidade, dentro de string ou
  identificador entre aspas com o tipo de aspa e de escape, dentro de
  `$tag$`). `tokenize` continua existindo e passa a ser essa forma começando
  do estado normal; o resultado de `tokenize` não muda. Toda decisão do lexer
  que olha para trás ou para a frente (`E''`, `$1` contra `$tag$`, `--` do
  MySQL exigindo espaço depois, `#`, `::`) tem de caber dentro de uma linha ou
  estar no `LexState`. A task do lexer confere isso no código e o teste de
  propriedade do cache cobre.
- `editor::tokens::TokenCache` guarda, por linha do buffer, o estado do lexer
  no início da linha e os tokens da linha. O `Buffer` informa a primeira linha
  alterada desde a última sincronização (as edições já passam todas por um
  ponto só, inclusive desfazer e refazer). A sincronização re-tokeniza a partir
  dessa linha e para quando o estado no início de uma linha já depois da edição
  é igual ao guardado. Uma troca de dialeto refaz tudo.
- O cache expõe os tokens de um intervalo de linhas, já **iguais aos de
  `tokenize` no texto inteiro** (tokens que atravessam linhas, como strings,
  comentários e espaço com várias quebras de linha, são juntados de volta).
  Esse é o invariante testado.
- `statement_at` sobre o cache: anda para trás e para frente a partir do
  cursor, por linhas, até um `;` ou uma linha em branco fora de string e
  comentário. O custo fica proporcional ao statement.
- Quem usa: o destaque de sintaxe (só as linhas visíveis), `F5`/`Ctrl+E` (o
  statement sob o cursor), o autocomplete (o statement sob o cursor, copiando
  só o statement, nunca o buffer inteiro) e a mensagem de erro com posição
  (`failure_status`).
- O cache vive com a aba (`EditorTab`), ao lado do `Buffer`, e não no estado
  da view, para que os três consumidores o compartilhem.

### 6.9 Teclas

| Ação | Padrão | Vim (normal) | Paleta |
|---|---|---|---|
| EXPLAIN | `Ctrl+E` | `<leader>e` | "Explain" |
| EXPLAIN ANALYZE | `Alt+E` | `<leader>E` | "Explain analyze" |
| Formatar | `Ctrl+Alt+L`, `Alt+Shift+F` | `<leader>f`, `=`{movimento}, `==`, `=` em visual | "Formatar SQL" |

- Hoje o leader do vim (espaço) só tem `r`, `=` não é usado e `Ctrl+E` está
  livre no esquema padrão: não há conflito. Os terminais mandam `Ctrl+Alt+L`
  como `Esc` + `Ctrl+L`, que o crossterm lê como `Ctrl+Alt+L`.
- `Alt+Shift+F` existe porque `Ctrl+Alt+L` bloqueia a tela em vários desktops
  Linux (KDE, Xfce, Cinnamon). É a mesma ideia do `F5` ao lado do
  `Ctrl+Enter`. O README explica isso.
- No insert do vim, com a lista do autocomplete aberta, `Ctrl+E` continua
  fechando a lista (M6). Com a lista fechada, `Ctrl+E` é EXPLAIN nos dois
  esquemas.
- As teclas da aba Plan estão em §6.5. Todas entram na tabela `BINDINGS`, na
  ajuda (`F12`) e no README.

### 6.10 Erros e mensagens

- EXPLAIN sem statement sob o cursor: a mesma mensagem de `F5`.
- Statement que já é EXPLAIN: aviso (§6.3).
- Erro do servidor no EXPLAIN: como um erro de execução (aba com o erro,
  Output, posição ajustada).
- Plano que o conversor não leu: aba no texto bruto, com a nota.
- ANALYZE sem suporte (SQLite, MySQL < 8.0.18): o plano estimado, com a nota.
- Formatar sem nada suportado: "nada a formatar: statements não suportados".
- Textos novos em pt-BR e en (`i18n`), como sempre.

### 6.11 Testes

- **`plan`**: cada conversor com as fixtures reais de cada versão da matriz,
  para SELECT com JOIN, agregação com ordenação, subquery, CTE, UNION, `IN`
  com subquery e UPDATE. Mais métricas derivadas (tempo e custo próprios, nó
  mais caro, má estimativa) e entrada inválida (devolve o texto bruto).
- **Drivers** (integração, Docker, todas as versões da matriz): EXPLAIN e
  ANALYZE de um SELECT. ANALYZE de UPDATE/DELETE/INSERT **não muda os dados**:
  em autocommit e com transação aberta (o dado escrito antes do EXPLAIN
  continua lá, e o do EXPLAIN não). Também: ANALYZE com erro e ANALYZE
  cancelado deixam a transação como estava, e o estado `TX` não muda. SQLite em
  arquivo temporário.
- **Worker/app** (com o driver falso de `db::testing`): eventos `Started` →
  `Plan` → `Done`; confirmação do ANALYZE de escrita (e não do SELECT); abas
  Plan; histórico; `F9`; aba sem conexão; posição de erro ajustada.
- **`format`**:
  - tabela "entrada → saída esperada" do layout compacto, por cláusula, com
    tab e com espaços, com e sem `max_line_length`;
  - comentários em todas as posições;
  - **idempotência**: `format(format(x)) == format(x)`;
  - **propriedade**: num corpus (as fixtures do M6, os testes do lexer, SQL
    real dos quatro dialetos), a saída sempre passa na verificação e nunca
    muda o número de statements. Mais casos que tentam quebrar a verificação
    (`a - -1`, `$$` dentro de comentário, `#` no MySQL e no PostgreSQL,
    `E'\''`);
  - statements não suportados intactos.
- **Cache de tokens**: propriedade com edições aleatórias (inserir e apagar
  em qualquer ponto, inclusive abrindo e fechando strings, comentários e
  `$tag$`, desfazer e refazer): os tokens do cache são sempre iguais a
  `tokenize` do texto inteiro, e `statement_at` do cache é igual ao antigo.
  Teste de desempenho `--ignored` com o orçamento de §4.
- **Editor e editorconfig** (pendências do M2): `max_line_length` lido do
  `.editorconfig` e `off`; editorconfig resolvido de novo no "Salvar como";
  consoles com os padrões do `config.toml`; destaque com tab, caractere
  largo e rolagem horizontal juntos.
- **Vim**: `=` com movimentos, `==` com contador, `=` em visual, `.` repetindo
  e `u` desfazendo tudo de uma vez.
- **Snapshots** (`insta`): aba Plan estimada e com ANALYZE, estreita (80
  colunas) e larga, modal de detalhes, texto bruto.

### 6.12 Documentação

- README: seções "EXPLAIN" e "Formatar SQL" (teclas, `[format]`,
  `.editorconfig`, ANALYZE desfeito e a exceção do MyISAM, `Ctrl+Alt+L` e o
  bloqueio de tela), as tabelas de atalhos e as limitações novas (formatos por
  versão, statements não suportados pelo formatador, SQLite sem ANALYZE).
- `docs/ARCHITECTURE.md`: `plan`, `format` (estrutura, layout, verificação),
  `TokenCache` e o comando `Explain` do worker.
- `CHANGELOG.md`.
- Rustdoc em todo item público.

## 7. Pendências incluídas

| Pendência | Origem | Onde |
|---|---|---|
| Re-tokenização do buffer inteiro a cada tecla ("Large files") | M1 (M8) | §6.8 |
| `statement_at` varre o buffer inteiro | M1 (M8) | §6.8 |
| Custo por tecla no autocomplete (cópia do buffer e re-tokenização) | M6 "Performance" | §6.8 |
| `failure_status` copia o texto do buffer | M4 "Transactions and output" | §6.8 |
| Testes: editorconfig resolvido de novo no "Salvar como"; padrões dos consoles vindos do `config.toml`; destaque com tab, caractere largo e rolagem horizontal | M2 "Tests to add" | §6.11 |

Ficam nos arquivos de follow-ups (não tocam o M7): Unicode no editor (M8),
`.` do vim com snippets (M6), offset de execução em visual block (M4: não muda
com o formatador, que usa só as linhas), divisão lexical de statements com
`BEGIN … END` (um parser de verdade é outro marco), drivers, histórico,
segredos, SSH, formulário de conexão e o resto.

## 8. Decisões

**Do usuário**

- Layout **compacto**: cláusulas em linhas próprias e listas quebradas só
  quando não cabem em `max_line_length`.
- Palavras-chave em **MAIÚSCULAS** por padrão (`keyword_case`).
- EXPLAIN ANALYZE **sempre desfeito** (transação ou savepoint), com
  confirmação em escrita.

**Do arquiteto**

- Formatador próprio sobre o lexer, com verificação de tokens obrigatória (§5).
- `Session::explain` no driver, com o desfazer garantido, e conversão em
  `plan`, no worker (§5).
- MySQL em `FORMAT=TREE` nos dois modos (§5; emenda ao §7.14 do spec).
- ANALYZE envolvido mesmo em `SELECT`; o EXPLAIN simples nunca pede
  confirmação.
- O EXPLAIN é uma execução: substitui as abas de resultado e entra no
  histórico.
- Texto bruto: o que o banco devolveu (JSON indentado, TREE, árvore do
  `sqlite3`), para copiar e colar em outras ferramentas.
- Nó mais caro pelo tempo próprio (ANALYZE) ou pelo custo próprio; má
  estimativa a partir de 10×.
- `Alt+E` para ANALYZE; `Alt+Shift+F` como alternativa a `Ctrl+Alt+L`; `=`
  como operador do vim.
- Seleção formatada por linhas inteiras; statements não suportados ficam
  intactos, inclusive a caixa.
- `max_line_length` padrão 120 sem `.editorconfig`; `lines_between_statements`
  de 0 a 2, com padrão 1.
- Cache de tokens incremental por linha, compartilhado pela view, pela
  execução e pelo autocomplete.

## 9. Deixado para o plano

Os nomes exatos de tipos e funções; a forma exata do `LexState` e de como o
`Buffer` informa as linhas alteradas; o texto de cada operação do MySQL TREE
que o conversor reconhece; quais chaves do JSON do PostgreSQL e do MariaDB
ganham destaque nas `props`; a representação da entrada de EXPLAIN no
histórico (tipo e texto do resultado); como a aba Plan guarda sua posição;
como a posição de erro é ajustada pelo prefixo; a lista final de regras de
espaçamento por operador; os textos pt-BR/en; a ordem e a divisão das tasks; e
quais tasks usam o modelo mais forte (os conversores de plano, o formatador,
o cache de tokens, o desfazer do ANALYZE e a revisão final).

## 10. Emendas da implementação

O que mudou em relação ao desenho acima, na ordem em que apareceu. O código e o
README valem sobre o texto das seções anteriores.

**Aba Plan (seção 6.5)**

- O texto bruto alterna **dentro da aba** (`r`) e **não tem busca com `/`**: o
  design dizia "rolável, com `/` para buscar, como o visualizador de texto". Quem
  quer buscar copia o texto com `y`. As teclas da aba ficam no escopo novo
  `PanelScope::Plan`, ativo quando a aba de resultado mostrada tem plano, com
  precedência sobre `PanelScope::Result` (decisão 8 do plano).
- Linhas do texto bruto mais largas que o painel rolam na horizontal com `←`/`→`
  (`h`/`l` no vim), em vez de quebrar ou cortar (correção da revisão da Task 8). Na
  árvore, `←`/`→` continuam recolhendo e expandindo.
- As colunas não mudam de largura enquanto se rola, e a aba tem teste de snapshot
  também em 60 colunas.
- Em 80 colunas somem as colunas de objeto e de custo (e a de loops, quando
  aparece), como o desenho previa; a operação, as linhas, o tempo e o `%` ficam.
- O título mostra os tempos que o banco informa: `plan … ms` só no PostgreSQL (e no
  MariaDB, quando o JSON os traz), `exec … ms` com ANALYZE.
- No MySQL as linhas reais são médias por loop e podem ser frações (`1 / 0.98`).

**Banco e worker (seções 6.3 e 6.4)**

- `Session::explain` devolve `RawPlan { format, text, analyzed, notes }` com `PlanFormat`
  e `PlanNote` como enums (o `plan` não conhece i18n; a UI traduz); `PlanFormat` ganhou
  `MysqlJson`. `plan::parse` nunca falha.
- `SessionCommand::Explain` e `Execute` viram um só pedido de execução
  (`RunKind::{Query, Explain { analyze }}`, carregado por `Abort::Supersede`), então a
  troca de execução, o `F9` e o cancelamento são os mesmos. Uma chamada ao driver nunca é
  largada no meio: `Cancel`, uma execução nova e `Close` a cancelam pelo `CancelHandle` e
  continuam aguardando; só um cancelamento que estoura o prazo derruba a sessão.
- `StatementKind::Explain` é produzido só pelo worker (nunca por `classify`); o histórico
  grava `explain` e um binário antigo lê `other`.
- A posição de erro do servidor é ajustada pelo prefixo que o driver acrescentou; uma
  posição dentro do prefixo vira `None`.
- No MySQL/MariaDB o driver pergunta ao servidor se há transação aberta antes de decidir
  entre `START TRANSACTION` e o savepoint, para nunca confirmar o trabalho do usuário (por
  exemplo depois de um `CALL`, que o rastreador não acompanha). Comentários executáveis
  (`/*! … */`) são recusados, e texto com vários statements é recusado (`Unsupported`).
- O MySQL não tem árvore para `UPDATE` e `DELETE` de uma tabela só (8.0 e 8.4) nem para
  `INSERT … VALUES` (8.0): o `EXPLAIN FORMAT=TREE` e o `EXPLAIN ANALYZE` respondem
  `<not executable by iterator executor>` (no 8.4 como um nó `-> …`) sem executar nada.
  O driver reconhece esse texto e, dentro do mesmo invólucro desfeito, pede
  `EXPLAIN FORMAT=JSON` do statement: devolve `MysqlJson`, `analyzed: false` e
  `PlanNote::NoAnalyze` quando o ANALYZE foi pedido (o `parse` acrescenta `NoTree`). O
  MariaDB tem o próprio caminho e não muda. A nota `NoTree` passou a dizer "sem árvore
  para este statement: só o texto", verdade nos dois casos (versão antiga e statement sem
  árvore). Mudança de comportamento da revisão final.
- O título da aba Plan diz `ANALYZE desfeito` quando o statement rodou, mesmo que a
  árvore não traga números medidos (`ANALYZE` do MariaDB e `EXPLAIN ANALYZE` do MySQL 8.4
  de um `INSERT … VALUES`): vale `plan.analyzed || raw.analyzed`.

**Lexer e cache de tokens (seção 6.8)**

- O contrato do lexer retomável (`tokenize_from`, `LexState`) vale nos pontos em que
  retomar é bem definido: começos de linha (o `\n` pertence ao trecho anterior), limites
  de token, espaço em branco e o interior de strings, identificadores entre aspas e
  comentários. Um corte no meio de uma palavra, de um número ou de um operador não pode
  dar a mesma resposta por construção, e o cache só corta em começo de linha.
- Além da decisão 10 do plano, o `Buffer` tem `unchanged_tail_since` (sem ele, duas
  edições distantes entre duas sincronizações dão tokens errados) e `instance` (detecta
  troca de buffer); o `TokenCache` tem `segments_around` para a janela do autocomplete.
  `EditorView` deixou de ter `dialect`: recebe `&TokenCache`.
- O dialeto que o cache usa vem de um só lugar (`App::dialect_of`); antes havia três
  derivações, e uma divergência custaria uma re-tokenização inteira por tecla.
- Com uma seleção, a janela do autocomplete pode diferir do texto inteiro quando a
  seleção removida muda como o resto do texto é lido (metade de uma aspa ou de um
  comentário); sem seleção (digitando) é exata.
- Palavras-chave novas no lexer: `DUPLICATE`, `FETCH`, `LOCKED`, `NEXT`, `NOWAIT`,
  `ONLY`, `SHARE`, `SKIP`, `WITHIN`, `ZONE`, `CUBE`, `CURRENT`, `GROUPING`, `ROLLUP`,
  `SEPARATOR`, `SETS` (o `LATERAL` é tratado só no formatador). Mudam o destaque, e um nome
  de coluna com essas palavras quebra a derivação do autocomplete como `first`, `key` e
  `rows` já faziam.
- Medidas (build de release, 10 mil linhas): uma tecla atualiza os tokens e acha o
  statement em cerca de 60 µs (mediana), 0,3 ms no p99; formatar leva cerca de 50 ms
  (mediana), nos três modos de largura.

**Formatador (seção 6.6)**

- A verificação (§6.6.4) manda sobre os exemplos do plano: `x=1and(y>2)` é lido pelo
  lexer como um só token numérico (`1and`), então sai `x = 1and (y > 2)`; `x=1 and(y>2)`
  sai `x = 1 AND (y > 2)`. Mudar isso seria mudar o lexer.
- Corpos compostos (`CREATE … BEGIN … END`, com `CASE … END` e `END IF`/`LOOP`/`WHILE`/
  `REPEAT` contados) ficam **exatamente como estavam** e contam como um statement não
  suportado; um corpo que não fecha não junta nada. Uma linha em branco entre o
  cabeçalho e o `BEGIN` ainda o divide.
- Um operador unário nunca cola no operador seguinte (`- -x`, `NOT -x`), para não
  formar um operador novo (por exemplo `@-` ou `!-` do PostgreSQL).
- Cláusulas dentro de chamadas: `PARTITION BY`, `ORDER BY`, o frame (`ROWS`/`RANGE`/
  `GROUPS`) de uma janela e `ORDER BY`/`SEPARATOR` de um agregado ordenado são
  cláusulas do parêntese (uma por linha ao quebrar), e as vírgulas delas não quebram
  como argumentos.
- O `LATERAL`, `WITHIN GROUP` e as demais palavras novas são tratados no formatador; a
  caixa de palavras que o lexer não lista (`TIME`, `LOCK`, `MODE`) fica como está.
- Um comentário no fim da linha conta na largura do que cabe, e um comentário antes de
  `)` mantém a indentação.
- `format::format` recebe `FormatOptions { indent, max_line_length, keyword_case,
  lines_between_statements, base_indent }` e `format::map_offset` leva o cursor; o
  `KeywordCase` é o de `sql::complete`.

**App, configuração e vim (seções 6.7 e 6.9)**

- `Action::Format` tem escopo global, como `Run` e `Explain` (o desenho falava em escopo
  do editor): age na aba ativa, e modais e campos de texto recebem a tecla antes.
- `Chord::matches`: um acorde com `SHIFT` e `ALT`/`CTRL` (`Alt+Shift+F`) casa a letra
  maiúscula ou o bit `SHIFT`; `Alt+f` sozinho não é a tecla de formatar. `Chord::label`
  escreve `Shift+`.
- O `max_line_length` do `.editorconfig` é um enum `LineLimit { Unset, Off, Limit(n) }`
  (e não `Option<usize>`), para separar "ausente" de `off`; `line_limit(fallback)` aplica o
  `[format]` do `config.toml`.
- Formatar termina o modo visual e o modo inserção do vim e encerra uma sessão de
  snippet antes de editar; o desfazer restaura o cursor. Uma seleção que termina na
  coluna 0 de uma linha não toca essa linha. Se nenhum statement foi formatado, nada é
  aplicado (a mensagem diz "nada a formatar" ou "já está formatado").
- Formatar um trecho (seleção, `==`, `=ip`, `=j`, `<leader>f` no visual) cuja primeira
  linha começa dentro de uma string, identificador entre aspas, comentário ou corpo `$$`
  é **recusado**: nada muda, nenhum passo de undo é criado e a barra de status diz "a
  seleção começa dentro de uma string ou comentário: nada foi formatado". Lido do zero a
  partir dali, o interior do literal seria tomado por SQL e reescrito, o que fere a regra
  de que formatar nunca muda tokens (§6.6.4); o trecho não é alargado. O estado vem do
  cache de tokens (`TokenCache::line_start_state`). Só a primeira linha conta: um trecho
  que termina dentro de um literal aberto o mantém como um token verbatim. O arquivo
  inteiro não é afetado. Mudança de comportamento da revisão final.
- O cursor depois do `=` do vim **fica onde estava** (sobre o mesmo token, como na
  formatação do app), em vez de ir para o começo do intervalo como no vim. `<leader>f`,
  `<leader>e` e `<leader>E` não são mudanças para o `.`; só o `=` é. `3==` na última
  linha falha como `3dd`.

**Resolvido deste marco nas pendências antigas (seção 7):** a re-tokenização do buffer
inteiro a cada tecla e o `statement_at` que varria o buffer (M1 "Large files"); o custo
por tecla do autocomplete (M6); a cópia do buffer em `failure_status` (M4); os testes do
editorconfig resolvido de novo no "Salvar como", dos padrões dos consoles e do destaque
(M2, exceto o caminho de falha do backup da sessão e a combinação de tab e caractere
largo com rolagem horizontal). O que ficou para depois está em
`docs/superpowers/plans/2026-12-03-m7-followups.md`; as revisões das Tasks 1 a 8 não
deixaram registro, então esse arquivo pode não ter tudo o que elas apontaram.
