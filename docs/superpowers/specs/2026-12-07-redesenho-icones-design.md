# Redesenho: ícones, tooltips e barra de status limpa — Design

Data: 2026-12-07
Status: aprovado pelo usuário (2026-12-07), com as propostas da seção 14.
Base: botões clicáveis (`docs/superpowers/specs/2026-12-07-botoes-clicaveis-design.md`),
já implementados no branch `claude/gifted-keller-i2cesd`.
Origem: mockups em PNG revisados com o usuário, um a um, antes de qualquer código.

## 1. Intenção

Os botões clicáveis resolveram o "não sei que tecla aperto", mas a tela ficou
**carregada**. Nas palavras do usuário: "o sistema ficou beeeem carregado com os ícones e
textos", e "os ícones na parte inferior do painel ficaram confusos".

Hoje cada botão traz ícone, nome e tecla entre colchetes (`[▶ Run F5][■ Stop F9]…`).
Eles ficam na borda de baixo dos painéis. A barra de status repete a ajuda duas vezes e
corta a própria dica (`F5 / C…`). A conexão aparece três vezes: na aba
(`[shop/dbtui] revenue.sql`), na borda do editor e no rótulo de baixo.

O redesenho deixa a tela limpa sem perder nada do que os botões ensinavam:

- **O botão vira só ícone.** O nome, a tecla e uma frase de explicação aparecem num
  **tooltip** quando o mouse para em cima.
- **Os ícones sobem** para a borda de cima de cada painel, perto do título. A borda de
  baixo fica limpa.
- **Cada informação aparece num lugar só.**
  - A conexão fica na borda do editor, com o ícone do banco.
  - O resumo da execução fica no rodapé.
  - O modo do agente fica no botão de modo.
- **Uns poucos ícones** dão cor à árvore e às abas: o ícone do banco, os bancos, os
  schemas e os arquivos.

## 2. Objetivos, não objetivos e anti-objetivos

**Objetivos**

1. Todos os botões dos painéis, da barra de status e da barra de busca viram
   **ícone + tooltip**, conforme o mapa da seção 7.
2. Os botões ficam na **borda de cima** de cada painel, e a borda de baixo fica limpa.
3. A **aba** mostra só o arquivo. O **cabeçalho do editor** mostra ícone do banco,
   conexão/banco (clicável) e os botões.
4. **Contagem e tempos saem do título** do Result (linhas, ms, Plan, Running). Eles vão
   para o lado esquerdo da **barra de status**, que fica fixo enquanto houver resultado.
5. Uma chave `icons = "emoji" | "nerd" | "none"` no `config.toml`, com **`emoji` por
   padrão**.
6. Funciona em 80x24 e em 120x40, nos três conjuntos de ícones.

**Não objetivos**

- Ações novas. Todo botão continua disparando uma `Action` que já existe, pelo mesmo
  `App::dispatch`.
- Mudar os **diálogos**. Os rodapés `[Salvar] [Cancelar]` continuam com texto, porque
  num diálogo a palavra é a resposta (decisão minha, seção 11).
- Temas novos ou mudança de cores.
- Tooltip pelo teclado. Quem usa teclado continua tendo a ajuda (`F12`/`?`) e a paleta
  (`Ctrl+P`), que já listam tudo com as teclas.

**Anti-objetivos** (falha mesmo que funcione)

- Trocar a poluição por **mistério**: um ícone que ninguém entende e sem tooltip. Todo
  ícone tem tooltip, sem exceção.
- **Piscar ou gastar CPU** com o mouse parado ou passando por cima. O redesenho só pode
  acontecer quando o alvo sob o mouse muda (seção 6.3).
- **Esconder perigo.** A conexão de produção continua marcada em vermelho na aba e no
  cabeçalho, e a transação aberta do agente continua sempre à vista (seção 8).
- Quebrar o alinhamento da grade num terminal que desenha emoji com outra largura. Para
  isso existe `icons = "none"`.

## 3. Decisões do usuário (dos mockups)

| Tema | Decisão |
|---|---|
| Estilo do botão | "Versão A": só ícone, tooltip flutuante com nome, tecla e descrição |
| Posição | Borda de cima, na frente/depois do título; borda de baixo limpa |
| Aba | Só o nome do arquivo (sem `[conn/db]`) |
| Cabeçalho do editor | Ícone do banco + `conexão/banco` clicável (F6) + botões; sai o rótulo `[shop/dbtui]` de baixo |
| Ícones de banco | Emoji por padrão (🐘 PostgreSQL, 🐬 MySQL, 🦭 MariaDB, 🪶 SQLite); logos Nerd Font como opção |
| "Um pouco de ícones" | Árvore: ícone do banco nas conexões, 🛢️ nos bancos, 📁/📂 nos schemas, 📄 nos arquivos; tabelas sem ícone |
| Barra de status | Opção 2: à esquerda a mensagem/dica; à direita só ícones `▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ?` |
| Título do Result | Sem "7 rows · 14 ms": o rodapé já mostra |
| Ícones do Result | Opção B, agrupada: `⧉ ⎘  ⌕  ⊡ ⬚  ⤓` |
| `icons = "nerd"` | Troca também os ícones dos botões, não só os logos |
| `icons = "none"` | Terceira opção, para terminais que desenham emoji errado |
| Output e IA | Mockups aprovados (seção 7.5 e 7.6) |
| Cabeçalho da IA | Só provedor e modelo; modo e transação vão para o botão e o rodapé |
| Plan e Running | Mesmo tratamento da contagem: tempos no rodapé, borda só com ícones |

## 4. Abordagens consideradas

**Como mostrar o nome do botão sem texto na tela**

| | A. Tooltip no hover (modo 1003) | B. Nome na barra de status ao passar | C. Nome só na ajuda/paleta |
|---|---|---|---|
| Descobre o que o ícone faz | sim, ali mesmo | sim, longe do botão | não, só procurando |
| Custo | eventos de movimento do mouse | eventos de movimento do mouse | nenhum |
| Funciona sem mover o mouse | não | não | sim |

**Escolhida: A**, pelo usuário, nos mockups. A B obriga a olhar para baixo enquanto a
mão está em cima. A C cai no anti-objetivo "mistério".

**Onde guardar os glifos**

| | A. Tabela central `ícone × conjunto` | B. Cada painel escolhe o seu glifo |
|---|---|---|
| Trocar `emoji`/`nerd`/`none` | um lugar | um `match` em cada painel |
| Consistência (copiar = `⧉` em todo lugar) | garantida | depende de disciplina |

**Escolhida: A** (decisão minha). O mesmo símbolo tem que significar a mesma coisa em
todos os painéis: copiar, ver, abrir no console e expandir se repetem entre Result,
Output, IA e Plan.

## 5. Conjuntos de ícones e configuração

### 5.1 Chave `icons`

```toml
icons = "emoji"   # "emoji" (padrão) | "nerd" | "none"
```

- Fica em `Settings` (`src/config/settings.rs`), ao lado de `mouse` e `buttons`. Um valor
  desconhecido avisa e usa `emoji`, no mesmo estilo leniente das outras chaves.
- É independente de `buttons`. Com `buttons = false` os botões somem, mas a árvore e as
  abas continuam com os ícones do conjunto.

| Conjunto | Árvore, abas, cabeçalho | Botões |
|---|---|---|
| `emoji` | emoji (2 colunas) | Unicode simples (1 coluna) |
| `nerd` | glifos Nerd Font, coloridos | glifos Nerd Font |
| `none` | nenhum ícone | Unicode simples |

### 5.2 Módulo `icons`

Fica num módulo novo, `src/ui/icons.rs`, com:

- `enum IconSet { Emoji, Nerd, None }`;
- `enum Icon { … }`, com um membro para cada ícone das seções 7 e 9;
- `fn glyph(set: IconSet, icon: Icon) -> Option<&'static str>`, que devolve `None` quando
  o conjunto não tem o ícone (por exemplo, `none` na árvore).

Os pontos de código Nerd Font estão nas tabelas da seção 7 e 9, com os nomes do
`glyphnames.json` do projeto Nerd Fonts.

**Largura:**

- Um glifo Nerd Font conta 1 coluna para o `unicode-width`, mas costuma ser desenhado
  maior. Por isso ele é **sempre seguido de um espaço**.
- Um emoji conta 2 colunas.
- O 🛢️ é `U+1F6E2 U+FE0F`. O `unicode-width` 0.2 mede a sequência como 2 colunas, mas
  alguns terminais desenham com 1. Ver risco 13.1.

## 6. O botão de ícone e o tooltip

### 6.1 `ButtonBar` sem texto

`Button` (`src/ui/button_bar.rs`) muda assim:

- **`icon`:** passa a ser obrigatório e vem do `Icon` (seção 5.2).
- **`label`:** continua existindo, mas é usado só pelo tooltip.
- **`key`:** idem, só para o tooltip.
- **Novo campo `description: Msg`:** a frase do tooltip, traduzida em `en` e `pt-BR`.
- **Grupos:** cada botão diz a que grupo pertence. Dentro de um grupo há 1 espaço entre
  os ícones; entre grupos, 2. Os grupos de cada painel estão na seção 7.

O desenho fica sem colchetes: `▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕`. Os estados se distinguem assim:

| Estado | Como aparece |
|---|---|
| Habilitado | cor de destaque (`theme.accent`) |
| Desabilitado | `theme.dim`, e o clique não faz nada |
| Ativo (`active`, ex. filtro ligado, modo Free) | glifo "cheio" quando existe (`▽`→`▼`), senão negrito com fundo sutil |
| Perigoso (`Tone::Danger`, ex. excluir) | `theme.error` |
| Sob o mouse | invertido: fundo `accent`, texto `bg` |

A degradação por largura continua por `priority`: os menos importantes somem primeiro.
Os níveis `Full` e `NoKey` deixam de existir nas bordas. Sobra só o ícone.

### 6.2 Tooltip

É um widget novo, `Tooltip`, desenhado **por último**, acima de tudo, depois dos
diálogos.

```
 ▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕
     ┌──────────────────────────────┐
     │ ◇ Explain             Ctrl+E │
     │ Show the query plan          │
     └──────────────────────────────┘
```

- **Linha 1:** ícone e nome em negrito; a tecla efetiva alinhada à direita
  (`Bindings::key_of`, com os remapeamentos). Sem tecla, a direita fica vazia.
- **Linhas seguintes:** a `description`, quebrada em no máximo 40 colunas e no máximo 3
  linhas.
- **Posição:**
  - Botões numa borda de cima ficam com o tooltip **abaixo** do botão.
  - A barra de status fica com o tooltip **acima**.
  - O canto esquerdo começa 2 colunas antes do ícone, e a caixa nunca sai da tela: ela
    desliza para dentro.
  - Nunca cobre o próprio botão.
- **Cores:** fundo `#1c202b` no tema escuro, ou uma cor nova `theme.tooltip_bg`
  configurável em `[theme]`; borda `accent`; texto como nos mockups.
- **Quando aparece:** depois de **300 ms** parado sobre um botão habilitado ou
  desabilitado. O desabilitado mostra o tooltip com o nome em `dim`.
- **Quando some:** quando o mouse sai do botão, numa tecla, num clique, na rolagem, num
  resize ou quando um diálogo abre.

### 6.3 Movimento do mouse (modo 1003)

Hoje `src/main.rs` liga 1000/1002/1006 e descarta `MouseEventKind::Moved` em
`is_pointer_move`. Isso é proposital, porque cada movimento redesenharia a tela.

O novo comportamento:

1. **Ligar o 1003 só quando servir para algo:** com `mouse = true` e `buttons = true`.
   Ao mudar `buttons` pela ação `ToggleButtons`, os modos são reescritos na hora.
   - O teste `mouse_commands_write_modes_1000_1002_1006_and_never_1003` muda de sentido.
     Ele passa a garantir que o 1003 vem **só** com os botões ligados, e que sai junto
     com os outros modos no `DisableMouse`.
2. **Movimento chega ao `App`, mas não redesenha sozinho:**
   - O laço de eventos entrega `Moved` ao `App`, que procura o alvo no `HitMap` do último
     quadro.
   - O `redraw` só fica verdadeiro quando o **botão sob o mouse muda**, contando
     "nenhum" como valor.
   - Uma fileira de movimentos dentro do mesmo botão, ou fora de qualquer botão, não
     redesenha nada.
3. **O atraso de 300 ms** usa o mecanismo de timer que já existe (`next_wakeup`). Quando
   o tempo vence, um único redesenho mostra o tooltip.

## 7. Mapa dos botões

As colunas Unicode valem para `emoji` e `none`. Os códigos Nerd são de Material Design
(`md-…`).

### 7.1 Cabeçalho do editor (borda de cima)

```
╭ 🐘 shop/dbtui TX ─ ▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕ ──────────────────────────────────╮
```

**Cabeçalho:**

- **Ícone do banco (§9.1):** em `none` não aparece.
- **`conexão/banco`:** em negrito; em vermelho e negrito quando é produção, precedido do
  `●` vermelho que já existe. O clique abre "Escolher conexão" (`F6`), e o tooltip diz
  "shop · dbtui / PostgreSQL · clique para trocar".
- **Indicador de transação:** `TX`, `TX!`, `TX?` ou `MANUAL`. Continua aqui, clicável
  como hoje (`ToggleTxMode`).
- **Sem conexão:** aparece "Escolher conexão" em `dim`, clicável.

**Botões:**

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Run (`Run`) | `▶` | md-play `f040a` |
| 1 | Stop (`Cancel`) | `■` | md-stop `f04db` |
| 2 | Explain (`Explain`) | `◇` | md-file_tree `f0645` |
| 2 | Explain Analyze (`ExplainAnalyze`) | `◆` | md-chart_gantt `f066c` |
| 2 | Format (`Format`) | `≡` | md-format_align_left `f0262` |
| 3 | Commit (`Commit`) | `✓` | md-check `f012c` |
| 3 | Rollback (`Rollback`) | `↺` | md-undo `f054c` |
| 4 | Buscar (`Find`) | `⌕` | md-magnify `f0349` |

Save e Replace saem da borda (seção 14):

- **Save:** clicar no `●` de "não salvo" da aba salva (7.2).
- **Replace:** fica na barra de busca, que o `⌕` abre. As teclas continuam as mesmas.

### 7.2 Barra de abas

- **Rótulo:** `📄 revenue.sql● TX  ×`, só o arquivo, sem `[conn/db]`.
- **Não salvo:** o `●` depois do nome é clicável e salva (`Save`). O tooltip diz
  "Salvar" com a tecla.
- **Transação:** `TX`, `TX!`, `TX?` e `MANUAL` continuam na aba, como hoje. Uma
  transação aberta numa aba de fundo não pode sumir.
- **Executando:** o marcador `▶ ` da aba vira o spinner `⠋`, animado pelo tick, para não
  confundir com o botão Run.
- **Ícone de arquivo:** 📄; em `nerd`, md-file_code `f022e`; em `none`, nenhum.
- **Produção:** a aba de uma conexão de produção tem o nome em `theme.production` e o `●`
  vermelho na frente. É o mesmo aviso de hoje, só que sem o texto da conexão. Decisão
  minha, para não perder o aviso de perigo (seção 2).
- **`×` e `+`:** continuam. Em `nerd` viram md-close `f0156` e md-plus `f0415`.

### 7.3 Arquivos e Bancos (borda de cima, depois do título)

```
╭ Files ───── + +/ ✎ ✗ ⌕ ╮      ╭ Databases ── + ✎ ✗ ↻ ⌕ ╮
```

**Arquivos:**

| Ação | Unicode | Nerd |
|---|---|---|
| Novo arquivo (`FilesNewFile`) | `+` | md-file_plus_outline `f0eed` |
| Nova pasta (`FilesNewFolder`) | `+/` | md-folder_plus_outline `f0b9d` |
| Renomear (`FilesRename`) | `✎` | md-pencil_outline `f0cb6` |
| Excluir (`FilesDelete`, perigoso) | `✗` | md-trash_can_outline `f0a7a` |
| Filtrar (`TreeFilter`) | `⌕` | md-magnify `f0349` |

**Bancos:**

| Ação | Unicode | Nerd |
|---|---|---|
| Nova conexão (`DbNewConnection`) | `+` | md-database_plus_outline `f1633` |
| Editar (`DbEditConnection`) | `✎` | md-database_edit_outline `f162b` |
| Remover (`DbDeleteConnection`, perigoso) | `✗` | md-database_remove_outline `f1635` |
| Recarregar (`DbReload`) | `↻` | md-refresh `f0450` |
| Filtrar (`TreeFilter`) | `⌕` | md-magnify `f0349` |

### 7.4 Dock: Result

**A borda de cima não tem mais título à esquerda.** As abas da direita
(`Result │ Output │ AI`) já dizem onde se está. Os ícones começam a borda:

```
╭ ⧉ ⎘  ⌕  ⊡ ⬚  ⤓ ──────────────────────────────── Result │ Output │ AI ╮
```

**Dock estreito.** `draw_bottom_titles` esconde as três abas quando o dock tem menos de
`BOTTOM_TITLES_MIN` (70) colunas. Nesse caso a direita mostra só o nome da aba ativa
(` Result ╮`).

- O nome é clicável e passa para a próxima aba do dock (Result → Output → AI → Result).
- Vale para o Result, o Output e a IA.
- Vale também com `buttons = false`. Assim a borda nunca fica sem dizer qual painel é.

**Grade:**

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Copiar (`CopySelection`) | `⧉` | md-content_copy `f018f` |
| 1 | Copiar como (`CopyAs`) | `⎘` | md-clipboard_text_outline `f0a38` |
| 2 | Buscar (`ResultSearch`) | `⌕` | md-magnify `f0349` |
| 2 | Anterior/Próximo (`ResultPrevMatch`/`NextMatch`), só durante uma busca | `↑ ↓` | md-arrow_up `f005d` / md-arrow_down `f0045` |
| 3 | Ver valor (`ViewCell`) | `⊡` | md-eye_outline `f06d0` |
| 3 | Selecionar tudo (`ResultSelectAll`) | `⬚` | md-select_all `f0486` |
| 4 | Exportar (`ExportResult`) | `⤓` | md-tray_arrow_down `f0120` |

**Outros estados do Result:**

- **Vários resultados:** os `◂ ▸` (`PrevResultTab`/`NextResultTab`) entram como grupo 0,
  antes de todos. Em `nerd` viram md-chevron_left `f0141` e md-chevron_right `f0142`.
- **Sem resultado:** aparece só `▶` (Run).
- **Plan** (decisão minha, pelo princípio da seção 4):

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Árvore/Texto (`PlanRaw`, ativo = texto) | `¶` | md-text_box_outline `f09ed` |
| 2 | Detalhes (`PlanDetails`) | `⊡` | md-eye_outline `f06d0` |
| 2 | Expandir (`PlanToggle`) | `⇕` | md-unfold_more_horizontal `f054f` |
| 3 | Copiar plano (`PlanCopyRaw`) | `⧉` | md-content_copy `f018f` |

### 7.5 Dock: Output

```
╭ ▽ ⌕  ↯  ↗ ⊡ ⧉ ──────────────────────────────── Result │ Output │ AI ╮
```

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Filtro (`OutputFilter`) | `▽` / ativo `▼` | md-filter_outline `f0233` / ativo md-filter `f0232` |
| 1 | Buscar (`OutputSearch`) | `⌕` | md-magnify `f0349` |
| 2 | Ir para o erro (`OutputGoToError`) | `↯` | md-alert_circle_outline `f05d6` |
| 3 | Abrir no console (`OutputReopen`) | `↗` | md-open_in_new `f03cc` |
| 3 | Ver SQL (`OutputViewSql`) | `⊡` | md-eye_outline `f06d0` |
| 3 | Copiar SQL (`OutputCopySql`) | `⧉` | md-content_copy `f018f` |

O filtro deixa de mostrar o valor em texto. O tooltip diz qual filtro está valendo
("Filtro: esta aba").

### 7.6 Dock: IA

```
╭ ➤ ■  ✚ ◐  ✓ ↺  ⇕ ⧉ ↗  ⚿ ─────────────────────── Result │ Output │ AI ╮
```

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Enviar (`AiSend`) | `➤` | md-send `f048a` |
| 1 | Parar (`Cancel`) | `■` | md-stop `f04db` |
| 2 | Nova conversa (`AiNewConversation`) | `✚` | md-chat_plus_outline `f1412` |
| 2 | Modo (`AiToggleMode`); ativo = Free | `◐` | Read-only md-lock_outline `f0341` / Free md-lock_open_variant_outline `f0fc7` |
| 3 | Commit / Rollback (só com transação do agente aberta) | `✓ ↺` | `f012c` / `f054c` |
| 4 | Expandir chamada (`AiExpandCall`), só com chamadas | `⇕` | `f054f` |
| 4 | Copiar SQL (`AiCopySql`) | `⧉` | `f018f` |
| 4 | Abrir no console (`AiOpenInConsole`) | `↗` | `f03cc` |
| 5 | Chave da API (`AiSetKey`) | `⚿` | md-key_outline `f0dd6` |

**Detalhes:**

- O tooltip do modo diz o modo atual e o que ele permite. Por exemplo: "Modo: Free · o
  agente pode alterar dados, dentro de uma transação que você confirma".
- O Commit fica em `theme.ok`, e o Rollback em `theme.warning`.
- Com um bloqueio (sem conexão, sem chave), a borda mostra só o botão que resolve, como
  hoje: Escolher conexão (o ícone do banco ou `⊕`) ou Chave (`⚿`).

### 7.7 Barra de busca do editor

Os colchetes somem e cada botão ganha tooltip: `Aa W .*  ↑ ↓  ×`.

- Os ativos (case, palavra, regex) ficam com o estado "ativo" da tabela 6.1.
- **Substituir** e **Substituir tudo** continuam como texto, sem colchetes. Não há ícone
  claro para eles (decisão minha).
- Em `nerd` ficam:
  - md-format_letter_case `f0b34`;
  - md-alpha_w_box_outline `f0c2d` (ou o `W`);
  - md-regex `f0451`;
  - as setas;
  - md-close.

### 7.8 Barra de status (lado direito)

```
… mensagem/dica à esquerda …                 ▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ?
```

| Grupo | Ação | Unicode | Nerd |
|---|---|---|---|
| 1 | Arquivos (`ShowPanel(Files)`) | `▤` | md-folder_outline `f0256` |
| 1 | Bancos | `⛁` | md-database_outline `f1632` |
| 1 | Result | `▦` | md-table `f04eb` |
| 1 | Output | `▭` | md-console `f018d` |
| 1 | IA | `✦` | md-creation `f0674` |
| 2 | Tela cheia (`Fullscreen`) | `⤢` | md-fullscreen `f0293` |
| 3 | Comandos (`CommandPalette`) | `≡` | md-menu `f035c` |
| 3 | Ajuda (`Help`) | `?` | md-help_circle_outline `f0625` |

- Painel visível em `accent` e negrito; escondido em `dim`.
- A ajuda aparece **uma vez só**: o texto `F12 / ? Help` da dica sai (seção 8).

## 8. Barra de status (lado esquerdo)

O lado esquerdo deixa de ser uma dica fixa e passa a mostrar **o que importa agora**.

```
 NORMAL   ✓ 7 rows · 14 ms   ● AI transaction open (1 change)  F7 Commit  F8 Rollback
 └ vim ┘  └── principal ──┘  └──────────── transação do agente ───────────────────┘
```

**Segmentos, da esquerda para a direita**, separados por 3 espaços e cortados com `…`
quando não cabem:

1. **Modo vim**, quando `keymap = "vim"`: o selo de hoje (`NORMAL`, `INSERT`…).
2. **Principal**: a primeira opção desta lista que existir.
   1. **Mensagem** (`self.status`): como hoje, some na próxima tecla. Exemplos: "✓
      Transaction committed", ou um erro em `theme.error`.
   2. **Atividade** da aba ativa:
      - "⠋ Running… 3 s", com o spinner e o tempo decorrido;
      - "⠋ Connecting to shop via bastion…  Esc cancel", em `theme.warning`.
   3. **Resumo do resultado** da aba ativa, enquanto ela tiver um resultado (seção 8.1).
   4. **Dica**: a lista fixa de hoje (`HINT_ACTIONS` em `src/app/keys.rs`).
      - Com `buttons = true`, sai Help e Quit, que estão no `?` e na paleta. Fica, por
        exemplo, `F5 Run   F6 Connection   Ctrl+N New console`.
      - Com `buttons = false`, mantém `F12 Help`, porque o ícone `?` não aparece.
      - A tecla vai em `text` negrito, e o nome em `dim`.
      - Uma dica diferente por foco fica para depois.
3. **Transação do agente**, enquanto o agente tem uma transação aberta nesta aba: "●
   transação aberta (N alterações)   F7 Commit   F8 Rollback", em `theme.warning`. Hoje
   ela aparece no cabeçalho da IA, que perde essa informação (seção 10).

### 8.1 Resumo do resultado

É o que antes ia no título do Result:

| Resultado | Resumo |
|---|---|
| Linhas, completo | `✓ 7 rows · 14 ms` |
| Linhas, há mais | `✓ 500+ rows · 14 ms` |
| Linhas afetadas | `✓ 3 rows affected · 2 ms` |
| Sem colunas | `✓ Done · 1 ms` |
| Parado | `■ 120+ rows · stopped` |
| Erro | `✗ Error · 1 ms` (em `theme.error`; a mensagem continua no painel) |
| Plan | `Plan · ANALYZE · plan 0.28 ms · exec 7.69 ms` (o texto que hoje vai no título do plano) |

- Os textos saem das mesmas `Msg` de hoje (`ResultTitle`, `ResultAffected`,
  `ResultDone`, `ResultTimed`, o título do plano), sem o prefixo "Result —".
- O resumo é **da aba ativa do editor** e do resultado ativo dela. Ele aparece com
  qualquer aba do dock visível, até com o dock escondido. É "como foi a última execução
  desta aba" (decisão minha).
- Uma mensagem passageira tampa o resumo, e ele volta na próxima tecla.

## 9. Ícones fora dos botões

### 9.1 Bancos (conexões, cabeçalho do editor)

| Motor | `emoji` | `nerd` (cor) |
|---|---|---|
| PostgreSQL | 🐘 | dev-postgresql `e76e` (`#6aa5dc`) |
| MySQL | 🐬 | dev-mysql `e704` (`#5d87a1`) |
| MariaDB | 🦭 | dev-mariadb `e828` (`#c49a6c`) |
| SQLite | 🪶 | dev-sqlite `e7c4` (`#5bb6e8`) |

### 9.2 Árvore e Arquivos

| Item | `emoji` | `nerd` |
|---|---|---|
| Conexão | ícone do motor (9.1); conexão de produção com o `●` vermelho antes | idem |
| Banco | 🛢️ | md-database `f01bc` |
| Schema fechado / aberto | 📁 / 📂 | fa-folder `f07b` / fa-folder_open `f07c` (amarelo `#e0af68`) |
| Pasta em Arquivos (fechada / aberta) | 📁 / 📂 | idem |
| Arquivo | 📄 | md-file_code `f022e` |
| Tabela, view, coluna… | nenhum | nenhum |

Em `none`, nenhum desses ícones aparece. A árvore fica como hoje.

## 10. Títulos que mudam

| Onde | Hoje | Depois |
|---|---|---|
| Aba | `●[shop/dbtui] revenue.sql● TX` | `● 📄 revenue.sql● TX` (o primeiro `●` só em produção) |
| Borda do editor (cima) | `[shop/dbtui] TX` | `🐘 shop/dbtui TX ─ ▶ ■  ◇ ◆ ≡  ✓ ↺  ⌕` |
| Borda do editor (baixo) | botões + `[shop/dbtui]` | limpa |
| Borda do Result | `Result — 7 rows · 14 ms` / `Running…` / `Plan · …` | só os ícones (o resumo vai ao rodapé) |
| Borda do Output e da IA | `Output` / `AI` à esquerda | só os ícones |
| Linha 1 da IA | `shop/dbtui · Anthropic (modelo)   mode: ● Free · transaction open (1 change)` | `Anthropic · modelo` |
| Bordas de baixo de Arquivos e Bancos | botões | limpas |

**Com `buttons = false`** (decisão minha), as bordas ficam como neste quadro, só que sem
os ícones dos botões. O nome da conexão continua no cabeçalho do editor. Além disso, como
o botão de modo não existe:

- A linha 1 da IA **mantém** o modo: `Anthropic · modelo   mode: ● Free`.
- A transação do agente aparece na barra de status mesmo assim.

## 11. Decisões que tomei (para conferir)

- Os diálogos continuam com botões de texto (seção 2).
- A aba de produção ganha nome em vermelho, para o aviso não sumir junto com
  `[conn/db]` (7.2).
- Ícones do Plan e da barra de busca (7.4, 7.7).
- O resumo do resultado é por aba do editor e aparece com qualquer aba do dock (8.1).
- O tooltip tem atraso de 300 ms e mostra também o botão desabilitado (6.2).
- O 1003 é ligado só com `buttons = true` (6.3).
- Com `buttons = false`, o modo da IA fica na linha 1 dela (10).

## 12. Testes

- **Snapshots (`insta`) das telas completas** em 120x40 e 80x24, nos três conjuntos:
  editor com resultado, Plan, Output com erro selecionado, IA com transação aberta e com
  bloqueio, sem conexão.
  - Os snapshots atuais de `buttons_flow__*` mudam todos. A revisão confere cada um
    contra a seção 7.
- **`Tooltip`:**
  - posição abaixo e acima;
  - deslizar na borda direita e na de baixo;
  - quebra da descrição;
  - tecla remapeada;
  - botão sem tecla.
- **Hover:**
  - Uma sequência de `Moved` dentro do mesmo botão não pede redesenho.
  - Entrar em outro botão pede um.
  - Sair de todos pede um.
  - O tooltip só aparece depois do atraso.
  - Tecla e clique escondem o tooltip.
- **Modos do mouse:** o 1003 vem só com `buttons = true`, e `ToggleButtons` liga e
  desliga o 1003 sem reiniciar.
- **Barra de status:** a prioridade da seção 8, segmento por segmento.
  - O resumo sobrevive a uma tecla, e a mensagem não.
  - A troca de aba troca o resumo.
  - O corte com `…` em 80 colunas.
- **Decisões da seção 14:**
  - O clique no `●` da aba salva.
  - O spinner na aba que executa.
  - O nome da aba ativa no dock com menos de 70 colunas, e o clique nele.
  - `F12 Help` na dica só com `buttons = false`.
- **`icons`:**
  - leitura dos três valores;
  - um valor inválido avisa e cai em `emoji`;
  - `none` não desenha emoji em lugar nenhum (varrer o buffer).
- **Larguras:** cada glifo de `icons.rs` tem a largura esperada pelo `unicode-width`
  (emoji 2, o resto 1).

## 13. Riscos

1. **Emoji com largura diferente no terminal.**
   - O 🛢️ (com `FE0F`) é o caso mais provável. Alguns terminais o desenham com 1 coluna,
     e a árvore desalinha.
   - Mitigação: testar em ao menos 3 terminais (por exemplo, kitty, GNOME Terminal e
     Windows Terminal) e documentar `icons = "none"` no FAQ.
   - Se o 🛢️ falhar onde os outros funcionam, trocar por um emoji de apresentação
     padrão e avisar o usuário antes.
2. **Modo 1003 em terminais lentos ou via SSH.** Cada movimento vira um evento.
   - O laço já agrupa eventos (`rx.try_iter()`). Só a mudança de alvo redesenha.
   - Medir com o mouse varrendo a tela: uso de CPU não deve subir de forma visível.
3. **tmux e terminais sem 1003.** Sem os eventos de movimento, os tooltips não aparecem,
   mas os cliques continuam funcionando. Não há regressão, só falta de tooltip.
   Documentar no guia do mouse.
4. **Glifos Nerd Font sem a fonte instalada** mostram quadradinhos. Por isso `nerd` não
   é o padrão. O guia diz que é preciso uma Nerd Font no terminal.
5. **Descoberta para quem não usa mouse.** O texto que ensinava a tecla sumiu da borda.
   A ajuda, a paleta e a dica da barra de status cobrem isso. Conferir se a dica mostra
   as teclas mais úteis em cada foco.

## 14. Decididos depois da checagem do revisor

Um revisor ("builder check") levantou quatro perguntas. O usuário aprovou as propostas,
que já estão nas seções acima:

1. **Barra do editor:** `◆` Explain Analyze e `⌕` Find entram como ícones. Save sai da
   borda, e o `●` de "não salvo" da aba passa a salvar com um clique. Replace fica na
   barra de busca (7.1, 7.2).
2. **Dock estreito:** quando as três abas não cabem, a direita mostra só o nome da aba
   ativa, clicável (7.4).
3. **Abas:** o `TX` continua, e o `▶ ` de "executando" vira o spinner `⠋` (7.2).
4. **Dica:** lista fixa, sem Help e Quit com os botões ligados. Com eles desligados,
   mantém `F12 Help` (8).

## 15. Documentação e site

- **Referência de config:** `docs/en/reference/config.md` e
  `docs/pt-BR/reference/config.md` ganham a chave `icons`, com os três valores e a nota
  sobre a Nerd Font.
- **Guia do mouse:** `docs/{en,pt-BR}/guides/mouse.md` passa a descrever o tooltip, a
  nova posição dos botões e a barra de status.
- **FAQ:** ganha "os ícones aparecem desalinhados / quadrados" → `icons = "none"` ou
  `"nerd"`.
- **Guia de segurança em produção:** `production-safety.md` descreve o aviso na aba e no
  cabeçalho.
- **Mídia do site e do README:** regravar com `scripts/demos.sh`, que regrava todas as
  imagens e vídeos.

## 16. Fases sugeridas

1. **Base:** `icons` (config e módulo), `Button` com descrição e grupo, `ButtonBar` só
   com ícone e borda de cima.
2. **Hover e tooltip:** o 1003 condicional, o alvo sob o mouse, o `Tooltip` e o atraso.
3. **Editor e abas:** o novo cabeçalho, a aba só com arquivo, o aviso de produção.
4. **Rodapé:** os segmentos da seção 8, com o resumo saindo dos títulos (Result, Plan,
   Running) e o cabeçalho da IA enxuto.
5. **Ícones da árvore e dos arquivos.**
6. **Barra de busca, docs, snapshots e regravação do site.**

Cada fase deixa o app funcionando e pode ser revisada sozinha.

## 17. Deixado ao construtor

- Os nomes exatos dos tipos, e se o grupo do botão vira campo ou separador na lista.
- Onde o estado de hover fica guardado no `App`, e como o atraso usa o `next_wakeup`.
- Quantas colunas de folga o tooltip deixa até a borda da tela, desde que nunca saia
  dela.
- Os textos exatos das descrições dos tooltips, em `en` e `pt-BR`. Uma frase curta, no
  tom das mensagens que já existem.
