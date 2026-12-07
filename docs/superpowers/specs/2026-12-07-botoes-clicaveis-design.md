# Botões clicáveis — Design

Data: 2026-12-07
Status: proposto.
Base: o suporte a mouse do M8 (`docs/superpowers/specs/2026-12-04-m8-polimento-design.md`,
guia `docs/en/guides/mouse.md`).

## 1. Intenção

Depois do suporte a mouse, os testers relataram falta de **botões**: quem não está
acostumado com terminal nem com vim não sabe que `F5` executa, que `e` exporta ou que
`a` cria uma conexão. O mouse já foca, rola, seleciona e troca de aba, mas toda *ação*
ainda exige saber uma tecla.

O objetivo é que uma pessoa que nunca abriu um terminal consiga fazer o trabalho do
dia a dia (escolher uma conexão, executar, parar, ver e exportar o resultado, gerenciar
conexões e arquivos, responder aos diálogos) **só com cliques**, sem atrapalhar quem usa
o teclado ou o vim.

Cada botão é **o mesmo comando que a tecla**: dispara a mesma `Action`
(`src/app/keys.rs`) pelo mesmo `App::dispatch` (`src/app/mod.rs`). Um botão nunca faz
algo que a tecla não faça, e o rótulo mostra a tecla efetiva (remapeamentos incluídos),
para que o botão ensine o atalho.

## 2. Objetivos, não objetivos e anti-objetivos

**Objetivos**

1. Botões na **borda dos painéis** (editor, Arquivos, Bancos, dock de baixo), na barra
   de abas, na barra de status e nos diálogos, conforme o mapa da seção 6.
2. Uma única chave `buttons = true | false` no `config.toml`, **ligada por padrão**.
3. Os painéis escondidos podem voltar pelo mouse (hoje não podem; seção 6.6).
4. Os diálogos respondem a cliques em todos os seus botões, não só nas listas.
5. Funciona em 80x24 sem perder nenhuma linha de conteúdo.

**Não objetivos** (desta rodada)

- Menu de contexto no botão direito. Fica para um projeto à parte; o mapa daqui já
  cobre as mesmas ações.
- Ações novas. Todo botão usa uma `Action` que já existe, com uma exceção pequena: os
  botões de mostrar e esconder painéis (seção 6.6) e `ToggleButtons` (seção 5.1).
- Tooltip ou hover: o app não pede ao terminal os movimentos sem botão pressionado, e
  isso não muda.
- Configurar botão por botão (decisão do usuário: só a chave global).

**Anti-objetivos** (seria um fracasso mesmo funcionando)

- Com `buttons = false`, a tela muda em qualquer coisa. Ela tem de ficar **idêntica** à
  de hoje, célula por célula (os snapshots atuais são o teste).
- Um botão que faz algo diferente da tecla correspondente.
- Perder linhas de dados em 80x24 por causa dos botões.
- Um rótulo que mostra uma tecla diferente da efetiva depois de um remapeamento.
- Um clique num botão que altera o texto do editor de um jeito que a tecla não altera,
  ou que mexe no estado do vim (modo, contagem pendente) de outro jeito.

## 3. Decisões do usuário

- **Onde ficam os botões:** na borda dos painéis (abordagem A da seção 4).
- **Liga e desliga:** uma única chave `buttons = true | false` para todos os botões,
  nada individual.
- **Padrão:** ligado (o usuário concordou com a recomendação; os testers são o público).

## 4. Abordagens consideradas

| | A. Na borda do painel | B. Linha própria em cada painel | C. Barra única no topo |
|---|---|---|---|
| Linhas perdidas em 80x24 | nenhuma | 1 por painel (até 5) | 1 no total |
| Botão perto do que afeta | sim | sim | não |
| Coluna estreita da esquerda | só ícones | só ícones | não se aplica |
| Trabalho | médio | médio | menor |

**Escolhida: A.** Não gasta linha, e o botão fica junto do painel que afeta. A
abordagem B come linhas de dados em terminal pequeno; a C obriga a entender que a barra
muda conforme o foco, o que confunde justamente o público-alvo.

## 5. Mecanismo comum

### 5.1 Configuração

- `buttons: bool` em `Settings` (`src/config/settings.rs`), padrão `true`, lido como
  `mouse` é lido hoje (aviso para valor inválido igual ao de `mouse`).
- Os botões aparecem quando **`mouse && buttons`**. Com `mouse = false` não há o que
  clicar, então nada muda na tela.
- Ação nova `Action::ToggleButtons`, **só na paleta** (como `ToggleKeymap`): alterna para
  a sessão, sem gravar no `config.toml` (igual ao keymap hoje). Mostra a mensagem de
  status "Botões: ligados/desligados".
- Com os botões desligados, tudo o que o M8 já tornou clicável continua clicável (títulos
  do dock, `‹`/`›`, abas, listas dos diálogos, divisórias).

### 5.2 Widget `ButtonBar`

Módulo novo `src/ui/button_bar.rs`. Recebe uma lista de botões e um segmento de uma
linha (uma borda ou uma linha de rodapé), desenha os botões que cabem e devolve o
retângulo de cada um para o mapa de cliques.

Cada botão tem:

- `id: ButtonId` (seção 5.3);
- rótulo traduzido (`Msg` em `src/i18n.rs`, en e pt-BR);
- ícone opcional, de uma coluna (seção 5.6);
- texto da tecla, tirado de `Bindings::key_hint` / `first_key` (`src/app/keys.rs`),
  portanto já remapeado;
- `enabled: bool` (desabilitado: cor `theme.dim`, sem registro no mapa de cliques);
- `active: bool` para botões de estado (painel visível, modo da IA): cor `theme.accent`;
- `priority: u8`, menor = mais importante.

**Degradação**, tentada nesta ordem até caber no segmento:

1. `[▶ Executar F5]` — ícone, rótulo e tecla;
2. `[▶ Executar]` — sem a tecla;
3. `[▶]` — só o ícone (botões sem ícone mostram o rótulo);
4. tira os botões de prioridade mais baixa, um a um, e recomeça do nível 1.

Todos os botões de uma barra usam o mesmo nível. O resultado é determinístico (snapshot).
Botões separados por nada (`][`); a barra deixa ao menos uma célula de `─` antes do
canto e não sobrescreve título já desenhado na mesma borda (mesma regra de
`draw_bottom_titles` em `src/app/draw.rs`).

### 5.3 Alvos e clique

Em `src/ui/hit.rs`, dois alvos novos:

- `Target::Button(ButtonId)` — botões fora dos diálogos;
- `Target::ModalButton(usize)` — botões do diálogo aberto, por índice.

`ButtonId` é um enum: `Action(Action)` para quase tudo, mais as poucas variantes sem
`Action` própria: `ShowPanel(PanelKey)` (seção 6.6) e `CloseTabAt(usize)` (o `×` de
uma aba que não é a ativa).

Clique (em `src/app/mouse.rs`): segue o padrão das abas, **pressionar e soltar no mesmo
botão** (`self.mouse.press`). Soltar fora cancela. Duplo clique conta como um clique só.
Ao soltar:

1. se o botão pertence a um painel, **foca o painel primeiro** (as ações de Arquivos,
   Bancos, Result e Output agem sobre a seleção do painel focado; `files_command`,
   `tree_command`);
2. chama `self.dispatch(action)` — o mesmo caminho da tecla;
3. com o vim, um clique em botão do editor não muda o modo nem a seleção além do que
   a própria ação muda; ele cancela uma contagem ou operador pendente (`3d`), como já
   faz o clique no texto.

Botões de diálogo (`ModalButton(i)`) **simulam a tecla** que o rodapé de hoje anuncia,
via `self.route_key(KeyEvent)`, como `mouse_in_modal` já faz com o `Enter` do duplo
clique. Assim nenhuma lógica de diálogo é duplicada.

### 5.4 Onde a borda recebe os botões

Regra única: **os botões de um painel ficam na sua borda de baixo**, alinhados à
esquerda depois do canto. A de cima já tem os títulos (o cabeçalho do editor, o título
dos painéis, os títulos do dock à direita).

```
╭Arquivos──────────────╮╭ [prod/app] TX ─────────────────────────────╮
│▸ sql/                ││select * from orders;                      │
╰[+][+/][✎][✗][⌕]──────╯╰[▶ Executar F5][■ Parar][Explain][Formatar]─╯
╭Bancos────────────────╮╭Result — 3 linhas ─────── Result│Output│IA ─╮
│▾ prod                ││id │ nome │ nota                           │
╰[+][✎][✗][↻][⌕]───────╯╰[◂][▸][Copiar][Copiar como][Exportar]──────╯
 [Arquivos][Bancos][Result][Output][IA][Max]   pronto   [≡ Comandos][?]
```

Um painel com menos de 3 linhas de altura não mostra botões (a borda de baixo é a de
cima). Um painel sem borda de baixo visível (fullscreen do editor: o editor mantém a
borda) segue a mesma regra.

### 5.5 Rodapés dos diálogos

Todo diálogo hoje tem uma linha de dica (`*Hint` em `src/i18n.rs`). Com os botões
ligados, essa linha vira uma `ButtonBar` com um botão por item da dica, na mesma
posição e na mesma ordem. Ações perigosas (Excluir, Executar mesmo assim, Rollback) usam
`theme.error`/`theme.warning` no rótulo; a ação padrão (`Enter`) vem primeiro. Todo
diálogo ganha um `×` no canto superior direito, que simula `Esc`.

Com os botões desligados, a linha de dica volta a ser exatamente o texto de hoje.

### 5.6 Ícones

Só caracteres de uma coluna. Preferir os que o app já desenha hoje (`▸ ▾ ● ‹ ›`, que já
têm a mesma questão de largura ambígua em terminais CJK, então não pioram nada) e
setas, `+`, `×`, `✎`, `✗`, `↻`, `⌕`, `▶`, `■`. Nada de emoji. Todo ícone tem um rótulo
em texto como alternativa, usado no nível 2 da degradação. Um snapshot por barra cobre a
largura.

### 5.7 Textos

Todos os rótulos em `src/i18n.rs`, en e pt-BR, com o mesmo teste que já verifica que
toda `Msg` tem as duas traduções. Os rótulos em pt-BR desta especificação são os
propostos; o construtor pode encurtar para caber, mantendo o sentido.

## 6. Mapa completo

Coluna **Pri** = prioridade (1 some por último). **Ativo quando** = fora disso o botão
aparece em `dim` e não responde.

### 6.1 Editor (borda de baixo)

| Pri | Botão | Ação | Ativo quando |
|---|---|---|---|
| 1 | ▶ Executar | `Run` | sempre |
| 1 | ■ Parar | `Cancel` | um comando ou a IA está rodando na aba |
| 2 | Explain | `Explain` | aba com conexão |
| 3 | Explain Analyze | `ExplainAnalyze` | aba com conexão |
| 2 | Formatar | `Format` | sempre |
| 2 | Commit | `Commit` | transação aberta na aba |
| 2 | Rollback | `Rollback` | transação aberta na aba |
| 3 | Salvar | `Save` | aba com mudanças não salvas |
| 4 | Buscar | `Find` | sempre |
| 4 | Substituir | `Replace` | sempre |

**Cabeçalho do editor** (borda de cima, já desenhado por `editor_header`):

- `[conn/db]` clicável → `ChooseConnection`;
- o indicador `TX` / `TX!` / `TX?` / `MANUAL` clicável → `ToggleTxMode`;
- sem conexão (hoje sem cabeçalho): mostra `[Escolher conexão]` → `ChooseConnection`.

### 6.2 Barra de abas

| Botão | Ação |
|---|---|
| `×` em cada aba | aba ativa: `CloseTab`; outra: `CloseTabAt(i)` (mesmas confirmações) |
| `+` depois da última aba | `NewConsole` |

O `×` ocupa 2 células por aba (espaço + `×`); a regra de encolher nomes em
`src/ui/tabs_bar.rs` passa a contar com elas.

### 6.3 Arquivos e Bancos (borda de baixo, só ícones em larguras estreitas)

| Painel | Botões (em ordem de prioridade) | Ações |
|---|---|---|
| Arquivos | `[+]` novo arquivo, `[+/]` nova pasta, `[✎]` renomear, `[✗]` excluir, `[⌕]` filtrar | `FilesNewFile`, `FilesNewFolder`, `FilesRename`, `FilesDelete`, `TreeFilter` |
| Bancos | `[+]` nova conexão, `[✎]` editar, `[✗]` excluir, `[↻]` recarregar, `[⌕]` filtrar | `DbNewConnection`, `DbEditConnection`, `DbDeleteConnection`, `DbReload`, `TreeFilter` |

Editar e excluir ficam desativados quando o nó selecionado não é uma conexão (ou não há
seleção); renomear e excluir, quando não há arquivo selecionado.

### 6.4 Dock de baixo (borda de baixo, muda com a aba do dock)

**Result, com grade:** `[◂][▸]` resultado anterior/próximo (`PrevResultTab`,
`NextResultTab`, ativos com mais de um resultado), Copiar (`CopySelection`), Copiar
como (`CopyAs`), Exportar (`ExportResult`), Ver valor (`ViewCell`), Selecionar tudo
(`ResultSelectAll`), Buscar (`ResultSearch`), e `[↑][↓]` (`ResultPrevMatch`,
`ResultNextMatch`) só enquanto há busca.

**Result, com plano:** `[◂][▸]`, Árvore/Texto (`PlanRaw`, `active` no modo texto),
Detalhes (`PlanDetails`), Expandir/Recolher (`PlanToggle`), Copiar plano
(`PlanCopyRaw`).

**Result vazio:** a mensagem "Sem resultado. Tecle F5 para executar." ganha um botão
`[▶ Executar]` (`Run`) abaixo dela.

**Output:** filtro `[Todos|Aba|Conexão]` com o valor atual em `active` (um clique
avança, como `OutputFilter`), Buscar (`OutputSearch`), Ir ao erro
(`OutputGoToError`), Abrir em console (`OutputReopen`), Ver SQL (`OutputViewSql`),
Copiar SQL (`OutputCopySql`). Os quatro últimos ficam ativos com uma entrada selecionada.

**IA:** Enviar (`AiSend`, ao fim da linha da pergunta, dentro do painel, ativo com texto
digitado), ■ Parar (`Cancel`, enquanto a IA responde), Nova conversa
(`AiNewConversation`), modo `[Somente leitura|Livre]` (`AiToggleMode`, o modo atual em
`active`), Chave da API (`AiSetKey`). Com uma chamada selecionada: Expandir
(`AiExpandCall`), Copiar SQL (`AiCopySql`), Abrir em console (`AiOpenInConsole`).
Estados vazios da IA: sem conexão → `[Escolher conexão]`; sem chave → `[Definir chave]`.

**Bancos vazio** (nenhuma conexão salva): `[+ Nova conexão]` no meio do painel.

### 6.5 Barra de busca do editor

`[↑][↓]` ocorrência anterior/próxima, os marcadores `[Aa] [W] [.*]` já desenhados
passam a alternar a opção ao clique, Substituir e Substituir tudo (modo substituir) e
`×` para fechar. Cada um chama a mesma função que a tecla correspondente do find bar
(`src/editor/find.rs`).

### 6.6 Barra de status

À esquerda, depois do rótulo de modo do vim:
`[Arquivos][Bancos][Result][Output][IA][Max]`. À direita: `[≡ Comandos]`
(`CommandPalette`) e `[?]` (`Help`). Entre os dois grupos, a dica e a mensagem, como
hoje (a mensagem continua tendo prioridade sobre a dica e é cortada se faltar espaço).
Em telas estreitas os botões de painel caem para a inicial (`[A][B][R][O][I][M]`) antes
de a dica sumir.

Os botões de painel **não** usam `ToggleFiles` e companhia, porque essas ações focam um
painel visível em vez de escondê-lo, o que num botão parece defeito. `ShowPanel(p)`:

- painel visível → esconde (como `F1` com o painel focado);
- painel escondido → mostra e foca.

O botão fica `active` com o painel visível. `[Max]` usa `Fullscreen`.

Este é o único jeito, pelo mouse, de trazer de volta um painel escondido: hoje só dá pelo
teclado ou pela paleta.

### 6.7 Diálogos

| Diálogo | Botões (o primeiro é o `Enter`) |
|---|---|
| Confirmar, ConfirmDestructive, ConfirmAnalyze, AiConfirm | Confirmar / Executar mesmo assim / Permitir; Cancelar / Negar |
| Prompt (novo arquivo, pasta, renomear, salvar como) | OK, Cancelar |
| Formulário de conexão | Salvar, Testar conexão (`Ctrl+T`), Cancelar |
| Senha | Conectar, Cancelar |
| Conectando… | Cancelar |
| Fechar transação | Commit (`C`), Rollback (`R`), Cancelar |
| Seletor de conexão | Escolher, Nova (`a`), Cancelar |
| Seletor de database | Escolher, Voltar |
| Copiar como | Copiar, Cancelar |
| Exportar | Exportar, Cancelar |
| Chave da IA | Salvar, Apagar chave salva (`Ctrl+D`), Cancelar |
| Chave do host SSH | Confiar (`y`), Recusar (`n`) |
| Prompt SSH | Enviar, Cancelar |
| Visualizar texto | Copiar (`y`), Quebrar linhas (`w`), Fechar |
| Paleta, Ajuda | Fechar |

**Campos clicáveis** (mesma lógica de simular a tecla do diálogo):

- Formulário de conexão e formulário SSH: um clique num campo o foca (simula `Tab`/
  `Shift+Tab` até ele, ou chama direto o foco do campo se o estado expuser isso).
- Exportar e Copiar como: cada opção de formato e de escopo vira um alvo; o clique
  seleciona aquela opção. `[x] Cabeçalho` alterna (como `Espaço`).

## 7. Testes

- **Anti-regressão:** com `buttons = false`, todos os snapshots existentes continuam
  iguais, sem atualização.
- **Snapshots novos:** tela inteira em 80x24 e 120x40, en e pt-BR, com os botões; cada
  diálogo com botões em 80x24; a degradação da `ButtonBar` nos quatro níveis.
- **Mapa de cliques:** cada botão registrado no retângulo que o snapshot mostra;
  botões desativados sem registro.
- **Clique:** para cada `ButtonId`, um clique dá o mesmo estado final que a tecla
  correspondente (inclusive com uma tecla remapeada, cujo rótulo deve mudar junto).
- **Diálogos:** cada botão produz o mesmo efeito que a tecla da sua dica.
- **ShowPanel:** escondido → visível e focado; visível → escondido; e o painel escondido
  volta só com cliques.
- **Vim:** clique em botão com contagem pendente cancela a contagem; modo de inserção
  não muda por um clique em `[Formatar]` além do que `Format` já faz.

## 8. Documentação

- `docs/en/guides/mouse.md` e `docs/pt-BR/…/mouse.md`: seção "Botões", com o mapa.
- `docs/en/reference/config.md` e pt-BR: a chave `buttons`.
- `docs/en/faq.md` ("keyboard or mouse only"): mencionar os botões.
- `CHANGELOG.md`.
- Regravar `docs/media/mouse.gif` e `overview.gif` fica a critério do mantenedor.

## 9. Fases sugeridas

1. **Base e o que destrava o iniciante:** `buttons`, `ButtonBar`, os alvos, a barra
   de status (painéis, paleta, ajuda) e os rodapés de todos os diálogos.
2. **Editor e abas:** borda de baixo do editor, cabeçalho clicável, `×`/`+` nas abas,
   barra de busca.
3. **Painéis:** Arquivos, Bancos, Result (grade e plano), Output, IA, estados vazios.
4. **Campos de formulário:** formulários de conexão/SSH, Exportar e Copiar como.

Cada fase entrega algo usável e pode ir para os testers sozinha.

## 10. Riscos

- **Largura ambígua** dos ícones em terminais CJK: mitigado por ficar nos caracteres
  que o app já usa e pelo rótulo em texto.
- **Bordas cheias** em larguras pequenas: a degradação resolve, mas o construtor deve
  conferir 80x24 com nomes longos de conexão no cabeçalho.
- **Barra de abas:** o `×` reduz o espaço dos nomes; conferir os casos de transbordo
  (`‹`/`›`) já testados em `src/ui/tabs_bar.rs`.

## 11. Deixado ao construtor

- Os nomes exatos dos tipos e onde cada lista de botões é montada (provavelmente em
  `src/app/draw.rs`, ao lado de cada painel).
- O formato exato do rótulo com tecla (`[▶ Executar F5]` ou `[▶ Executar (F5)]`),
  desde que o mesmo em toda a aplicação.
- Como o formulário de conexão expõe o foco de um campo para o clique.
