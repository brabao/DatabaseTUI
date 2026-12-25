# SQL→Mongo — Design

Etapa 5 do suporte a MongoDB. O spec principal é `2026-12-12-mongodb-design.md`; este detalha a
seção 8 dele.

## 1. Intenção

Quem conhece SQL e abre um MongoDB quer fazer a primeira pergunta sem aprender o pipeline de
agregação antes. Numa aba de uma conexão MongoDB, um statement que começa com `SELECT` passa a rodar:
o databasetui o traduz para o JavaScript do shell e roda o resultado. Um comando mostra o JavaScript
gerado, que é também como a pessoa aprende o equivalente.

```sql
SELECT p.status, COUNT(*) AS pedidos, SUM(p.total) AS total
FROM pedidos p
JOIN clientes c ON c._id = p.cliente_id
WHERE c.uf = 'SP' AND p.criado_em >= DATE '2026-01-01'
GROUP BY p.status
HAVING COUNT(*) > 10
ORDER BY total DESC
LIMIT 20
```

## 2. Objetivos, não-objetivos, anti-objetivos

Objetivos:

- `SELECT` com `JOIN`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT` e `OFFSET`, na TUI, no CLI,
  no MCP e no agente, no mesmo arquivo em que há JavaScript.
- Realce e autocomplete de SQL nesses statements, com as coleções e os campos do Mongo.
- Plano de execução (`Ctrl+E`, `Alt+E`) de um `SELECT`.
- "Mostrar o JavaScript gerado", numa aba nova.
- Um `SELECT` que não pode ser traduzido diz qual parte e onde, com a posição no texto.

Não-objetivos:

- Escrever em SQL (`INSERT`, `UPDATE`, `DELETE`, DDL): um erro diz qual método do shell usar.
- `WITH`, `UNION`, subqueries, funções de janela, `a::tipo`, uma condição que é só um campo (`WHERE
  ativo`; o erro sugere `ativo = TRUE`), `RIGHT`/`FULL`/`CROSS JOIN`, `NATURAL`, `USING`,
  `SELECT` sem `FROM`, índices de array (`itens[0]`), desmontar um array em linhas. Para isso existe
  o JavaScript, e o comando que mostra a tradução dá o ponto de partida.
- Formatar o SQL e usar parâmetros (`:x`) numa conexão MongoDB.
- Ser um banco SQL. As diferenças que ficam estão em §6.

Anti-objetivos (falha mesmo que funcione):

- **Uma resposta errada em silêncio.** O que não dá para traduzir com o mesmo sentido é recusado, ou
  está na lista de §6 e na documentação.
- **Quebrar um script JavaScript que roda hoje**, ou mudar onde ele é dividido.
- **Um atalho por fora da barreira.** O texto gerado passa pelo mesmo motor e pela mesma barreira
  (§7.8 do spec principal) que um script digitado.

## 3. Onde a tradução acontece

`src/mongo/sql/`, puro, sem I/O:

```rust
/// O que um statement de uma aba MongoDB é.
pub enum Kind { Script, Select, OtherSql(&'static str) }
pub fn kind(statement: &str) -> Kind;

pub struct Translation {
    /// O statement do shell, legível: uma linha por estágio.
    pub js: String,
    /// Os nomes das colunas, quando o SELECT os diz (sem `*`).
    pub columns: Option<Vec<String>>,
    /// Avisos para a pessoa, que vão para o log do statement quando nada foi encontrado (§7).
    pub notes: Vec<Note>,
    /// Os que vão também quando algo foi encontrado, porque as linhas podem estar erradas (§7).
    pub notes_with_rows: Vec<Note>,
    /// Se há uma linha sejam quais forem os documentos (um agregado sem `GROUP BY`).
    pub single_row: bool,
    /// O que as colunas dessa linha dão quando nada foi encontrado: `NULL` ou zero, por posição.
    pub nothing: Vec<(usize, Nothing)>,
}
pub fn translate(statement: &str) -> Result<Translation, SqlError>; // com a posição em bytes
```

A sessão (`MongoSession`) traduz ao receber o statement e entrega o `js` ao motor. Assim TUI, CLI,
MCP e agente ganham o SQL pelo mesmo caminho, e o histórico guarda o que a pessoa escreveu. O texto
gerado é `db.<coleção>.aggregate([...])`, sempre: uma forma só para testar, explicar e mostrar, e com
os estágios na ordem em que o servidor usa índices. Alternativas recusadas: montar o pipeline em BSON
direto (duas rotas para a barreira, e nada para mostrar); gerar `find` quando dá (duas formas para o
mesmo resultado).

## 4. SQL e JavaScript no mesmo texto

Um statement é SQL quando a sua primeira palavra, sem diferenciar maiúsculas, é `SELECT` ou `WITH`
seguida de espaço (ou comentário) e de algo que não faça dela um nome de JavaScript: `select = 1`,
`select.x`, `select(x)` e `with (obj)` continuam JavaScript. `INSERT INTO`, `DELETE FROM`,
`UPDATE <nome> SET`, `CREATE TABLE`, `DROP TABLE`, `ALTER TABLE`, `TRUNCATE TABLE` e `EXPLAIN SELECT`
são reconhecidos só na hora de rodar, para dar o erro certo: nenhum deles é JavaScript válido. Eles não
mudam a divisão nem o realce. Um BOM é um espaço, como para o JavaScript.

- **Um statement SQL vai até o `;`, uma linha em branco** ou o fim do texto, como em toda aba SQL. Uma
  quebra de linha sozinha não o termina, então JavaScript na linha seguinte precisa de um `;` antes.
- JavaScript esquisito, mas válido, que passa a ser lido como SQL, um custo aceito: `select * x`,
  `select -1`, `select (x)` com espaço, `` select `a` `` (um template com a etiqueta `select`; o mesmo
  vale para `` update `a` ``), `select` seguido de `.f()` na outra linha, e `select` sozinho numa linha
  com outro statement na seguinte (`select\ndb.b.find()` é um statement só). Todos exigem uma variável com
  esse nome.
- **Um `--` seguido de espaço ou de outro `-`, ou no fim da linha, onde um statement pode começar** (no começo do texto,
  depois de um `;`, ou como o primeiro código de uma linha, fora de parênteses e com a linha anterior
  completa) **é um comentário até o fim da linha.** Ele termina o statement anterior e não faz parte de
  nenhum. Custo aceito: `x = 5\n-- x` não decrementa mais `x`. `--i`, `i--` e um `--` dentro de parênteses
  ou depois de uma linha incompleta continuam JavaScript.
- Dentro dele valem as regras léxicas do SQL: `'texto'` (`''` é uma aspa), `"nome"` e `` `nome` ``
  para nomes, `--` e `/* */`. Fora dele, as do JavaScript, e o `--` acima.
- A divisão, o statement sob o cursor, o realce e a classificação (`Query`) enxergam os dois. Um
  texto sem SQL é dividido e colorido exatamente como hoje, salvo os custos aceitos acima.

## 5. A tradução

### 5.1 Nomes

- `FROM pedidos p`: o nome da coleção é tudo o que está ali, com pontos (`FROM app.logs`), como no
  `describe`. Para outro database, `use outro` antes. O apelido vale no lugar do nome; sem apelido, o
  qualificador é a última parte do nome.
- `cliente.endereco.cidade` é um caminho. Se a primeira parte é um apelido da consulta, ela é o
  qualificador; senão, é um campo. Com `JOIN`, todo campo precisa de qualificador: não há esquema
  para decidir, e o erro mostra como escrever (`p.total`, `p.endereco.cidade`). Um nome sozinho só é aceito num
  `ORDER BY` ou num `GROUP BY`, quando é o de uma coluna.
- **O que uma mensagem dessas manda escrever é sempre aceito naquele lugar**, com aspas quando o nome precisa
  delas (`"order".total`). O nome de uma coluna que não é só o campo leva à expressão dela: `HAVING total > 10`
  a `SUM(p.total)`, `WHERE cliente = 'Ana'` a `c.nome`, e `n * 2`, com `a.k + 1 AS n`, a `(a.k + 1)`. Quando há
  também um campo com esse nome, ela mostra os dois; quando a expressão é um agregado, num `WHERE` ou num `ON`,
  ela diz para usar o `HAVING`. O nome de uma coleção leva a um campo dela: `COUNT(c)` a `c._id`. Depois de um
  grupo só aparecem os campos que ele tem, ou um agregado (`MAX(p.total)`). Uma expressão com mais de 40
  letras aparece cortada, e uma com um comentário, ou com uma quebra de linha dentro de um texto, não aparece: a
  mensagem só diz para repeti-la.
- O começo de um caminho pode ser um campo ou o nome de uma coluna, e nada diz qual: em `p.cliente.nome AS
  cliente … WHERE cliente.uf = 'SP'`, a mensagem mostra o campo de cada coleção, até três, como para um nome
  sozinho (`p.cliente.uf`, `l.cliente.uf`), e a parte da coluna (`p.cliente.nome.uf`). Num `ON`, a parte de uma
  coluna de uma coleção que só entra depois não aparece.
- Um `GROUP BY` não aceita um valor escrito, então `'x' AS tipo … GROUP BY tipo` manda tirar o nome dali, ou
  escrever o campo (`p.tipo`).
- Duas coleções com o mesmo apelido são um erro; apelidos que só diferem nas maiúsculas são duas
  coleções. O apelido pode ser qualquer nome que serve de campo, também `_id`, `v0` ou só dígitos.
- Nomes diferenciam maiúsculas. Aspas servem para palavras reservadas, espaços e acentos. Um
  qualificador que só difere de um apelido nas maiúsculas é um erro que mostra o apelido: lido como um
  campo, daria zero linhas sem explicação. O nome da coleção como qualificador, quando ela tem um
  apelido (`FROM pedidos p WHERE pedidos.a = 1`), é o mesmo erro.
- Uma parte de um caminho só com dígitos é recusada em todo lugar: num `$match` ela seria a posição de
  um array e, numa expressão, um campo. Um apelido de coluna pode ser só dígitos.
- **Um nome nunca vira um operador.** Cada parte de um caminho, apelido ou qualificador, com aspas ou
  não, é recusada, com a posição, quando é vazia, começa com `$` ou contém `.` ou NUL. Medido:
  `WHERE "$expr" = 5` e `WHERE "$comment" = 'x'` trariam a coleção inteira.
- Um apelido sem `AS` fica na mesma linha da coleção ou da coluna. Assim `FROM a` seguido de
  `db.b.find()` na outra linha é um erro que sugere o `;`, e não a coleção `a` com o apelido `db`.
- A coluna se chama como o apelido, senão como a última parte do caminho, senão como a expressão foi
  escrita (`COUNT(*)`), com cada caminho dentro dela pela sua última parte: `SUM(p.total)` é
  `SUM(total)`. Outro ponto, que um campo não pode ter no nome, vira `_` (`total * 1.1` é `total * 1_1`).
  Assim uma expressão nunca precisa de um apelido para ser aceita. Duas colunas com o mesmo nome são um
  erro que sugere `AS`; um apelido que não serve de campo (`AS "1.5"`, `AS "$x"`) é recusado.
- Uma coluna ao lado de um `*` é sempre gravada, com `null` quando não há valor, e toma o lugar de um
  campo de mesmo nome que veio no `*`. Sem isso, a linha sem par de um `LEFT JOIN` mostraria o campo da
  outra coleção (medido).
- Num `ORDER BY`, um nome que é de uma coluna e de um campo é a coluna, também dentro de uma expressão.
  Um caminho de duas partes ou mais só segue a coluna quando ela é um campo com outro nome (`cliente AS x
  … ORDER BY x.nome`); senão, é o campo do documento: `LOWER(cliente.nome) AS cliente … ORDER BY
  cliente.uf` ordena pelo `uf`. A expressão de uma coluna, escrita de novo, é essa coluna, também
  dentro de outra expressão, e os nomes nela são os que ela tem na coluna: `total - desconto AS total …
  ORDER BY ABS(total - desconto)` ordena pelo valor mostrado, e não desconta duas vezes. Isso é visto antes
  dos nomes, com `*`, grupos e `DISTINCT` também. `a + b + c` é `(a + b) + c`, então `a + b` está nela, e
  `b + c` não; o mesmo vale para `*`, para `||` e para as chaves de um `GROUP BY`.
- Num `WHERE`, um apelido não existe, como em SQL: o nome é lido como campo, com um aviso (§5.4). Num
  `HAVING` também não, e ali é um erro que diz para repetir a expressão, ou escrever `t.x` se é um campo,
  também quando o nome está no `GROUP BY` ou dentro de uma expressão: lido como um campo que não existe, ele não acharia nada, sem
  dizer por quê. Só é o campo quando alguma coluna usa o campo (`LOWER(uf) AS uf … GROUP BY uf HAVING uf =
  'SP'`), dentro de um agregado, ou como `t.uf`. Um nome entre aspas duplas que não é de uma coluna nem
  está no `GROUP BY` é um erro que lembra que um texto vai entre aspas simples.
- Num `GROUP BY`, um nome é o campo, como em SQL, onde ele só é a coluna quando não há esse campo. Aqui não
  há esquema que diga isso, então o nome é o campo quando alguma coluna usa o campo (`LOWER(uf) AS uf …
  GROUP BY uf`), ou quando a coluna com esse nome pode ser calculada a partir das outras chaves: aí a
  resposta é a mesma, exista ele ou não. Em `UPPER(uf) AS estado, UPPER(uf) || '-BR' AS regiao … GROUP BY
  estado, regiao`, `estado` é a coluna, e `regiao`, que se calcula com ela, é o campo. Em qualquer outro
  caso o SQL recusaria o campo, e o nome é a coluna (`YEAR(d) AS ano … GROUP BY ano`). Quando dois nomes
  poderiam ser o campo, mas não os dois (`b AS x, b AS c … GROUP BY c, x`), a resposta depende de qual deles
  existe: é um erro que sugere `t.x`, que é sempre o campo, ou repetir a expressão da coluna.
- Com `JOIN`, o `x` de um `GROUP BY x` seria o campo de alguma das coleções, e não se sabe de qual. Ele é a
  coluna quando ela é esse campo (`c.uf … GROUP BY uf`), ou quando o SQL recusaria o campo. Quando uma
  coluna usa o campo numa expressão (`LOWER(c.uf) AS uf … GROUP BY uf`), falta o qualificador, e o erro mostra o
  campo que ela usa (`c.uf`); quando a coluna
  pode ser calculada a partir das outras chaves, é o erro dos dois nomes. O mesmo nome num `HAVING` é sempre um
  erro.

### 5.2 Ordem dos estágios

| SQL | Estágio |
|---|---|
| `LIMIT 0`, também com `JOIN` ou grupos | `$match` que não acha nada, e nenhuma coleção é lida |
| a parte do `WHERE` só da primeira coleção, ou sem nenhum campo | `$match` |
| com `JOIN`, quando todo `ORDER BY` é por campos da primeira coleção, sem `GROUP BY` nem `DISTINCT` | `$sort` |
| com `JOIN`: guarda o documento sob o apelido | `$replaceWith: {p: "$$ROOT"}` |
| cada `JOIN` | `$lookup` (campos iguais, mais um `pipeline`) e `$unwind` |
| o resto do `WHERE` | `$match` |
| `GROUP BY`, agregados | `$group`, e um `$set` com o tamanho de cada `COUNT(DISTINCT x)` |
| agregados ou `HAVING` sem `GROUP BY`: a linha que há sempre (§5.5) | `$facet` e `$replaceWith` |
| `HAVING` | `$match` |
| `DISTINCT` | `$group` pelas colunas |
| `ORDER BY` por campos | `$sort` |
| `ORDER BY` por expressão | `$replaceWith: {d: "$$ROOT", k0: …}`, `$sort`, `$replaceWith: "$d"` |
| `OFFSET`, `LIMIT` | `$skip`, `$limit` |
| colunas | `$project`, por último, para um `$sort` por campo poder usar índice; `$replaceWith` para `p.*`; nada para o `*` de um `JOIN` |

A parte do `WHERE` que vai antes do `JOIN` é a que o `AND` liga ao resto, com ou sem parênteses:
`p.a = 1 AND (p.b = 2 AND c.d = 3)` são três partes, e as duas primeiras vão antes.

Medido em 6.0 e 8.0: o `$match` antes do `$replaceWith` usa o índice (200 documentos lidos); depois
dele, lê a coleção inteira (20.000). "Os 20 últimos pedidos com o nome do cliente", em 200 mil
documentos com índice: 5 ms com o `$sort` antes do `$replaceWith`, 5,5 s com ele depois (8.0).

**Cada chave do `$group`, a do `DISTINCT` também, é `{$ifNull: [expressão, null]}`.** Com duas chaves, o
servidor separa `null` de ausente (medido: 6 grupos em vez de 3); com uma só, não. As chaves ficam em `_id`
como `k0`, `k1`…, e os agregados ao lado, como `a0`, `a1`…: nenhum nome da pessoa entra no `$group`, e o
`$project` do fim dá os nomes das colunas.

### 5.3 Condições e `NULL`

`NULL` e campo ausente são a mesma coisa para o SQL. Uma condição só vale quando é verdadeira, então
cada comparação é gerada em duas formas, "é verdadeira" e "é falsa", e o `NOT` é levado até elas:

| SQL | é verdadeira | é falsa (sob `NOT`) |
|---|---|---|
| `a = 5` | `{a: 5}` | `{a: {$nin: [5, null]}}` |
| `a <> 5` | `{a: {$nin: [5, null]}}` | `{a: 5}` |
| `a < 5` | `{a: {$lt: 5}}` | `{a: {$gte: 5}}` |
| `a IN (1, 2)` | `{a: {$in: [1, 2]}}` | `{a: {$nin: [1, 2, null]}}` |
| `a BETWEEN 1 AND 5` | `{a: {$gte: 1, $lte: 5}}` | `{$or: [{a: {$lt: 1}}, {a: {$gt: 5}}]}` |
| `a IS NULL` | `{a: null}` | `{a: {$ne: null}}` |
| `a LIKE 'x%'` | `{a: /^x/}` | `{a: {$not: /^x/, $ne: null}}` |

O fim de um `LIKE` é `(?![\s\S])`, e não `$`, que aceitaria uma quebra de linha a mais (medido). Um
caractere qualquer é `[\s\S]`, e não `.` com a opção `s`, que o `mongosh` tira de um literal (medido): o
JavaScript mostrado vale também lá. O padrão é um texto escrito na consulta; `ESCAPE` é recusado, e
`\%`, `\_` e `\\` são os caracteres.

O servidor desiste de uma busca com mais de 200 mil passos. Por isso um `%` no meio do padrão é
`[\s\S]*?`, que dá um passo por caractere até a parte seguinte, menos o que vem antes da parte que
termina o texto: esse é `[\s\S]*`, que acha o fim de uma vez. Num texto que não termina nessa parte ele
voltaria caractere por caractere, então um padrão assim vira duas condições, o fim primeiro: `a LIKE
'x%y'` é `{$and: [{a: /y(?![\s\S])/}, {a: /^x[\s\S]*y(?![\s\S])/}]}`, e sob `NOT` um `$or` das duas
negações. Numa expressão são dois `$regexMatch` num `$and`, com o valor calculado e conferido uma vez.
O servidor segue a ordem escrita (medido em 6.0 e 8.0): com o fim primeiro, um texto de 100 mil letras
`a` responde a `'%a%qual'` em milissegundos, e não em meio minuto.

`a = NULL` nunca é verdadeiro em SQL, e quem escreve isso quer `IS NULL`: é um erro que diz isso. Um
`NULL` dentro de `IN` é tirado da lista; dentro de `NOT IN`, é o mesmo erro.

Uma comparação entre dois campos, ou com uma expressão, vira `$expr` com uma guarda, `{$gt: [valor,
null]}`, no valor de cada lado, e não nos campos dentro dele (`COALESCE(a, 0) > 1`). Sem ela, um campo
ausente é menor que qualquer número (medido: `{$lt: ["$a", 5]}` traz os documentos sem `a`); com
`$ne` no lugar de `$gt`, o ausente passa (medido). Um `BETWEEN` com expressões vira duas comparações, e
um `IN`, um `OR` de igualdades, cada uma com a sua guarda. A guarda não é escrita onde não muda a
resposta: num valor que nunca é `NULL`, e numa igualdade em que um dos lados nunca é. Um valor que
aparece mais de uma vez e não é só um campo fica num `$let`. As partes de um `AND` que são de um campo com
um valor ficam fora do `$expr`, para usarem índice.

Num `CASE a WHEN x THEN …`, `a` é calculado uma vez, e cada `x` só quando nenhum anterior vale, para uma
divisão por zero num `WHEN` que não é preciso não derrubar a consulta. Um `x` com mais de 24 níveis de
JavaScript é calculado antes, para o texto caber no limite do motor.

Um `CASE WHEN` só tem a forma de expressão. Nela, e num `$expr`, `<`, `<=`, `>`, `>=` contra um lado de
tipo conhecido (um valor escrito, `NOW()`, `LENGTH(b)`) conferem também o tipo do outro, e `LIKE`
confere que é um texto: sem isso, `CASE WHEN a > 5` valeria para um texto, que o `WHERE` recusa, e um
`LIKE` num número faria a consulta inteira falhar (medido).

Condição só em `WHERE`, `HAVING`, `ON` e `CASE WHEN`. Como coluna (`SELECT a > 5`) é recusada, com a
sugestão de `CASE`, porque ali "não se sabe" precisaria virar `NULL`.

### 5.4 Valores e expressões

- Textos, `TRUE`, `FALSE`, `NULL`, `DATE '…'`, `TIMESTAMP '…'`, `ObjectId('…')`, `ISODate('…')`,
  `UUID('…')`. Uma data ou um ObjectId malformado é um erro do tradutor, com a posição. As datas vão
  do ano 0000 ao 9999 inteiros, `DATE '9999-12-31'` incluída, que é escrita `new Date("…")` porque o `ISODate`
  do motor termina no dia anterior.
- **Um número é lido e escrito de novo, nunca copiado:** dígitos, com ponto e expoente opcionais. O
  lexer aceita mais que isso, e o JavaScript leria `010` como 8 e `5n` como outro tipo. Um inteiro acima
  de 2^53 vira `NumberLong("…")`, e numa expressão já acima de 32 bits, senão a conta seria feita com
  decimais e perderia os últimos dígitos (medido); acima de 64 bits, é recusado. Um sinal repetido leva
  parênteses.
- `+ - * / %`, `||`, `CASE`, `data ± INTERVAL '7 days'` (ou `INTERVAL 7 DAY`; de segundo a ano), e as
  funções `COALESCE`, `IFNULL`, `NULLIF`, `LOWER`, `UPPER`, `LENGTH`, `TRIM`, `SUBSTRING` (ou `SUBSTR`), `CONCAT`,
  `ABS`, `ROUND`, `CEIL`, `FLOOR`, `YEAR`, `MONTH`, `DAY`, `HOUR`, `EXTRACT(… FROM …)`, `DATE(x)`,
  `DATE_TRUNC`, `NOW`, `CURRENT_DATE`, `CURRENT_TIMESTAMP` e `CAST`. Uma função fora da lista é um erro
  que mostra a lista.
- Com o sentido do SQL, onde o do servidor é outro (medido): `CAST(x AS DATE)` e `DATE(x)` tiram a hora;
  `DATE_TRUNC('week', x)` começa na segunda-feira; `TRIM` tira só espaços. Subtrair um número de uma
  data conhecida (`NOW() - 7`), e somar a ela qualquer coisa que não seja um `INTERVAL` (`NOW() +
  prazo`), é recusado, porque o servidor contaria milissegundos; a mensagem mostra o `INTERVAL`. `CAST`
  para `BOOLEAN` é recusado (todo texto seria verdadeiro), e para um tipo com tamanho (`DECIMAL(10,2)`,
  `VARCHAR(20)`) também, em vez de ignorar o tamanho. Um `SUBSTRING` que começa antes de 1 é recusado
  quando o começo está escrito, e um erro do servidor quando é calculado.
- Uma soma é feita na ordem escrita, da esquerda para a direita, para o arredondamento ser o do SQL. Uma
  com muitas subtrações vira um `$reduce`, que não é mais fundo com mais termos.
- Uma função de um `NULL` dá `NULL`, também onde o servidor daria texto vazio (`$toLower`,
  `$substrCP`) ou erro (`$strLenCP`), medido.
- Todo texto do SQL chega ao JavaScript por um só lugar, que escapa. Numa expressão, um
  texto que começa com `$` vai em `$literal`, senão o servidor o leria como um campo; numa coluna,
  números e booleanos também, senão seriam "incluir" e "excluir" (medido). Num documento de consulta, não:
  lá `$literal` é um erro. Um campo chamado `__proto__` é escrito `["__proto__"]`.
- **Avisos**, que aparecem quando a resposta não tem linhas, ou é a linha única de um agregado sem
  `GROUP BY`, e em alguns lugares também com linhas (§7): um texto de 24 dígitos hexadecimais comparado com `_id` ou com um campo terminado em `_id`
  ("use ObjectId('…')"); um texto em forma de data comparado com um campo ("se o campo é uma data, use
  DATE '…'"), ou com uma expressão que dá uma data; um apelido de coluna usado no `WHERE` ou
  dentro de um agregado (`uf AS e … HAVING MAX(e) = 'SP'`); um nome entre
  aspas duplas comparado com um campo, ou num item de um `IN` (`uf = "SP"`: é um campo; para um texto,
  use aspas simples), mas não um comparado com um valor (`"status" = 'pago'`). No máximo cinco por
  consulta. São os enganos mais comuns, e a resposta vazia não explica nada. O aviso da data (também com
  `MIN` ou `MAX` de um campo) e o do nome entre aspas duplas valem em toda condição, também num `CASE`, num
  `HAVING`, num `GROUP BY` e num `ORDER BY`; os outros dois, no `WHERE` e no `ON`, e o do apelido nos agregados.

### 5.5 Agregados

`COUNT(*)`, `COUNT(x)`, `COUNT(DISTINCT x)`, `SUM`, `AVG`, `MIN`, `MAX`, nas colunas, no `HAVING` e no
`ORDER BY`; o mesmo agregado escrito duas vezes é calculado uma. Coluna fora do `GROUP BY` e de um
agregado é um erro, como em SQL.

Duas expressões são a mesma chave, ou o mesmo agregado, quando dão o mesmo JavaScript: `p.uf` e `uf`,
`YEAR(d)` e `EXTRACT(YEAR FROM d)`. Uma chave pode estar dentro de uma expressão (`YEAR(d) + 1`), e uma
parte de uma chave é dela (`GROUP BY cliente`, coluna `cliente.uf`). Dentro de um agregado, um nome é
sempre um campo do documento. Num `HAVING` e nas colunas valem as regras de `NULL` de §5.3 e §5.4, sobre o
resultado do `$group`; `COUNT` e `SUM` nunca são `NULL`.

`COUNT(x)` conta tudo o que não é `NULL`, também `0`, `''` e `FALSE`. `COUNT(DISTINCT x)` não conta `null`,
que o `$addToSet` guardaria: ele vira `$$REMOVE`. `SUM(DISTINCT x)` e os outros com `DISTINCT` são
recusados, e `SELECT DISTINCT *` também.

São recusados, cada um com o que usar no lugar: um agregado num `WHERE`, num `GROUP BY`, também pela
posição ou pelo apelido, ou dentro de outro; `SELECT *` com `GROUP BY`, `HAVING` ou um agregado; `SUM` e
`AVG` do que se sabe que não é número (`SUM(LOWER(a))`, `SUM(CASE … THEN TRUE END)`), que o servidor
ignoraria; e agrupar por um valor escrito que não é a posição de uma coluna. `GROUP BY 1` é a primeira
coluna, também quando ela é uma constante, que dá um grupo só.

**Sem `GROUP BY` há sempre uma linha.** `SELECT COUNT(*)` de uma coleção vazia dá 0, e `$group` sozinho
não devolve nada (medido). Depois do `$group` vem `{$facet: {r: [{$limit: 1}]}}`, e um `$replaceWith` põe
a linha padrão quando `r` é vazio (`COUNT` e `SUM` 0, os outros `NULL`); funciona numa coleção que não
existe e dentro de uma transação (medido), onde o `$unionWith` não entra. Um `HAVING` sem `GROUP BY` também
faz um grupo só. Ele pode tirar a linha, e um `LIMIT 0` ou um `OFFSET` tiram: nesses casos os avisos de §5.4
só aparecem quando não há linhas.

### 5.6 `JOIN`

`[INNER] JOIN` e `LEFT [OUTER] JOIN`, com uma igualdade no `ON` entre um campo da coleção nova e um de
uma anterior, em qualquer ordem. A primeira igualdade assim é o `localField` e o `foreignField`; sem nenhuma
(só com uma expressão, ou dentro de um `OR`), é um erro que mostra uma. Um `ON` só vê as coleções até a sua,
e não aceita agregado. As outras condições do `ON`, ligadas por `AND`, vão no `pipeline` do `$lookup`: as que
são só da coleção nova, como um filtro; as que citam uma anterior, com `let` e `$expr` (medido em 6.0 e
8.0, junto com `localField`). O sentido é o mesmo no `INNER` e no `LEFT`: elas dizem o que casa, e nunca
tiram uma linha da esquerda de um `LEFT`.

O `let` tem uma variável por coleção citada (`v0`, `v1`…), com o documento inteiro: custa o mesmo que uma por
campo (medido com documentos de 5 KB). O servidor põe o valor dela no lugar do nome e calcula antes tudo o que
só tem constantes, também o que um `$cond` não alcançaria: `LENGTH(p.s)` de um pedido sem `s` derrubava a
consulta (medido em 6.0 e 8.0). Por isso uma expressão com algo que pode falhar vai num `{$let: {vars: {v0:
"$$v0"}, in: …}}`, que ele não calcula antes. Uma comparação simples vai sem ele, porque só assim usa o índice:
com um índice nos dois campos de `a.k = b.k AND a.n = b.n`, 31 ms em vez de 774 (medido).

O `$unwind` vem logo depois do seu `$lookup`. Só assim o servidor não monta o array inteiro, que teria de
caber em 16 MB: uma linha que casa com 20 MB de documentos funciona (medido em 6.0 e 8.0).

O `pipeline` sempre exclui o `null` do lado de lá: sem isso o servidor junta quem não tem o campo com
quem também não tem (medido). O `$lookup` dessa forma usa o índice do campo (medido, 6.0 e 8.0). Sem
índice, ele lê a coleção inteira a cada linha: a documentação diz isso.

`SELECT *` com `JOIN` mostra uma coluna por coleção, com o documento dentro: juntar os campos
esconderia um `_id` atrás do outro. São colunas conhecidas, com o nome dos apelidos, no lugar do `*`, e a do
lado sem par de um `LEFT` é `NULL`; outra coluna com o nome de um apelido é o erro de duas colunas iguais.
`SELECT p.*, c.nome` abre um deles; dois `x.*` são recusados.

### 5.7 `ORDER BY`, `LIMIT`

Por coluna, apelido, posição (`ORDER BY 2`) ou expressão, `ASC` ou `DESC`. Um valor escrito que não é a
posição de uma coluna (`ORDER BY 'nome'`, `ORDER BY 9`) é recusado, porque não ordenaria nada. `NULLS
FIRST` e `NULLS LAST` só são aceitos quando pedem o que o servidor faz: `null` antes no crescente,
depois no decrescente. Uma chave repetida (`ORDER BY a DESC, a`) vale na primeira vez. Com `GROUP BY`,
só por chaves e agregados, também fora da lista, e com `DISTINCT` só por colunas da lista; uma expressão
delas é aceita (`DISTINCT uf … ORDER BY LENGTH(uf)`). Ordenar por uma chave ou por um agregado é um `$sort`
de um campo. `LIMIT n`, `OFFSET m`, os dois em qualquer ordem, uma vez cada, e `LIMIT m, n`;
`LIMIT 0` traz as colunas sem linhas, com `{$match: {_id: {$in: []}}}` (o `$limit` do servidor não
aceita 0), que não lê nada; com grupos ele vai também antes do `$group`, para nada ser lido. Mais de uma chave
de ordenação em que uma é um número inteiro como nome é recusada: um objeto JavaScript mudaria a ordem delas
(medido).

## 6. O que continua diferente do SQL

Vai para a documentação, com exemplos:

- **Arrays.** No `WHERE`, um campo com um valor vale quando algum elemento vale: `tags = 'x'` é "contém
  `x`", e `a < 5` e `NOT (a < 5)` podem valer para o mesmo documento. Entre dois campos, contra uma
  expressão (`tags = LOWER('X')`), numa função e num `CASE`, o array é comparado inteiro. Num `ON`, um
  campo dentro de um array de documentos junta por qualquer elemento, menos quando, na coleção nova, algum
  elemento não tem o campo ou é `null`. Isso vale para a igualdade que faz o `JOIN`; outra condição do `ON` que
  cita uma coleção anterior compara o array inteiro (`p.tags = 'x'` num `ON` não é "contém `x`"). `tags <> 'x'` e `NOT IN` pedem que nenhum elemento seja `'x'`; um `null` dentro do array
  conta como `NULL`; as duas pontas de um `BETWEEN` podem valer por elementos diferentes; e um `ORDER
  BY` olha o menor elemento, ou o maior no `DESC`. Num `GROUP BY`, num `DISTINCT`, em `COUNT`, `MIN` e
  `MAX`, o array é um valor só: `[1, 2]` e `[2, 1]` são dois grupos. `SUM` e `AVG` ignoram um array, então
  `SUM(itens.valor)` é 0 quando `itens` é um array de documentos: use JavaScript, com `$unwind`. Num
  `HAVING` vale a regra dos elementos do `WHERE`: `HAVING MAX(tags) = 'y'` acha o grupo em que o maior é
  `["y"]`.
- Num `ORDER BY`, um nome dentro de uma expressão é a coluna, e em SQL é o campo: `-a AS a … ORDER BY a * 2`
  dá a ordem oposta, e em `YEAR(d) AS d … ORDER BY MONTH(d)` o `d` é um número, e a consulta falha. `t.a` é
  sempre o campo.
- Um `GROUP BY` de um documento inteiro olha a ordem dos campos: `{a: 1, b: 2}` e `{b: 2, a: 1}` são dois
  grupos.
- Valores de tipos diferentes não são iguais: `'10'` não é `10`, e um texto não é uma data. Um valor de
  outro tipo não passa em `a < 5` nem em `NOT (a < 5)`. Entre dois campos de tipos diferentes, `<` e `>`
  seguem a ordem de tipos do MongoDB.
- `LIKE` só vale para textos: um número nunca passa num `LIKE`, e passa num `NOT LIKE`.
- Um `%` entre duas partes do padrão (`'a%b%'`) alcança até 200 mil caracteres (medido: 199.997, em 6.0 e
  8.0). Com a parte seguinte mais longe que isso, ou ausente num texto maior, o `LIKE` não acha o texto, e
  o `NOT LIKE` acha; num `CASE` ou sobre uma função, a consulta falha. Um `%` no começo ou no fim, e o
  último antes da parte que termina o texto (`'a%z'`), não têm limite, termine o texto nela ou não (medido
  com 14 milhões de caracteres).
- `'%a%b%'` é lento num texto de 100 KB ou mais com muitos `a` e nenhum `b` depois: de 1 a 30 segundos por
  documento (medido). `'%a%b%z'` também, num texto que termina em `z` e só não tem o `b`. E `'%a%z'` num
  array em que um elemento termina em `z` e outro, longo, não: com `'%a%qual'` e `["qual", 100 mil letras
  a]`, 38 segundos no 6.0 e 3 milissegundos no 8.0 (medido).
- Num `ORDER BY`, `NULL` vem antes de tudo na ordem crescente e depois de tudo no `DESC`, como no MySQL e no
  SQLite, e ao contrário do PostgreSQL.
- Os textos são ordenados e comparados byte a byte: `Z` vem antes de `a`, e `é` depois de `z`.
- Um `NaN` não passa em `WHERE a < 5`; num `CASE`, entre dois campos, contra uma expressão (`a < 10 / 2`) e
  num `MIN` ou `MAX`, é menor que qualquer número.
- `19.9` não é igual a um `Decimal128` de 19.9: use `CAST(19.9 AS DECIMAL)`.
- Uma função que recebe um tipo que ela não aceita (o `LENGTH` ou o `CONCAT` de um número) faz a consulta
  falhar, e não só aquela linha; `LOWER`, `UPPER` e `SUBSTRING` leem um número ou uma data como texto. Com `JOIN`,
  também numa linha que não teria par: a parte do `WHERE` da primeira coleção é calculada antes. Uma conta só
  de constantes que falha (`1 / 0`) faz a consulta falhar também num ramo de um `CASE` a que nunca se chega.
- `SUM` de nenhum número é 0, e não `NULL`: `SUM(a) IS NULL` nunca vale, e `SUM(a) / COUNT(*)` de nenhuma
  linha é uma divisão por zero (`AVG(a)` dá `NULL`). `SUM` e `AVG` ignoram o que não é número, também `'10'`
  e `TRUE`.
- `MIN` e `MAX` de valores de tipos diferentes seguem a ordem de tipos do MongoDB.
- Os valores de um `COUNT(DISTINCT x)` ficam na memória do servidor: acima de 100 MB num grupo a
  consulta falha. Com textos de 22 letras, isso foi perto de 3 milhões no 8.0, e entre 1,5 e 4 milhões no
  6.0 (medido).
- `/` não arredonda; dividir por zero, também com `%`, é um erro do servidor. `ROUND(2.5)` é 2, o par mais
  próximo. `CAST(3.7 AS INT)` é 3.
- Um inteiro que passa de 64 bits numa conta, ou num `SUM`, vira um decimal, e perde os últimos dígitos.
  Numa soma ou num produto com parênteses, o servidor pode mudar a ordem das contas e, com ela, o último
  dígito.
- Uma data menos outra, e o `CAST` de uma data para `BIGINT`, são milissegundos; o `CAST` de um número
  para uma data também os lê, e não segundos. Um inteiro de 32 bits, escrito (`CAST(1000 AS TIMESTAMP)`)
  ou de um campo, faz a consulta falhar, e `CAST(d AS INT)` também (medido em 6.0 e 8.0): o número é um
  `BIGINT`, e um inteiro pequeno pede `CAST(CAST(n AS BIGINT) AS DATE)`. `NOW() - prazo` conta milissegundos quando `prazo` é um número.
- `EXTRACT(SECOND FROM x)` não tem a fração.
- `CAST(x AS TEXT)` escreve como o servidor: `5.0` vira `5`, e uma data vira `2026-01-31T00:00:00.000Z`.
- `CONCAT(a, b)` é `NULL` quando uma das partes é, como `a || b`; em alguns bancos, o SQLite entre eles, ele
  pula o `NULL`: use `COALESCE(b, '')`.
- `LENGTH` conta caracteres: `LENGTH('ação')` é 4, como no PostgreSQL e no SQLite. O do MySQL conta bytes, e
  dá 6.
- `LOWER` e `UPPER` só mudam letras sem acento.
- Datas e horas sem fuso são UTC. Somar um número a um campo de data soma milissegundos: use `INTERVAL`.
- `SELECT *, x AS s` troca o campo `s` do documento.
- Um campo ou uma coleção que não existe não é um erro: dá `NULL` ou nenhuma linha.
- `LIKE` diferencia maiúsculas (`ILIKE` não).

## 7. Na interface

- **Resultado:** a mesma grade. Quando o `SELECT` diz as colunas, elas aparecem na ordem dele, também
  com zero linhas, e um campo ausente é `NULL`; hoje uma coluna só apareceria no primeiro documento que a
  tem. Como as colunas saem antes das linhas, o tipo de uma cujo primeiro valor vem depois dos 100 primeiros
  documentos é `null`.
- **Avisos com linhas:** um nome entre aspas duplas e uma data escrita como texto têm o aviso com linhas ou
  sem quando a comparação não é uma parte ligada por `AND` do `WHERE` ou do `ON` de um `JOIN` interno. Nessas
  partes, uma linha encontrada prova que a comparação foi lida como a pessoa queria, menos num `<>` (ou `!=`): uma
  data é sempre diferente de um texto, e as linhas vêm por isso mesmo. Por isso o `<>` conta como um `NOT … =`, e
  tem o aviso com linhas também numa parte de um `AND`. Num `OR`, num `NOT`, num `IN` com outros valores, num
  `CASE`, num `NULLIF`, no `ON` de um `LEFT JOIN`, num `HAVING`, num `GROUP BY` e num `ORDER BY` a linha não prova
  nada: elas vêm, e podem estar erradas. O aviso diz "se", porque o campo pode mesmo guardar textos: quem guarda
  datas como texto vê, num `<>`, num `CASE` ou num `OR`, um aviso que não vale para ele. O contrário seria um número
  errado em silêncio.
- **Os outros avisos:** vão para o log depois das linhas, e só quando o `SELECT` não encontrou nada: com zero linhas,
  ou na linha única de um agregado sem `GROUP BY` quando cada coluna de `nothing` tem o valor de "nada
  encontrado" (`COUNT` e `SUM` 0, os outros `NULL`, e o que se calcula deles). Sem nenhuma coluna que diga, não
  há aviso: a linha pode ser uma resposta certa. Um `NULL` ou uma soma 0 de documentos encontrados é igual a
  "nada encontrado", por isso o aviso diz "se". Na TUI, ficam abaixo das linhas da grade; quando não cabem, a
  última linha termina com `…` e a tecla que mostra tudo.
- **Variáveis da sessão:** o texto gerado não cria nem muda nenhuma, e não vê as que um script chamou de
  `ObjectId`, `ISODate`, `NumberLong`, `UUID` ou `Date`. Só o `db` é o da sessão, que `use` muda.
- **Outro SQL:** `INSERT INTO`, `UPDATE`, `DELETE FROM`, `CREATE`/`DROP`/`ALTER`/`TRUNCATE TABLE` e
  `EXPLAIN SELECT` são um erro que diz o que usar, igual em toda parte, e nada vai ao servidor. `SELECT` sozinho
  na linha é um nome do JavaScript; o erro do motor ganha uma dica. Também ganha uma o erro de sintaxe de um
  `SELECT` sem espaço depois (`SELECT(a) FROM b`) e o de outro SQL que §4 não lista (`TRUNCATE c`, `CREATE INDEX`,
  `DESCRIBE c`, `USE loja`, `SHOW TABLES`), de uma parte que uma linha em branco separou do seu `SELECT`
  (`WHERE a = 1`), de um `SELECT` entre parênteses e de um comentário com `#`.
- **SQL de outros bancos:** uma função, uma palavra ou um sinal que outros bancos têm (`ISNULL`, `TOP 10`,
  `REGEXP`, `->>`) é um erro que diz o que escrever aqui. A tabela está em `words.rs` (`ELSEWHERE`), e um teste
  traduz cada sugestão. `information_schema` e `pg_catalog` num `FROM` são coleções; sem linhas, um aviso diz
  como listar as coleções.
- **Mostrar o JavaScript gerado:** comando na paleta, para o statement sob o cursor. Abre uma aba nova
  na mesma conexão, com o texto traduzido, e não roda nada. Fora de um `SELECT`, diz por quê.
- **Autocomplete:** o de SQL, com o que a tradução aceita: palavras, as funções de §5.4, coleções,
  campos. Os campos vêm da mesma amostra da etapa 4, com as mesmas regras (uma vez por coleção e
  conexão, só coleções da lista). Sem sugestões de `JOIN` por chave estrangeira.
- **Explain:** o plano do pipeline gerado, pelo caminho de um `aggregate` digitado.
- **Erro:** a mensagem diz a parte que não foi aceita e o cursor vai até ela. Um erro do servidor fica como
  o servidor o escreveu, e só o de uma função de textos que recebeu outro tipo, reconhecido pelo código dele,
  ganha uma dica (`CAST(… AS TEXT)`); um do motor sobre o texto gerado diz que o `SELECT` não pôde ser
  executado, sem posição.
- **CLI, MCP e agente:** nada a ligar. A descrição da ferramenta do MCP e a ajuda do CLI dizem que
  `SELECT` funciona. O prompt do agente não muda: ele escreve JavaScript melhor do que SQL traduzido.

## 8. Testes

- Tabelas de casos no tradutor (SQL → JS), com snapshot do texto gerado para as consultas da
  documentação.
- Propriedades: nenhum texto faz o tradutor entrar em pânico ou recursão sem fim; todo JS gerado é
  aceito pelo motor e só contém estágios de leitura; um texto sem SQL é dividido e colorido como
  antes.
- **O mesmo `SELECT` no SQLite e no MongoDB 6.0 e 8.0**, com as mesmas linhas, `NULL` e campos
  ausentes incluídos: as respostas são iguais, fora o que §6 lista. É a prova de §5.3.
- Fluxo da TUI, CLI e MCP; barreira somente leitura com um `SELECT`.

## 9. Decisões

Todas tomadas pelo arquiteto, por delegação do mantenedor.

1. **Traduzir para o texto do shell, na sessão** (§3). Custo: uma análise de JavaScript a mais.
2. **Sempre `aggregate`** (§3). Custo: um `SELECT` simples fica um pouco mais longo que um `find`.
3. **Um statement SQL termina no `;` ou numa linha em branco** (§4), como nas abas SQL. Custo: esquecer o
   `;` antes de um statement JavaScript na linha seguinte dá um erro de SQL; a mensagem sugere o `;`.
4. **Recusar em vez de aproximar** (§2). Custo: consultas que outra ferramenta aceitaria com um sentido
   quase igual.
5. **Campo ausente é `NULL`** e as condições seguem a lógica do SQL (§5.3). Custo: JavaScript gerado
   mais longo do que alguém escreveria à mão (`$nin: [5, null]`).
6. **`SELECT *` com `JOIN` mostra um documento por coleção** (§5.6). Custo: quem quer as colunas lado a
   lado precisa citá-las.
7. **Pontos no `FROM` são parte do nome da coleção** (§5.1). Custo: `outro_db.colecao` não lê o outro
   database; dá zero linhas. A sessão não conhece a lista de databases sem perguntar ao servidor, então não há
   aviso; a documentação explica.
8. **O agente continua em JavaScript** (§7). Custo: nenhum para quem lê a resposta.
9. **Nenhuma crate nova:** o parser é escrito à mão sobre o lexer de SQL que já existe. `sqlparser`
   aceita muito mais do que traduziríamos, não dá sugestões nossas nos erros e acrescenta tamanho.
   Custo: cerca de mil linhas de parser para manter.
10. **Arredondamento, acentos e fuso ficam como no servidor** (§6), em vez de imitar um dos bancos SQL,
    que diferem entre si. Custo: `ROUND(2.5)` surpreende quem vem do MySQL.
