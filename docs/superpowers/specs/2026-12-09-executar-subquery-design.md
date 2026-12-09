# Executar parte do statement (subquery / CTE) — Design

Data: 2026-12-09
Status: aprovado pelo usuário em 2026-12-09 ("pode seguir todo o plano"), com as decisões da seção 5.

## 1. Intenção

No DataGrip, com o cursor dentro de uma subquery ou de um CTE, o Run pergunta qual parte
executar: o statement inteiro ou um dos trechos aninhados em que o cursor está. Isso serve
para depurar uma query grande por partes sem selecionar o trecho à mão. O usuário quer o
mesmo comportamento no DatabaseTUI, "exatamente igual ao DataGrip".

Hoje `F5`/`Ctrl+Enter` executa a seleção ou o statement sob o cursor
(`statements_to_run`, `src/app/exec.rs`). A divisão em statements é léxica (`;` e linha em
branco, `src/sql/statement.rs`) e não enxerga parênteses.

## 2. Objetivos, não objetivos e anti-objetivos

**Objetivos**

1. Sem seleção, com o cursor dentro de um trecho aninhado, o Run (e o Explain / Explain
   Analyze) oferece as partes que contêm o cursor: o statement inteiro e cada subquery ou
   corpo de CTE aninhado em volta do cursor.
2. **Texto literal** (decisão do usuário): a parte escolhida roda exatamente como está
   escrita. Um CTE que usa outro CTE, ou uma subquery correlacionada, falha no banco; o
   operador resolve. Nada é reescrito nem completado.
3. Configuração com três modos, como o DataGrip:
   - `ask` (padrão): abre o popup quando há mais de uma parte;
   - `smallest`: roda a parte mais interna, sem perguntar;
   - `largest`: roda o statement inteiro, sem perguntar. É o comportamento de antes e é
     como se desliga o recurso (a documentação diz isso).
4. No popup, a parte em foco fica destacada no editor enquanto se navega.

**Não objetivos**

- Reescrever a parte para que rode sozinha (incluir os CTEs anteriores, por exemplo).
  Proposta do Claude, recusada pelo usuário.
- Um parser SQL completo. Basta casar parênteses sobre os tokens que o lexer já produz.
- Partes que não estão entre parênteses: um ramo de `UNION`, o `SELECT` de um
  `INSERT … SELECT`, uma condição do `WHERE`.
- O agente de IA e o "enviar statement para a IA": continuam usando o statement inteiro.
- Uma tecla nova. O Run de sempre é que pergunta (abordagem A).

**Anti-objetivos**

- Popup quando há só uma parte possível: o Run fica exatamente como hoje.
- Popup quando há seleção: a seleção sempre vence, como hoje.
- Perguntar de novo, na mesma execução, depois de uma confirmação (produção, ANALYZE,
  parâmetros, transação aberta).
- Rodar algo diferente do que o editor destacou.

## 3. Abordagens consideradas

- **A. Popup no próprio Run (escolhida pelo usuário).** É o fluxo do DataGrip, e
  `largest` devolve o comportamento antigo a quem não quiser o recurso.
- **B. Uma tecla separada, "Executar subquery".** Não mexe no Run, mas é uma tecla a mais
  e foge do DataGrip.
- **C. "Expandir seleção"** até o próximo parêntese, depois o Run de sempre. É o mais
  barato, mas são dois passos. No vim, `vi(` + `F5` já faz isso hoje.

O usuário sugeriu um quarto valor, `none`, para desligar. O Claude apontou que `largest`
já é exatamente o comportamento de antes e propôs ficar com três valores. Se o usuário
preferir, `none` entra como sinônimo de `largest`.

## 4. Como funciona

### 4.1 Encontrar as partes

Uma função nova em `src/sql/` recebe o texto do statement (o que `statement_at` já
devolve), os tokens e a posição do cursor, e devolve as partes que contêm o cursor, da mais
interna para a mais externa. A última é sempre o statement inteiro.

Uma **parte** é:

- **Subquery:** um grupo `( … )` cujo primeiro token significativo depois do `(` é
  `SELECT`, `WITH` ou `VALUES`. A parte é o texto entre os parênteses, sem os parênteses e
  sem espaços nas pontas.
- **Corpo de CTE:** o grupo `( … )` de `nome [ (colunas) ] AS [ [NOT] MATERIALIZED ] ( … )`
  na lista do `WITH`, qualquer que seja o primeiro token (o PostgreSQL aceita
  `INSERT/UPDATE/DELETE … RETURNING` ali). O rótulo leva o nome do CTE. Para o cursor
  contar como dentro desse CTE, ele pode estar no nome ou entre os parênteses.

Cursor sobre o próprio `(` ou `)` conta como dentro do grupo. Parênteses dentro de strings
e comentários são ignorados, porque o trabalho é feito sobre os tokens do lexer. Grupos de
outros tipos (`IN (1,2)`, chamadas de função, listas de colunas) não viram parte, mas
podem conter uma, como em `IN (SELECT …)`.

### 4.2 Popup

```
┌ Executar ──────────────────────────────────┐
│ ▸ (SELECT max(x) FROM t)                   │
│   b: SELECT … FROM a JOIN …                │
│   WITH a AS (…), b AS (…) SELECT … FROM b  │
└────────────────────────────────────────────┘
```

- Um modal novo (`Modal::RunPart`, ou o nome que couber), no mesmo padrão do
  `ConnectionPicker`.
- O título é "Executar", ou "Explain" / "Explain Analyze" conforme o que chamou o popup.
- Ordem: da parte mais interna para o statement inteiro. O foco começa na mais interna.
  Essa ordem é escolha do Claude: a documentação do DataGrip não pôde ser lida desta
  sessão.
- Cada linha é o texto da parte em uma linha, com os espaços colapsados e truncado com `…`
  na largura do popup. Um CTE vem com `nome: ` na frente.
- Teclas: `↑`/`↓` (e `k`/`j`) movem, `Enter` executa, `Esc` cancela sem mensagem de erro.
  Um clique numa linha escolhe e executa, como nos outros pickers.
- Enquanto o popup está aberto, o editor destaca o intervalo da linha em foco, com o
  mesmo estilo da seleção.

### 4.3 Fluxo do Run

`statements_to_run` passa a ter três resultados: a seleção, o statement sob o cursor, ou
"perguntar". O "perguntar" acontece com `ask` e duas ou mais partes.

- Com `ask` e várias partes, o popup abre e `run_active` para. A escolha volta a
  `run_active`, com o mesmo `RunKind`, carregando a parte escolhida no `RunConsent`:
  o texto da parte e o seu offset no buffer.
- O `RunConsent` leva a parte escolhida por toda a cadeia de confirmações
  (parâmetros, produção, ANALYZE, transação aberta). Assim, nenhuma confirmação faz o
  popup abrir de novo.
- A parte só vale se o buffer ainda tiver aquele texto naquele offset, mesmo critério do
  `error_cursor`. Se o texto mudou, o Run recomeça do zero.
- Depois da escolha, tudo segue como hoje para um statement só: parâmetros,
  confirmações, envio ao worker, Output. O offset da parte entra no lugar do offset do
  statement, então o "ir para o erro" e a posição do erro apontam para o lugar certo.
- `smallest` usa direto a parte mais interna, e `largest`, o statement inteiro.

Todos os gatilhos do Run passam por `run_active` (`F5`, `Ctrl+Enter`, `<leader>r` do vim,
o botão de executar, a paleta) e ganham o comportamento de uma vez. O mesmo vale para o
Explain e o Explain Analyze.

### 4.4 Configuração

Uma chave nova no `config.toml`:

```toml
[execution]
inside_statement = "ask"   # "ask" | "smallest" | "largest"
```

- O nome da tabela e da chave é escolha do Claude.
- Um valor inválido avisa e fica no padrão, sem descartar o resto do arquivo. Hoje só o
  `[ai]` é lido assim, a partir da tabela TOML crua em `Settings::read_with_warnings`; as
  tabelas lidas direto pelo serde (`[format]`, `[completion]`) descartam o arquivo inteiro
  quando têm um valor ruim. Por isso `[execution]` deve ser lida como o `[ai]`.

### 4.5 Textos e documentação

- Novas mensagens em pt-BR e en no `src/i18n.rs`: título do popup e o aviso de valor
  inválido.
- Guia do editor (pt-BR e en): uma seção "Executar parte do statement".
- Referência de configuração (pt-BR e en): `[execution]`, explicando que `largest`
  desliga o recurso.
- CHANGELOG: uma linha.

## 5. Decisões do Claude (o usuário pode corrigir)

- O popup lista da parte mais interna para a mais externa, com o foco na mais interna.
- O cursor no nome de um CTE conta como dentro do corpo desse CTE.
- Só viram parte os grupos que começam com `SELECT`, `WITH` ou `VALUES`, mais os corpos
  de CTE.
- O Explain e o Explain Analyze usam o mesmo popup e a mesma configuração.
- Nomes: `[execution] inside_statement`; título do popup "Executar".
- Uma parte com o mesmo texto do statement inteiro (por exemplo, um statement que é só
  `(SELECT 1)`) aparece uma vez só. Se depois disso sobrar uma parte, não há popup.
- Um grupo que abre com outro `(`, como `((SELECT 1) UNION (SELECT 2))`, não vira parte;
  os grupos de dentro viram.
- O editor não rola para mostrar a parte em foco: o cursor está sempre dentro dela, então
  ela já aparece, ao menos em parte, onde o usuário está olhando.
- `none` não existe; `largest` é o "desligado".

## 6. Limitações conhecidas

- As mesmas da divisão léxica: um corpo com `;` ou com linha em branco quebra o statement
  antes de este recurso ver o texto.
- Parênteses desbalanceados (texto sendo digitado): os grupos sem fechamento não viram
  parte, e o restante funciona.

## 7. Testes

- Unidade (busca de partes): subquery em `FROM`, `WHERE … IN (SELECT …)` e `EXISTS`;
  CTE simples, CTE com lista de colunas, `MATERIALIZED`; `WITH` aninhado em subquery;
  cursor em `(`, `)` e no nome do CTE; parênteses em string e comentário; `IN (1,2)` e
  chamadas de função que não viram parte; texto desbalanceado.
- App:
  - `ask` abre o popup só com duas ou mais partes;
  - a seleção vence;
  - `smallest` e `largest`;
  - `Enter` roda o texto exato;
  - `Esc` não roda nada;
  - a escolha atravessa as confirmações de parâmetros e de produção sem o popup abrir de
    novo;
  - o offset do erro aponta para a parte;
  - o editor destaca a linha em foco.
- Snapshot do popup.
