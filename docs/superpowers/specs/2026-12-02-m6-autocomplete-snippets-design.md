# M6 — Autocomplete e snippets — Design

Data: 2026-12-02
Status: implementado (M6 concluído em 2026-12-03). As emendas feitas durante a implementação estão na seção 10; onde o texto acima diz outra coisa, vale a seção 10.
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§7.8, 7.9, 8)
Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` (linha M6)
Pendências incluídas: itens de `2026-11-28-m1-followups.md` (seção M6),
`2026-12-01-m4-followups.md` e `2026-12-02-m5-followups.md` (mapa na seção 7).

## 1. Intenção

Quem escreve SQL o dia inteiro num cliente como o DataGrip não digita nomes de
tabela e coluna: escolhe numa lista que já sabe onde o cursor está. Depois de
`FROM` vêm tabelas, depois de `o.` vêm as colunas de `orders`, e depois de `JOIN`
vem a cláusula inteira com o `ON` já preenchido pelas chaves estrangeiras. Hoje o
`dbtui` não sugere nada. O M6 traz esse autocomplete e os snippets
(abreviações que expandem para SQL com campos a preencher).

O usuário que motivou o marco escreve SQL contra PostgreSQL e MySQL, alguns via
túnel SSH, usa o modo vim e quer um autocomplete **parecido com o do DataGrip**.
O projeto é open source: o comportamento padrão precisa ser o que a maioria de
quem vem do DataGrip, do VS Code ou do vim espera, sem surpresas, e o
autocomplete nunca pode atrapalhar quem só quer digitar.

O usuário delegou as decisões técnicas e de experiência ao arquiteto do projeto
(este documento). A única escolha de uso discutida (as teclas no insert do vim)
também foi delegada, com o pedido de pensar em quem mais vai usar.

## 2. Objetivos

1. **Lista de sugestões ciente do contexto**, aberta sozinha enquanto se digita
   e com `Ctrl+Space`, nos dois esquemas de teclado. O que aparece depende do
   ponto da query (§6.3): tabelas depois de `FROM`/`JOIN`/`UPDATE`/`INTO`,
   colunas depois de `alias.`, colunas das tabelas da query no `SELECT`,
   `WHERE`, `ON`, `GROUP BY`, `ORDER BY`, `SET` e na lista de colunas do
   `INSERT`, além de palavras-chave e funções.
2. **Escopo real da query**: aliases, tabelas citadas antes **ou depois** do
   cursor (o `FROM` costuma vir depois do `SELECT` que se está escrevendo),
   subqueries com alias, CTEs (`WITH x AS (…)`) com as colunas derivadas da sua
   lista de seleção, um nível de escopo por parênteses.
3. **Sugestões de JOIN pelas FKs**, nos dois sentidos, como primeiras opções
   depois de `JOIN`: `customers c ON c.id = o.customer_id`, com alias gerado,
   `ON` preenchido (FKs compostas com `AND`) e schema qualificado quando
   preciso. Depois de `JOIN x ON`, as condições das FKs entre `x` e as tabelas
   já citadas.
4. **Busca aproximada** (`custid` → `customer_id`) com os caracteres
   encontrados destacados, e ordem que favorece o contexto (alias e tabelas da
   query antes do resto).
5. **Metadados carregados em lote e em segundo plano**, compartilhados entre
   abas e com a árvore Databases: tabelas, colunas e FKs do schema atual com
   uma consulta de cada tipo, outros schemas sob demanda. Recarga pelo
   comando da paleta e automática depois de DDL bem-sucedido.
6. **Snippets** embutidos e do usuário (`snippets.toml`), na mesma lista,
   marcados como snippet, com placeholders `${1:tabela}`, `${2}`, `$0` e
   espelhos (o mesmo número em dois lugares), navegáveis com `Tab` e
   `Shift+Tab`.
7. **Nunca atrapalhar**: digitar não espera metadados, uma carga implícita
   nunca abre pergunta de senha ou SSH, e a lista nunca aparece dentro de
   string ou comentário.
8. **Pendências** escolhidas na seção 7.

## 3. Não-objetivos (M6)

- Cache de metadados em disco (abrir instantâneo em schemas enormes). A
  arquitetura não impede: o cache em memória é a única fonte que o autocomplete
  lê.
- Rotinas do usuário (funções e procedures do catálogo). Funções embutidas de
  cada dialeto entram, como lista estática.
- Expandir `*` em lista de colunas, completar valores de dados (`WHERE status =
  '…'`), parâmetros de função, documentação ao lado da lista, ordenação
  aprendida com o uso.
- Variáveis de snippet (`$TM_SELECTED_TEXT`, `$CLIPBOARD`), escolhas
  (`${1|a,b|}`), transformações por regex.
- Teclas remapeáveis para a lista (M8 traz o remapeamento geral).
- `search_path`, `ATTACH` e `USE` feitos **dentro** da sessão da aba não
  mudam os metadados (ver §6.2 e a seção "Limitações" do README).
- Re-tokenização incremental do editor (continua no M8).

## 4. Anti-objetivos (falhas mesmo que funcione)

- **Digitação travando**: calcular a lista não pode atrasar a tecla. O
  orçamento é de **5 ms** por cálculo num schema de 10 mil tabelas com 20
  colunas cada (build de release, teste de desempenho no CI só em modo
  `--ignored`, rodado na verificação manual).
- **Modal surgindo enquanto se digita**: só ações explícitas (escolher a
  conexão da aba, `Ctrl+Space`, "Recarregar metadados") podem levar a uma
  pergunta de senha, passphrase ou fingerprint.
- **`Enter` engolido**: com a lista fechada, `Enter` é sempre quebra de linha;
  a lista nunca abre sozinha numa posição onde o texto digitado já é igual ao
  único item (nada a completar).
- **Texto errado inserido**: nome que precisa de aspas sai entre aspas do
  dialeto; aceitar um item substitui exatamente o prefixo digitado.
- **`.` e `u` do vim quebrados**: aceitar um item ou expandir um snippet dentro
  de um insert faz parte daquele insert para `.` e para `u`.
- **Lista no meio do caminho**: dentro de string, comentário, número ou
  identificador entre aspas não terminado, nada abre sozinho.

## 5. Abordagens consideradas

**Análise de contexto**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Analisador próprio sobre o lexer de `crate::sql`** | tolera SQL incompleto (o caso normal ao digitar); escopo por parênteses, aliases e CTEs; sem dependência; testável por tabela | regras nossas para manter | **escolhida** |
| B) `sqlparser` (AST completa) | árvore exata | falha em SQL incompleto, justamente onde o autocomplete trabalha | descartada |
| C) tree-sitter-sql | tolerante a erros | dependência em C; lacunas de dialeto PG/MySQL; mapear o CST para contextos custa o mesmo que A | descartada |

**Carga de metadados**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Lote por schema, no worker de metadados** | uma consulta por tipo (tabelas, colunas, FKs); `c.` não espera rede; colunas sugeridas mesmo antes do `FROM` | transfere o schema todo (poucos MB para 5 mil tabelas) | **escolhida** |
| B) Uma tabela por vez, quando a query a cita | transfere pouco | cada `alias.` espera uma ida ao servidor (lenta via túnel); nada antes do `FROM` | descartada |
| C) A + cache em disco | abre instantâneo | invalidação, nomes de schema em disco, mais código | depois do M6 (§3) |

**Busca aproximada**: o módulo `crate::fuzzy` que o projeto já tem (paleta,
filtros da árvore e dos arquivos, busca do Output), estendido, em vez de uma
crate nova (`nucleo-matcher` foi considerado). Uma busca só no app inteiro
mantém o comportamento igual em todo lugar e não traz dependência. O módulo
ganha as posições encontradas (para o destaque), bônus de início de palavra
também em camelCase, e uma variante sem alocação por candidato para o laço
quente do autocomplete. A ordem final é nossa (§6.4).

**Teclas no insert do vim**: estilo DataGrip/IdeaVim (`Enter` aceita, o
primeiro `Esc` fecha a lista) em vez do estilo nativo do vim (`Ctrl+N`
escrevendo o item no texto, `Ctrl+Y`/`Ctrl+E`). O usuário pediu a experiência
do DataGrip e delegou; as teclas nativas do vim também funcionam (§6.6).

## 6. Desenho

### 6.1 Visão geral

```
 tecla no editor ──► Completion (app) ──► sql::complete::analyze(texto, cursor, dialeto)
                         │                       │  Context { kind, prefix, scope }
                         │                       ▼
                         │            complete::candidates(ctx, MetadataView, snippets)
                         │                       │  Vec<Item> já ordenada
                         ▼                       ▼
                   Popup (ui) ◄──────── crate::fuzzy + ranking   
                         │
       Enter/Tab ───────►┴──► Edit { range, text, cursor | SnippetSession }

 aba ganha conexão ──► App::ensure_completion_metadata(key) ──► worker de metadados
                                                       (SearchPath, Tables, Columns, ForeignKeys)
                                     MetadataCache ◄── respostas com geração
```

Módulos novos:

- `src/sql/complete/` — puro, sem UI e sem E/S:
  - `context.rs`: o analisador (§6.3);
  - `candidates.rs`: monta os itens a partir do contexto, do cache e dos
    snippets (§6.4);
  - `joins.rs`: cláusulas de JOIN e condições de `ON` pelas FKs (§6.5);
  - `alias.rs`: geração de alias;
  - `dialect.rs`: palavras-chave e funções embutidas por dialeto, regras de
    aspas;
  - `rank.rs`: o matcher e a ordenação.
- `src/snippets/`: o formato (`parse.rs`, placeholders), os embutidos e a
  leitura de `snippets.toml` (`store.rs`).
- `src/editor/completion.rs` e `src/editor/snippet.rs`: o estado da lista
  aberta numa aba e a sessão de snippet (placeholders vivos no buffer).
- `src/ui/completion_popup.rs`: o widget.
- `src/app/completion.rs`: liga tudo: teclas, gatilhos, metadados.

O núcleo (`sql::complete`) lê metadados por um trait `MetadataView`
(implementado pelo `MetadataCache` para uma `MetaKey`), para ser testado com
dados em memória e sem app.

### 6.2 Metadados para o autocomplete

**Novos pedidos ao worker** (`MetadataRequest`/`MetadataResponse` e métodos
novos no trait `Session`, com implementação nos três drivers):

| Pedido | Resposta | PostgreSQL | MySQL/MariaDB | SQLite |
|---|---|---|---|---|
| `SearchPath` | schemas onde nomes sem schema são procurados, em ordem | `current_schemas(false)` | o database atual da sessão (`DATABASE()`), ou nenhum | `main`, `temp` e os anexados, na ordem do SQLite |
| `Columns { schema }` | colunas de todas as tabelas e views do schema: `(tabela, ColumnInfo)` em ordem | uma consulta em `pg_attribute` + `pg_class` (as mesmas colunas do `COLUMNS_SQL`, filtradas pelo schema) | `information_schema.COLUMNS` (+ `KEY_COLUMN_USAGE` para a PK) | `sqlite_schema` × `pragma_table_xinfo(name, schema)` numa consulta |

`Tables` e `ForeignKeys` já existem e já são por schema.

- **PostgreSQL**: partições (`relispartition`) saem da lista de tabelas **do
  autocomplete** (continuam na árvore). Quem consulta por SQL usa o pai, e um
  schema com partições diárias teria milhares de itens repetidos. Para isso o
  `TableInfo` ganha `partition_of: Option<String>` (sempre `None` nos outros
  bancos). A consulta de `Columns` do PG também deixa as partições de fora
  (as colunas são as do pai).
- **SQLite**: a FK para a PK implícita (`REFERENCES pais` sem coluna) passa a
  ter as colunas da chave primária da tabela pai, em ordem; na árvore isso
  também corrige a coluna de destino vazia (pendência do M1). Sem PK
  declarada, o destino é `rowid`.

**Qual schema é carregado.** Para a `MetaKey` da aba (conexão + database):
primeiro `SearchPath`; depois, para **cada schema do search path** (no PG o
`public` e os do `search_path` do papel; no MySQL o database atual; no SQLite
`main` e os anexados), `Tables`, `Columns` e `ForeignKeys`. A lista de schemas
(`Schemas`) também é carregada, para sugerir nomes de schema. Os outros
schemas são carregados quando o texto os cita (`outro.` em posição de tabela,
ou `outro.tabela` no escopo) — e no MySQL, onde schema = database, isso vale
para `outro_db.tabela`. Uma aba MySQL sem database escolhido tem search path
vazio: em posição de tabela a lista oferece os databases (como schemas), e
`db.` carrega aquele.

No MySQL, o database atual é o da **aba** (`session_database` ou o
`database` escolhido), não o do worker de metadados: o pedido de
`SearchPath` no MySQL é respondido do lado do app, sem ida ao servidor. No PG
e no SQLite o search path do worker é o que vale; um `SET search_path` ou um
`ATTACH` feito na aba não muda os metadados (limitação documentada).

**Quando a carga começa (gatilhos):**

| Gatilho | Pode perguntar senha/SSH? |
|---|---|
| A aba ganha uma conexão/database pelo seletor (ação explícita) | sim |
| `Ctrl+Space` sem metadados prontos | sim |
| "Recarregar metadados" (paleta) | sim |
| A sessão da aba conectou (`Connected`) | não precisa: a senha já está na memória/keyring |
| Aba restaurada ao abrir o app, aba ativada, primeira tecla no editor | **não** |

Uma carga implícita usa um `ConnectContext` silencioso
(`interactive: false`):

- a senha do banco vem da memória ou do keyring e, se faltar, a carga para
  com o estado `NeedsLogin` em vez de abrir o diálogo de senha;
- numa conexão com túnel, ela **só usa um túnel já estabelecido**
  (`Tunnels::lease_existing`); sem túnel pronto, para em `NeedsLogin` sem
  começar um. Isso é obrigatório, não só educado: o túnel em
  estabelecimento pergunta pelo `Prompter` de quem o começou, então uma carga
  silenciosa que começasse o túnel faria as perguntas da aba que chegasse
  depois serem recusadas;
- um pedido interativo (a árvore, o seletor, `Ctrl+Space`) nunca vai para um
  worker silencioso que ainda está conectando: o app fecha o silencioso e abre
  um interativo, reenviando o que estava pendente.

 O próximo gatilho que pode perguntar (ou a sessão da aba
conectar) recomeça a carga. Com `NeedsLogin`, a lista mostra uma linha
`metadados: Ctrl+Space para conectar` no rodapé.

**Estado por chave.** O `MetadataCache` ganha, por `MetaKey`:

- `generation: u64`, incrementada a cada recarga (`clear`/`clear_conn`
  incrementam em vez de esquecer a chave). Todo pedido enviado leva a geração
  do momento (`SessionCommand::LoadMetadata` passa a carregar `(generation,
  request)`, ecoada em `SessionEvent::Metadata`), e `apply` descarta respostas
  de geração mais antiga (pendência do M1);
- o estado de carga de cada schema (`Pending`, `Loaded`, `Failed(msg)`,
  `NeedsLogin`), que o autocomplete mostra no rodapé da lista e a árvore
  ignora;
- índices construídos ao receber `Columns`/`Tables`/`ForeignKeys` (nome →
  tabela, sem diferenciar maiúsculas onde o banco não diferencia, FKs por
  tabela de origem e de destino), para que o autocomplete não varra listas a
  cada tecla.

A árvore continua usando `Table` (descrição com índices) ao abrir um nó de
tabela; quando `Columns` do schema já chegou, as colunas da árvore vêm dele e
o pedido `Table` só traz índices e FKs (mesma resposta, sem consulta extra de
colunas — detalhe para o plano, desde que a árvore não mude visualmente).

**Recarga automática depois de DDL.** Quando uma aba termina com sucesso um
statement `StatementKind::Ddl`, os schemas carregados da `MetaKey` da aba são
marcados como velhos e recarregados (nova geração), sem fechar o worker e sem
apagar o que já está no cache até a resposta nova chegar (a lista continua
funcionando com os dados antigos). Não tenta descobrir qual tabela mudou: o
lote por schema é barato. Em modo manual de transação, o DDL de PG que ainda
não foi confirmado não é visto pelo worker de metadados; a recarga também
acontece depois de `Commit`, se houve DDL na transação.

**"Recarregar metadados"** (paleta, e `r` na árvore como hoje): mesma ação
para a chave da aba ativa ou do nó selecionado; fecha o worker e recomeça,
como o `reload_metadata` atual, agora com geração.

### 6.3 Contexto: o analisador

`sql::complete::analyze(text, cursor, dialect) -> Context`. Entrada: o texto
do **statement sob o cursor** (o mesmo delimitador do executar, §7.7 do spec
geral) e o cursor relativo a ele. Usa os tokens do lexer existente, nunca
falha e não aloca o texto inteiro do buffer.

Passos:

1. **Prefixo**: o identificador (com ou sem aspas) que termina no cursor, e o
   caminho qualificado antes dele (`a.b.` → `["a", "b"]`). Cursor dentro de
   string, comentário, número ou identificador entre aspas aberto → contexto
   `None` (nada sugerido).
2. **Estrutura**: um passe sobre todos os tokens do statement monta uma
   árvore leve de níveis por parênteses. Em cada nível, as cláusulas (`SELECT`,
   `FROM`, `JOIN … ON`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`,
   `INSERT INTO t (…)`, `VALUES`, `UPDATE t SET`, `DELETE FROM`, `RETURNING`,
   `WITH x AS (…)`) e as **referências de tabela**: `[schema.]tabela [AS]
   alias`, subquery `(…) [AS] alias`, nome de CTE.
3. **Escopo** no cursor: as referências do nível do cursor e dos níveis que o
   envolvem (subquery correlacionada vê a de fora), as CTEs do `WITH` do
   statement, e no `ORDER BY` os aliases da lista de seleção.
4. **Colunas derivadas** de CTE e subquery: da lista de seleção, nome
   explícito (`AS x`) ou o último identificador de uma expressão simples
   (`o.id` → `id`); `*` e `t.*` expandem para as colunas conhecidas das tabelas
   correspondentes; uma expressão sem nome é ignorada. A lista de colunas de
   uma CTE (`WITH x(a, b) AS`) vence.
5. **Tipo de contexto** pela cláusula e pelo token anterior:

| `ContextKind` | Quando | Sugere |
|---|---|---|
| `TableName { schema }` | depois de `FROM`, `JOIN`, `UPDATE`, `INTO`, `TABLE`, `DESCRIBE`/`DESC`, `TRUNCATE [TABLE]`, `,` numa lista de `FROM` | tabelas e views (do schema dado ou do search path), CTEs, schemas; depois de `JOIN`, também cláusulas de JOIN (§6.5) |
| `ColumnOf { qualifier }` | `qualificador.` numa posição de expressão | colunas da tabela/alias/CTE/subquery que o qualificador resolve; se resolve um schema, as tabelas dele |
| `Expression` | lista do `SELECT`, `WHERE`, `ON`, `HAVING`, `GROUP BY`, `ORDER BY`, `SET`, `RETURNING`, argumentos de função | colunas das tabelas do escopo, aliases e nomes de tabela do escopo, funções, palavras-chave; depois de `ON`, também as condições de FK (§6.5) |
| `InsertColumns { table }` | dentro de `INSERT INTO t (…)` | colunas de `t` |
| `Keyword` | início de statement, depois de uma referência de tabela completa (`FROM t |` → `WHERE`, `JOIN`, `GROUP BY`…) | palavras-chave que cabem ali + snippets |
| `None` | dentro de string/comentário, depois de `AS` (nome novo), número | nada |

Uma lista de colunas sem nenhuma tabela no escopo (o `SELECT` antes de existir
`FROM`) sugere colunas de todas as tabelas do search path, com a tabela ao
lado, **só a partir de 2 caracteres digitados** e abaixo de palavras-chave e
funções.

O analisador é testado por tabela: SQL com `|` marcando o cursor → contexto
esperado (tipo, prefixo, escopo), nos quatro dialetos.

### 6.4 Itens, busca e ordem

`Item { label, kind, detail, insert: Insertion, match_positions }`, com
`kind` em `Keyword`, `Function`, `Schema`, `Table`, `View`, `Column`, `Alias`,
`Join`, `Snippet`. O `detail` é o tipo e a tabela da coluna, `view`, a
descrição do snippet, etc.

**Inserção**:

- substitui o prefixo digitado (no `Tab`, também o resto do identificador
  depois do cursor: `cust|omer` + `Tab` em `customer_id` não deixa `omer`);
- nomes que precisam de aspas no dialeto (maiúsculas no PG, palavra
  reservada, caractere fora de `[a-z0-9_]`, começo por dígito) saem com as
  aspas do dialeto (`"Pedido"`, `` `order` ``); se o usuário já abriu aspas,
  completa dentro delas;
- colunas: sem qualificador quando o nome é único no escopo; com o alias
  (`o.id`) quando duas tabelas do escopo têm a coluna;
- funções: `nome()` com o cursor entre os parênteses;
- palavras-chave: na caixa do prefixo digitado (`sel` → `select`, `SEL` →
  `SELECT`, vazio → maiúsculas), configurável por `keyword_case`;
- snippets: expandem (§6.7).

**Busca e ordem.** O `crate::fuzzy` filtra os candidatos pelo prefixo
(vazio = todos do contexto) e dá uma pontuação. A ordem final é por:

1. faixa de contexto: JOIN/condição de FK → alias e colunas das tabelas do
   escopo → tabelas do search path → snippets → funções → palavras-chave →
   o resto (outros schemas, colunas de fora do escopo);
2. dentro da faixa, prefixo exato (sem diferenciar caixa) antes de busca
   aproximada, depois a pontuação do matcher;
3. desempate: nome mais curto, depois ordem alfabética.

Com prefixo vazio só a faixa e a ordem alfabética contam. No máximo 200 itens
são mantidos; a lista mostra 10 por vez com rolagem.

**Desempenho**: os candidatos de cada faixa vêm dos índices do cache (§6.2),
não de varreduras; o matcher roda sobre no máximo o que a faixa oferece; o
orçamento do §4 é medido por um teste `#[ignore]` com 10 mil tabelas × 20
colunas.

### 6.5 JOIN e condições de `ON`

**Depois de `JOIN`** (qualquer tipo: `LEFT`, `INNER`, `CROSS`…), para cada
tabela `T` do escopo do nível atual, com alias `a` (ou o próprio nome), e
cada FK entre `T` e outra tabela `X` em qualquer sentido (inclusive
`X = T`, auto-relacionamento), gera:

```
X x ON x.<cols de X> = a.<cols de T>   (FK composta: … AND …)
```

- **Alias** (`alias.rs`): iniciais das palavras do nome (`order_items` →
  `oi`, `Customer` → `c`, `customerAddress` → `ca`); se colide com um alias
  do statement, com uma palavra-chave (`as`, `on`, `in`, `is`, `or`, `to`,
  `do`, `by`…) ou com um nome de tabela do escopo, acrescenta a próxima
  letra da última palavra e, por fim, um número (`c`, `cu`, `c2`).
- `X` vem qualificado com o schema quando não está no primeiro schema do
  search path que o resolve; nomes com aspas quando preciso (§6.4).
- Ordem: FKs da tabela citada por último primeiro (é a que a pessoa acabou de
  escrever), depois as das outras; FKs "de T para X" (o `customer_id` de
  `orders`) antes de "de X para T".
- Se a FK cita colunas que o cache não conhece (FK de outro schema não
  carregado), a cláusula sai assim mesmo: as FKs trazem os nomes das colunas.

**Depois de `JOIN X x ON`**, as condições de FK entre `x` e as outras tabelas
do escopo, no mesmo formato, como primeiras opções em `Expression`.

### 6.6 Lista na tela e teclas

```
 SELECT o.id, c.na█
 FROM orders o
 JOIN customers c ON c.id = o.customer_id
     ╭────────────────────────────────────────╮
     │ c name          varchar     customers  │
     │ c nickname      varchar     customers  │
     │ f nanvl()       function               │
     ╰────────────────────────── 1/3 ─────────╯
```

- Abaixo do cursor, ou acima se não couber; largura entre 30 e 60 colunas,
  dentro da área do editor; borda arredondada no tema; letra do tipo colorida
  à esquerda (ASCII: `k` palavra-chave, `f` função, `s` schema, `t` tabela,
  `v` view, `c` coluna, `a` alias, `j` JOIN, `+` snippet), os
  caracteres encontrados em destaque, `detail` alinhado à direita em cor
  apagada.
- Rodapé: posição (`1/3`) e, quando houver, o estado dos metadados
  (`carregando…`, `metadados: Ctrl+Space para conectar`, `metadados: erro`).
- Lista vazia não aparece (exceto depois de `Ctrl+Space`, que mostra
  `nenhuma sugestão` por um instante).

**Abrir**:

- automático: depois de digitar um caractere de identificador ou `.` no
  insert (vim) ou no editor (padrão), quando há contexto e há itens, após um
  atraso de **60 ms** sem outra tecla (`[completion] auto_open_delay_ms`,
  `auto_open = false` desliga). Colar texto, desfazer e movimentos não abrem;
- manual: `Ctrl+Space` (também `Ctrl+@`, que é o mesmo byte em muitos
  terminais); no vim, no insert. Com a lista fechada, `Ctrl+N`/`Ctrl+P` no
  insert do vim também abrem (o equivalente do vim).

**Com a lista aberta** (padrão e insert do vim):

| Tecla | Efeito |
|---|---|
| `↓` `↑`, `Ctrl+N` `Ctrl+P` | anda na lista (dá a volta) |
| `PageDown` `PageUp` | anda 10 |
| `Enter`, `Ctrl+Y` | aceita (insere no lugar do prefixo) |
| `Tab` | aceita substituindo também o resto do identificador; num snippet, expande |
| `Esc`, `Ctrl+E` | fecha a lista (no vim, continua no insert; o próximo `Esc` sai) |
| continuar digitando | filtra; um caractere que não é de identificador fecha a lista e é digitado normalmente |
| `←` `→`, `Home`/`End`, clique | fecha e move |

Enquanto a lista está aberta, `Ctrl+P` e `Ctrl+E` são dela (com a lista
fechada, continuam sendo a paleta e o futuro EXPLAIN). Sair do modo insert,
trocar de aba, o foco sair do editor ou abrir um modal fecham a lista.

No vim, aceitar um item é uma edição do insert em andamento: `.` repete o
texto final inserido, e `u` desfaz o insert inteiro como hoje (o vim nunca vê
o item como algo separado). No esquema padrão, aceitar é um passo de desfazer
próprio.

### 6.7 Snippets

**Formato** (`snippets.toml` em `config_dir`, ao lado de `config.toml`):

```toml
[[snippet]]
prefix = "selw"
description = "SELECT … WHERE"
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
# opcional: só nestes dialetos ("postgres", "mysql", "sqlite")
dialects = ["postgres", "mysql"]
```

- Sintaxe de placeholder: `$N`, `${N}`, `${N:padrão}` (o padrão pode conter
  outros placeholders), `$0` (posição final; sem ele, o fim do snippet).
  Escapes `\$`, `\}`, `\\`. O mesmo `N` em mais de um lugar é **espelho**: o
  que se digita no primeiro aparece nos outros.
- Erro de sintaxe ou de TOML: o arquivo inteiro é ignorado, os embutidos
  continuam, e um aviso aparece no Output com a linha (mesmo canal dos avisos
  da seção 7).
- Um `prefix` do usuário igual a um embutido **substitui** o embutido.
- Lido ao abrir o app e pelo comando "Recarregar snippets" da paleta; a
  leitura é síncrona e pequena (arquivo de config, como o `config.toml`).

**Embutidos** (todos com `dialects` vazio, valem em qualquer banco):
`sel` (`SELECT * FROM table`), `selw`, `selc` (`SELECT count(*) FROM`), `cnt`
(`SELECT count(*) FROM … WHERE …`), `ins` (`INSERT INTO t (cols) VALUES
(…)`), `upd` (`UPDATE … SET … WHERE …`), `del` (`DELETE FROM … WHERE …`),
`cte` (`WITH x AS (…) SELECT …`), `join` e `ljoin` (`JOIN t ON …`), `grp`
(`GROUP BY` com `count(*)`), `ord`, `case`. O texto exato fica para o plano;
o README lista todos.

**Expansão**: pela lista (`Tab` ou `Enter` num item snippet) ou digitando o
prefixo exato e `Tab` com a lista fechada (como os live templates do
DataGrip). As linhas a partir da segunda recebem a indentação da linha do
cursor; `\t` no corpo vira a indentação da aba (`.editorconfig`).

**Sessão de snippet** (`editor::snippet::Session`, por aba):

- guarda as faixas de cada placeholder como marcas que acompanham as edições
  do buffer (inserções e remoções antes, dentro e depois de cada faixa);
- ao expandir, seleciona o padrão do primeiro placeholder; digitar substitui o
  padrão (no vim, isso acontece em modo insert: o texto fica marcado e a
  primeira tecla o troca, sem precisar de um "select mode");
- `Tab` vai ao próximo placeholder, `Shift+Tab` ao anterior; no último (ou
  em `$0`), `Tab` encerra a sessão e deixa o cursor em `$0`;
- com a lista aberta, `Tab` é da lista (aceita o item); a sessão continua;
- encerra também: `Esc` (no vim, sair do insert; no padrão, `Esc` com a lista
  fechada), cursor indo para fora da área do snippet, desfazer além da
  expansão, trocar de aba;
- espelhos: uma edição dentro do placeholder ativo é copiada para os
  espelhos;
- os placeholders ativos aparecem com fundo sutil do tema; o ativo, com
  sublinhado.

**`Tab` sem lista nem sessão** segue como hoje (indentação), exceto quando o
texto antes do cursor é exatamente um prefixo de snippet (aí expande).

### 6.8 Configuração

```toml
[completion]
auto_open = true            # abre sozinho enquanto digita
auto_open_delay_ms = 60     # 0 a 1000
keyword_case = "preserve"   # "preserve" (caixa do que foi digitado), "upper", "lower"
```

Valor inválido segue a regra atual do `config.toml`: tudo volta ao padrão com
aviso.

### 6.9 Erros e mensagens

- Falha ao carregar metadados para o autocomplete: o schema fica `Failed`, o
  rodapé da lista diz `metadados: erro`, e a mensagem vai **uma vez** ao
  Output (não à barra de status, que é apagada pela próxima tecla).
- `NeedsLogin`: só o rodapé, sem mensagem (não é erro).
- Todos os textos via i18n (`en` e `pt-BR`).

### 6.10 Testes

- Unitários, por tabela:
  - `context`: SQL com `|` → contexto (os quatro dialetos; subqueries, CTEs,
    `FROM` depois do cursor, aspas, comentários, strings, `INSERT`, `UPDATE`,
    `ON`);
  - `joins` e `alias`: FKs nos dois sentidos, compostas, auto-relacionamento,
    colisão de alias, qualificação de schema;
  - `rank`: ordem por faixa, prefixo exato, desempate; `custid` →
    `customer_id`;
  - inserção: aspas por dialeto, `Tab` substituindo o resto, caixa de
    palavra-chave, qualificação de coluna ambígua;
  - `snippets`: parser (escapes, aninhados, espelhos, erros com linha),
    leitura do arquivo, sobreposição dos embutidos;
  - sessão de snippet: marcas acompanhando edições, `Tab`/`Shift+Tab`,
    espelhos, encerramentos, indentação;
  - `MetadataCache`: geração descartando resposta velha; estado por schema.
- App (com o driver falso): gatilhos e "nunca pergunta" na carga implícita;
  recarga depois de DDL e de `Commit`; teclas da lista nos dois esquemas;
  `.`/`u` do vim depois de aceitar e de expandir; lista fechando ao trocar de
  aba/foco.
- Snapshots: lista abaixo e acima do cursor, rodapé de estado, largura
  estreita (80×24), placeholders destacados.
- Integração (Docker, `DBTUI_IT=1`): `SearchPath` e `Columns` nos três bancos
  de rede, nas versões mínima e mais recente; FKs compostas e entre schemas
  (PG); partições fora da lista (PG); FK para PK implícita (SQLite, teste
  normal).
- Desempenho: o teste `#[ignore]` do §6.4.

### 6.11 Documentação

- README (en e pt-BR): seção "Autocomplete e snippets" (teclas, gatilhos,
  configuração `[completion]`, formato do `snippets.toml`, lista dos
  embutidos) e as limitações novas (`SET search_path`/`ATTACH`/`USE` na aba).
- `docs/ARCHITECTURE.md`: `sql::complete`, o fluxo de metadados com geração e
  os gatilhos, a sessão de snippet.
- `CHANGELOG.md`.
- Rustdoc em todo item público.

## 7. Pendências incluídas

| Pendência | Origem | Onde |
|---|---|---|
| Geração no `MetadataCache` | M1 | §6.2 |
| FK para PK implícita (SQLite) | M1 | §6.2 |
| Criar a pasta do socket e descobrir o uid só quando houver conexão SSH (`Tunnels::new`, `SshEnv::from_process`) | M5 "Startup" | task própria: a limpeza de sobras vira a primeira etapa do primeiro `lease`; o uid vem de `/proc/self` no Linux (também pendência do M5) e de `getuid` via `std::os::unix` (`MetadataExt` de um arquivo nosso, como hoje) só quando pedido |
| Avisos de login do túnel no Output | M5 "UI" | §6.9: entrada nova no Output do tipo **aviso** (status `Warning`, sem SQL, com conexão e texto), persistida como as outras. Os avisos de versão do servidor (`server_warnings`) vão para o mesmo lugar; a barra de status continua mostrando um resumo curto |
| `scripts/it.sh` sem `--build`; `ssh-bastion`/`ssh-inner` com o mesmo `build`+`image` | M5 "Tooling" | task de manutenção |
| `sha2 0.11.2` yanked no `Cargo.lock` | M5 "Tooling" | task de manutenção |
| Testes do ramo `Unknown` de metadados nos drivers de rede | M4 "Tests to add" | junto dos pedidos novos (§6.2) |

Ficam nos arquivos de follow-ups (não tocam o M6): segredos, `known_hosts`,
`ssh_config`, autenticação, túnel, formulário de conexão, o resto dos drivers
(`bytea`, savepoint fixo, **FKs herdadas por partições** — o autocomplete
passa a esconder partições, então não precisa delas —, defaults de coluna,
`COPY stdin`), `ServerVersion` público, `db::testing` atrás de feature (M8),
re-tokenização de arquivos grandes (M8), histórico e Output não relacionados.

## 8. Decisões tomadas pelo arquiteto

- Analisador próprio sobre o lexer; sem parser completo (§5).
- Metadados em lote por schema no worker de metadados (conexão separada), não
  na sessão da aba: a aba fica livre para queries longas e a transação manual
  da aba não é tocada.
- Só o search path é carregado de saída; outros schemas sob demanda.
- Partições escondidas no autocomplete do PG.
- Cargas implícitas nunca perguntam (senha, passphrase, fingerprint, 2FA).
- Recarga automática depois de DDL (e de `Commit` de transação com DDL).
- `crate::fuzzy` (já do projeto, estendido) para a busca aproximada; ordem
  por faixas nossa.
- Teclas no estilo DataGrip/IdeaVim, com `Ctrl+N`/`Ctrl+P`/`Ctrl+Y`/`Ctrl+E`
  também; `Esc` fecha só a lista.
- Abertura automática com 60 ms de atraso; colunas de todas as tabelas antes
  do `FROM` só a partir de 2 caracteres.
- Palavras-chave na caixa do que foi digitado (configurável).
- Colunas qualificadas só quando ambíguas; funções com `()`.
- Alias gerado só nas cláusulas de JOIN (completar uma tabela no `FROM` não
  acrescenta alias, como o padrão do DataGrip).
- Snippets no formato TextMate com espelhos; prefixo exato + `Tab` expande; o
  do usuário substitui o embutido de mesmo prefixo.
- Avisos de túnel e de versão do servidor como entradas do Output.

## 9. Deixado para o plano

Os nomes exatos de tipos e funções, as consultas SQL de `Columns` e
`SearchPath` em cada banco, a lista de palavras-chave e funções embutidas por
dialeto, o texto exato dos snippets embutidos,
como a sessão de snippet acompanha as edições do `Buffer` (marcas no próprio
buffer ou ajuste pelas edições que ele registra), como o vim registra a
inserção de um item para o `.`, a migração do histórico para entradas de
aviso, os textos pt-BR/en e a ordem e a divisão das tasks.

## 10. Emendas da implementação

O que mudou em relação ao desenho acima, na ordem em que apareceu. O código e o
README valem sobre o texto das seções anteriores.

**Teclas e edição**

- `Ctrl+P` com a lista fechada abre a paleta no esquema padrão e no modo normal do
  vim. No insert do vim, `Ctrl+N`/`Ctrl+P` abrem e andam na lista (como no vim), então
  a paleta é `Esc` e depois `Ctrl+P`. A ajuda (`F12`) e as tabelas do README dizem isso
  (`COMPLETION_HELP` em `app::keys`, checado pelos testes `readme_shortcuts*`).
- Prefixo de snippet + `Tab` só expande onde snippets são oferecidos: início de
  statement e posições de palavra-chave, não dentro de nome de coluna ou tabela.
- Um snippet do usuário com `dialects = [...]` substitui o embutido de mesmo prefixo só
  nesses dialetos. Espelhos (`$1` usado duas vezes) copiam o texto do primeiro `$1` com
  padrão, mesmo que ele venha depois no corpo.
- A sessão de snippet segura um grupo de desfazer nos dois esquemas; uma área que termina
  à esquerda encerra a sessão quando se digita além do fim do snippet.
- Vim: a gravação do `.` passou de `Vec<KeyEvent>` para `Vec<RecKey>` (`Key` ou
  `Edit { before, after, text, cursor }`). Durante uma sessão de snippet as teclas não
  são gravadas; no fim um `Edit` grava o texto final.

**Busca e ordem (seção 6.4)**

- A busca usa `crate::fuzzy` estendido (`Matcher` que reaproveita buffers, posições
  encontradas, camelCase como início de palavra), não `nucleo-matcher`.
- Ordem final: 1 JOINs por FK; 2 aliases e colunas das tabelas da consulta; 3 tabelas do
  search path; 4 snippets; 5 funções; 6 palavras-chave; 7 outras colunas. As colunas de
  todas as tabelas exigem 2 caracteres (1 com `Ctrl+Space`) e casam por início de palavra
  sobre nomes já normalizados, para caber nos 5 ms num catálogo grande.
- Coluna ambígua entre tabelas da consulta entra como `alias.coluna`. Nomes que precisam de
  aspas são citados por dialeto, com palavras reservadas por dialeto (`dialect::reserved`);
  no MySQL a lista é a união do MySQL 8.4 com a do MariaDB.

**Metadados (seção 6.2)**

- Em vez de um trait, o núcleo recebe `metadata::Catalog<'a>` (cache, chave e search path
  efetivo, com índices montados na chegada das respostas).
- A geração viaja em `SessionCommand::LoadMetadata { generation, request }` e em
  `SessionEvent::Metadata { generation, request, result }`; o worker só ecoa o número.
- Carga silenciosa: `ConnectContext` ganha `interactive`. Com `false`, uma conexão com `ssh`
  usa `Tunnels::lease_existing` (erro `SshError::NotEstablished`, sem abrir túnel), e
  senha ausente vira `NeedsLogin`. A carga silenciosa pode ler o keyring do sistema ao
  abrir o app, então um keyring bloqueado pode mostrar o pedido de desbloqueio do SO.
- `Ctrl+Space` e a ação da paleta carregam de forma interativa e registram a falha de
  conexão no Output uma vez por geração. A carga disparada pelo seletor de conexão não
  registra: a sessão da aba já mostra o erro.
- Há uma só ação "Recarregar metadados": do editor recarrega a aba ativa sem tocar na
  árvore; da árvore, o nó selecionado.
- Depois de um DDL com sucesso os metadados recarregam: depois do Commit no modo manual
  (inclusive `COMMIT`/`END` digitado) e na hora no MySQL/MariaDB, onde o DDL confirma
  sozinho.
- Conexões de fundo só do autocomplete fecham quando nenhuma aba aberta usa a chave.
- No MySQL o search path é a database da aba (`session_database`, senão a escolhida); uma
  aba sem database lista as databases.

**Avisos e textos**

- `RunStatus::Warning` (gravado como `"warning"`; um binário antigo lê como `ok`), entrada
  `kind = Other`, `tab_key = None`: aparece no Output com o filtro "todas". Carrega os
  avisos do `snippets.toml`, das cargas de metadados e do login de um túnel novo.
- As descrições dos snippets são traduzidas ao abrir o app; o idioma não muda em execução.
- Textos novos: rodapé da lista (`carregando…`, `metadados: Ctrl+Space para conectar`,
  `metadados: erro`, `nenhuma sugestão`), ações da paleta (`Recarregar metadados`,
  `Recarregar snippets`), avisos (`snippets.toml linha {line}: {msg}`, `metadados de
  {schema}: {msg}`) e o erro SSH `o túnel SSH não está aberto`, além das linhas da seção
  Autocomplete da ajuda.

**Resolvido deste marco nas pendências antigas (seção 7):** o contador de geração do
`MetadataCache`; a FK para a chave primária implícita do SQLite; os avisos de login de
túnel no Output; a pasta de sockets SSH criada de forma preguiçosa. O que ficou para
depois está em `docs/superpowers/plans/2026-12-03-m6-followups.md`.
