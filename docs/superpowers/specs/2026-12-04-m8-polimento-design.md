# M8 — Polimento — Design

Data: 2026-12-04
Status: implementado.
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§4, 5, 7.6, 7.11)
Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` (linha M8)
Pendências incluídas: itens de `2026-11-28-m1-followups.md`, `2026-11-29-m2-followups.md`,
`2026-12-01-m4-followups.md` e `2026-12-03-m7-followups.md` (mapa na seção 7).

## 1. Intenção

Do M1 ao M7 o app ganhou tudo o que o usuário faz no DataGrip. Ainda falta o
acabamento que separa uma ferramenta pessoal de um programa que outras pessoas
instalam e usam todos os dias:

- **mouse**: clicar para focar, rolar, trocar de aba, abrir um nó da árvore,
  selecionar texto e células;
- **painéis do tamanho que a pessoa quer**: divisórias que se arrastam com o
  mouse ou se movem pelo teclado, lembradas entre sessões;
- **cores certas em qualquer terminal**: truecolor onde existe, 256 cores onde
  não existe (o usuário usa terminais dos dois tipos), um tema claro e cores
  ajustáveis;
- **atalhos próprios**: quem vem do DataGrip, do VS Code ou do vim quer as
  próprias teclas, e conflitos não podem quebrar o editor nem o modo vim;
- **abrir rápido**: menos de 200 ms até a primeira tela (spec §4), medido e
  protegido contra regressões;
- **instalar com uma linha**: binários prontos para Linux e macOS e um script
  `curl … | sh`.

O usuário escreve SQL todo dia em PostgreSQL e MySQL (alguns via túnel SSH),
usa o modo vim, gosta do DataGrip e trabalha em Linux e macOS, em terminais
variados (alguns sem truecolor). O projeto é open source: cada padrão tem de
servir a quem usa só o teclado, a quem usa o mouse, a quem está num terminal sem
truecolor e a quem roda o app num servidor por SSH.

O usuário decidiu quatro pontos (seção 8):

- o **nome do binário** passa a ser `databasetui`;
- a distribuição é por **GitHub Releases com instalação por `curl … | sh`**;
- os atalhos ficam numa **tabela `[keys]` do `config.toml`**;
- o **mouse no editor vim** se comporta **como no Neovim**.

O resto foi delegado ao arquiteto (este documento).

## 2. Objetivos

1. **Binário `databasetui`**, com `--version` e `--help`, e o driver falso dos
   testes fora do binário de release.
2. **Tema**: truecolor quando o terminal tem, 256 cores quando não tem, com
   detecção automática e escolha no `config.toml`. Dois temas embutidos
   (`dark`, o padrão no espírito do btop, e `light`), e cada cor semântica pode
   ser trocada por um hexadecimal ou um índice de 0 a 255.
3. **Atalhos remapeáveis** em `[keys]` (e `[keys.<painel>]`, `[keys.vim]`):
   toda ação da tabela de atalhos, a tecla leader do vim e as teclas depois
   dela. Validação com avisos claros: teclas inválidas, ações desconhecidas,
   conflitos, teclas que roubariam a digitação e teclas que escondem um comando
   do vim. A ajuda, a paleta, a barra de status e as mensagens mostram as teclas
   efetivas.
4. **Divisórias redimensionáveis**: a largura da coluna esquerda, a altura de
   Files contra Databases e a altura da área inferior. Pelo teclado
   (`Alt+Shift+←→↑↓`), pelo mouse (arrastar a borda) e de volta ao padrão pela
   paleta ou com duplo clique na borda. Os tamanhos são guardados na sessão.
5. **Mouse** (ligado por padrão, `mouse = false` desliga):
   - fora do editor: clicar foca o painel e escolhe o item, duplo clique faz o
     que o `Enter` faz, a roda rola o painel sob o ponteiro;
   - clicar troca de aba do editor (o botão do meio fecha), de aba da área
     inferior e de aba de resultado;
   - na grade, clicar e arrastar seleciona células;
   - nos modais com lista, a roda rola e o clique escolhe o item.
6. **Mouse no editor**:
   - no esquema padrão, o clique posiciona o cursor, arrastar seleciona,
     `Shift`+clique estende a seleção, o duplo clique seleciona a palavra e o
     triplo, a linha;
   - no vim, o comportamento do Neovim (`mouse=a`), detalhado em §6.5.
7. **Inicialização < 200 ms** até o primeiro quadro, num perfil pesado (§6.7),
   com um teste de desempenho que roda o binário de verdade num pseudo-terminal.
8. **Release**: workflow que gera binários estáticos para Linux (x86_64 e
   arm64, musl) e para macOS (Apple Silicon e Intel), com checksums SHA-256 e
   atestados de procedência. Um `install.sh` instala com uma linha, sem `sudo`.
   Tudo testado em dry-run; publicar é decisão do usuário.
9. **Unicode no desenho do editor**: marcas combinantes aparecem junto da letra,
   e caracteres invisíveis de direção e formatação aparecem como marcadores
   visíveis.
10. **Pendências** escolhidas na seção 7, entre elas os quatro itens do M7 que o
    usuário citou.

## 3. Não-objetivos (M8)

- Remapear as teclas de edição dentro do editor: setas, `Ctrl+C`/`V`/`Z` do
  esquema padrão, movimentos e operadores do vim, teclas da lista do
  autocomplete e dos diálogos. São as convenções de cada esquema. Quem quer
  outro vim configura o vim, não este app. A leader e as ações depois dela são
  remapeáveis.
- Mapas de teclas em sequência (`Ctrl+K Ctrl+C`), como no VS Code.
- Recarregar o `config.toml` sem reiniciar.
- Temas além de `dark` e `light`, arquivos de tema separados, cor de fundo
  própria (o app usa o fundo do terminal, como hoje) e terminais de 16 cores.
- Mouse nos campos dos formulários (conexão, exportar), na barra de busca e na
  linha de comando do vim.
- Arrastar abas para reordenar.
- Canais além do GitHub Releases: crates.io, Homebrew, AUR, `.deb`/`.rpm`,
  repositórios apt/dnf. Ficam registrados como próximos passos (seção 7).
  `cargo install --git` funciona e é documentado.
- Assinatura e notarização da Apple. O binário baixado pelo `curl` não recebe a
  quarentena do Gatekeeper, então abre sem aviso.
- Windows (spec §3).
- Navegar pelo cursor por agrupamentos de grafemas (uma letra mais acentos
  combinantes como uma unidade) e largura correta de emojis com ZWJ. O M8 só
  corrige o desenho (objetivo 9).

## 4. Anti-objetivos (falhas mesmo que funcione)

- **Atalho do usuário que quebra a digitação**: uma tecla sem `Ctrl`/`Alt`
  ligada a uma ação global nunca pode impedir de digitar essa letra no editor.
  Essas teclas valem só fora do editor (§6.6.3).
- **Conflito silencioso**: duas ações na mesma tecla, no mesmo contexto, nunca
  são resolvidas sem aviso. O aviso diz a tecla e as duas ações, e o app
  continua com o padrão.
- **Config ruim que impede de abrir**: um `[keys]` ou um `[theme]` inválido gera
  aviso e o padrão. O app sempre abre.
- **Mouse que perde trabalho ou dispara algo destrutivo**: nenhum clique roda
  SQL, apaga arquivo ou fecha sem os diálogos de sempre. O botão do meio numa
  aba com texto não salvo pergunta, como `Ctrl+W`. Clicar fora de um modal não o
  fecha.
- **Mouse que trava a UI**: movimentos do ponteiro sem botão não são pedidos ao
  terminal e não redesenham a tela.
- **Seleção de texto do terminal perdida sem saída**: com o mouse capturado, a
  documentação diz como selecionar com o terminal (`Shift`+arrastar na maioria;
  `Option` no iTerm2/Terminal.app). `mouse = false` devolve tudo ao terminal.
- **Cores ilegíveis**: no modo 256, cada cor do tema embutido é um índice
  escolhido à mão, não uma aproximação automática. Uma cor hexadecimal do
  usuário é aproximada pelo índice mais próximo.
- **Inicialização que piora sem ninguém ver**: o teste de desempenho de §6.7
  roda na verificação de cada marco. Nenhuma E/S de rede e nenhuma leitura
  grande acontece antes do primeiro quadro. Um terminal que não responde a uma
  consulta nunca impede o app de abrir.
- **Instalador inseguro**: o `install.sh` só baixa por HTTPS e confere o
  SHA-256 antes de instalar. Ele nunca usa `sudo` sozinho, nunca escreve fora da
  pasta de destino e falha com mensagem clara em plataforma desconhecida.
- **Release publicado sem o usuário**: tag, release e publicação só com
  confirmação dele. O workflow cria o release como **rascunho**.
- **Perder dados do usuário com a troca de nome**: os caminhos de configuração e
  dados (`databasetui`), o serviço do keyring e o formato dos segredos SSH
  (`dbtui-ssh-v1`) não mudam.

## 5. Abordagens consideradas

**Atalhos remapeáveis**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) `BINDINGS` vira a tabela padrão; `Bindings` é construída na inicialização a partir dela e do `[keys]`, e é consultada pelo despacho, pela ajuda, pela paleta e pelas mensagens** | uma fonte da verdade, como hoje; a validação roda uma vez; os testes de README continuam comparando os padrões | todos os pontos que leem `BINDINGS` passam a receber a tabela efetiva | **escolhida** |
| B) Camada de tradução: a tecla do usuário é traduzida para a tecla padrão antes do despacho | pouca mudança | os rótulos mostrariam as teclas erradas; dois nomes para a mesma tecla; os conflitos ficam invisíveis | descartada |
| C) Arquivo `keys.toml` separado | fácil de compartilhar | o usuário escolheu o `config.toml` (seção 8) | descartada |

**Mouse: como saber o que está sob o ponteiro**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Mapa de alvos (`HitMap`) preenchido pelo próprio desenho de cada quadro e consultado no clique** | quem desenha sabe onde cada aba, linha e célula ficou; sem duplicar a geometria; testável com o `TestBackend` | o desenho ganha um parâmetro | **escolhida** |
| B) Recalcular a geometria no clique (`layout::compute` mais a matemática de cada widget) | o desenho não muda | duplica a lógica de rolagem, colunas e abas de cada widget, e diverge com o tempo | descartada |

**Cores**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Cada tema embutido tem duas paletas, uma truecolor e outra de 256 escolhida à mão; cores do usuário em hexadecimal são aproximadas por algoritmo no modo 256** | o padrão fica bonito nos dois modos; o usuário tem liberdade | duas paletas para manter | **escolhida** |
| B) Só paleta truecolor e aproximação automática para 256 | uma paleta | a aproximação de tons escuros e cinzas fica ruim, justamente nos fundos de seleção | descartada |
| C) Só 256 (como hoje) | nada muda | não cumpre o spec §5 | descartada |

**Binários Linux**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) musl estático, com o alocador `mimalloc`** | roda em qualquer distro, até as antigas e o Alpine; o keyring (zbus) e o clipboard (x11rb, wayland) já são Rust puro | o alocador padrão do musl é lento, daí o `mimalloc` (uma dependência nova, só no alvo musl) | **escolhida** |
| B) glibc compilado numa distro antiga | alocador do sistema | exige glibc ≥ a da máquina de build e exclui distros antigas | descartada |

**Ferramenta de release**

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Workflow próprio do GitHub Actions** (`release.yml`) | transparente para quem contribui; sem ferramenta externa que muda de versão | mais YAML nosso | **escolhida** |
| B) `cargo-dist` | gera instalador e workflow | gera arquivos que ninguém lê; o projeto anda devagar; o instalador gerado é genérico | descartada |

## 6. Desenho

### 6.1 Visão geral

```
 config.toml ─► Settings { theme, mouse, keys, … }
                   │
                   ├─► ui::theme::Theme::resolve(&ThemeSettings, ColorMode)  (dark|light, truecolor|256, cores do usuário)
                   ├─► app::keys::Bindings::build(&KeySettings, keymap)      ─► avisos de inicialização
                   └─► mouse: bool ─► main: captura 1000/1002/1006 (sem 1003)

 AppEvent::Input(Event::Mouse) ─► App::on_mouse ─► HitMap (do último quadro) ─► Target
        Target::{Panel, EditorText, EditorTab, BottomTab, ResultTab, TreeRow, GridCell,
                 OutputRow, PlanRow, Divider, ModalItem, …}
        ─► mesmas funções que as teclas chamam (foco, seleção, Enter, ações)

 layout::compute(area, &Visibility, &PanelSizes) ─► Rects (e as divisórias)
 session.toml [panels] ganha os tamanhos

 main ─► primeiro quadro: nada de rede, nenhuma leitura grande, uma única consulta
         ao terminal (protocolo de teclado), sem consulta da posição do cursor

 .github/workflows/release.yml ─► 4 alvos ─► tar.gz + SHA256SUMS + atestados ─► release rascunho
 install.sh ─► detecta SO/arquitetura ─► baixa ─► confere SHA-256 ─► ~/.local/bin
```

Módulos novos ou com mudança grande:

- `src/app/keys.rs`: `Bindings`, a tabela padrão, a leitura das teclas
  (`Chord::parse`) e a validação; `src/config/keys.rs`: `KeySettings` (o
  `[keys]` cru);
- `src/ui/theme.rs`: temas, `ColorMode` e a detecção, o `[theme]` e a
  aproximação de 256;
- `src/ui/hit.rs`: `HitMap` e `Target` (novo); `src/app/mouse.rs`: tradução de
  eventos de mouse (novo);
- `src/app/layout.rs`: `PanelSizes` e as divisórias;
- `src/main.rs`: argumentos de linha de comando, captura do mouse e o caminho de
  inicialização;
- `.github/workflows/release.yml`, `install.sh`, `scripts/test-install.sh` e
  `docs/RELEASING.md` (novos).

### 6.2 O binário `databasetui`

- `[[bin]] name = "databasetui"`. O nome do pacote já é `databasetui`. Nos
  textos (README, mensagens, ajuda), o programa passa a se chamar `databasetui`.
- **Não mudam**:
  - caminhos e `DATABASETUI_HOME`, que já usam `databasetui`;
  - o serviço do keyring (`databasetui`) e a marca dos segredos SSH
    (`dbtui-ssh-v1`, um formato gravado);
  - os savepoints internos (`dbtui_meta`, `dbtui_explain`), que estão no caminho
    de segurança do ANALYZE e não aparecem para o usuário;
  - nomes de teste e de infraestrutura (`DBTUI_IT`, usuários e imagens Docker
    de teste);
  - os documentos históricos em `docs/superpowers/`.
- **Muda** o `application_name` do PostgreSQL (`databasetui`), que aparece para
  o DBA em `pg_stat_activity`.
- Linha de comando, sem dependência nova (o parser é escrito à mão, para não
  pesar na inicialização):
  - `--version` / `-V`: imprime `databasetui 0.1.0`;
  - `--help` / `-h`: uso curto, os caminhos de configuração e dados desta
    plataforma, e o link da documentação;
  - qualquer outro argumento: mensagem de erro e código 2. Não há outras opções
    nesta versão.
- O driver falso `db::testing` só existe com a feature `testing`, ligada nos
  testes por uma dev-dependency do próprio crate
  (`databasetui = { path = ".", features = ["testing"] }`), e em
  `#[cfg(test)]`.
- Perfil de release: `lto = "thin"`, `codegen-units = 1` e `strip = true`.
  `panic` continua `unwind`, porque o gancho de pânico restaura o terminal.

### 6.3 Tema

```toml
[theme]
name = "dark"          # dark | light
colors = "auto"        # auto | truecolor | 256
# Qualquer cor semântica, em "#rrggbb" ou de 0 a 255:
keyword = "#7aa2f7"
selection_bg = 24
```

- **Detecção** (`colors = "auto"`): truecolor se `COLORTERM` for `truecolor` ou
  `24bit`, ou se `TERM` terminar em `-direct`; senão 256. A detecção roda uma
  vez, em `main`, sem consultar o terminal. Por SSH o `COLORTERM` não costuma
  chegar, e no tmux depende da configuração; nesses casos o README manda usar
  `colors = "truecolor"`.
- **Temas embutidos**: `dark` (o padrão, no espírito do btop) e `light` (para
  fundo claro). Cada um tem uma paleta `Rgb` e uma paleta `Indexed`, escolhidas à
  mão. A paleta de 256 do `dark` é a de hoje (os testes de snapshot não guardam
  cores, então nada muda neles).
- **Cores do usuário**: cada campo de `Theme` (`accent`, `on_accent`, `border`,
  `border_focused`, `text`, `dim`, `keyword`, `string`, `number`, `comment`,
  `identifier`, `null`, `selection_bg`, `cursor_line_bg`, `search_bg`,
  `search_current_bg`, `placeholder_bg`, `error`, `warning`, `ok`,
  `production`) pode vir em `[theme]` com o mesmo nome.
  - `"#rrggbb"` é usado como está em truecolor e, em 256, vira o índice mais
    próximo do cubo 6×6×6 e da escala de cinzas (índices 16 a 255), por uma
    distância RGB ponderada;
  - um número de 0 a 255 é usado como está nos dois modos.
- **Erros**: nome de tema desconhecido, `colors` inválido ou uma cor mal escrita
  geram aviso, e o campo fica com o padrão. Os outros campos valem. Uma chave
  desconhecida em `[theme]` também gera aviso.
- `Theme` continua `Copy`. O app guarda o tema resolvido, e nenhum widget
  conhece o modo de cor.
- Nada fora de `ui/theme.rs` cria `Color` (já é assim; um teste garante).

### 6.4 Divisórias e tamanhos dos painéis

- `PanelSizes { left_pct: u16, files_pct: u16, bottom_pct: u16 }`, em
  porcentagem do espaço disponível, para acompanhar a mudança de tamanho do
  terminal. Os padrões são os de hoje (22%, 40% e 40%), e os limites de hoje
  continuam valendo:
  - coluna esquerda de 24 a 40 colunas pelo padrão; quem redimensiona pode ir de
    16 colunas até deixar 40 para o editor;
  - área inferior com pelo menos `MIN_BOTTOM`, e editor com pelo menos
    `MIN_EDITOR`;
  - Files e Databases com pelo menos 3 linhas cada.

  `layout::compute(area, &Visibility, &PanelSizes)` aplica os limites. O tamanho
  guardado não muda; só o desenhado é limitado.
- **Teclado**: as ações `ResizeLeft`, `ResizeRight`, `ResizeUp` e `ResizeDown`,
  em `Alt+Shift+←→↑↓`, movem a divisória mais próxima do painel em foco naquela
  direção:
  - `←`/`→` movem sempre a borda da coluna esquerda;
  - `↑`/`↓` movem a borda entre Files e Databases quando o foco está num deles,
    e a borda entre o editor e a área inferior quando o foco está no editor ou
    embaixo.

  O passo é de 2 colunas ou 1 linha. Sem divisória naquela direção (painel
  oculto, tela cheia), nada acontece. `ResetLayout` (só na paleta) volta aos
  padrões.
- **Mouse**: apertar o botão sobre uma borda entre painéis e arrastar move a
  borda. O duplo clique numa borda volta aquela divisória ao padrão. As bordas
  clicáveis são a coluna da borda direita da coluna esquerda, a linha da borda
  entre Files e Databases e a linha do título da área inferior. Clicar no título
  continua focando ou trocando a aba; arrastar redimensiona.
- **Sessão**: `PanelState` ganha `sizes` (opcional). Uma sessão antiga lê os
  padrões, e um binário antigo ignora o campo (conferir no plano que o
  `session.toml` não recusa campos desconhecidos).
- **Barra de abas** (pendência do M1): quando as abas não cabem, `‹` e `›` nas
  pontas indicam abas escondidas. Clicar neles ativa a aba anterior ou a próxima
  escondida.

### 6.5 Mouse

**Captura.** Com `mouse = true` (padrão), `main` liga os modos 1000 (cliques),
1002 (arrastar com botão) e 1006 (coordenadas SGR), e os desliga na saída e no
gancho de pânico. O modo 1003 (qualquer movimento) não é ligado: movimentos sem
botão não chegam. Com `mouse = false`, nada é ligado e o terminal seleciona
texto como sempre. Um evento `Moved` que chegue mesmo assim não redesenha nada.

**Mapa de alvos.** Cada quadro desenha e, junto, registra no `HitMap` retângulos
com o seu `Target`:

- `Panel(Focus)` para cada painel;
- `EditorText { tab, origin }`, que guarda a rolagem e a largura da calha de
  números para converter `(x, y)` numa posição do buffer, com tabs e caracteres
  largos;
- `EditorTab(i)`, `TabsOverflow(prev|next)`, `BottomTab(Result|Output)` e
  `ResultTab(i)`;
- `TreeRow(i)` no Files e no Databases, com o marcador `▸`/`▾` separado;
- `GridCell(row, col)` e `GridHeader(col)`;
- `OutputRow(i)` e `PlanRow(i)`, com o marcador separado;
- `Divider(Left|Files|Bottom)`;
- `ModalItem(i)` e `Modal` (a área do modal).

O app guarda o mapa do último quadro. O alvo é o do retângulo mais interno que
contém o ponto, porque os retângulos são registrados do fundo para a frente. Com
um modal aberto, só os alvos do modal valem.

**Comportamento.** Um clique é botão apertado e solto no mesmo alvo. Duplo e
triplo clique: até 400 ms e na mesma célula do clique anterior. A roda move 3
linhas.

| Onde | Clique | Duplo clique | Arrastar | Roda |
|---|---|---|---|---|
| Qualquer painel sem foco | foca e age como abaixo | — | — | rola o painel sob o ponteiro, sem mudar o foco |
| Abas do editor | ativa (botão do meio fecha, com as confirmações de sempre) | — | — | troca de aba |
| `‹`/`›` da barra de abas | ativa a aba escondida vizinha | — | — | — |
| Títulos `Result`/`Output` e abas de resultado | troca de aba | — | — | — |
| Files / Databases | seleciona; no `▸`/`▾`, abre/fecha | `Enter` (abre o arquivo, expande) | — | rola |
| Grade | seleciona a célula; `Shift`+clique estende | abre o valor da célula | seleciona o intervalo | rola; `Shift`+roda ou roda horizontal anda nas colunas |
| Output | seleciona a entrada | `Enter` (ir ao erro ou reabrir) | — | rola |
| Plan | seleciona o nó; no marcador, abre/fecha | abre/fecha | — | rola (árvore e texto bruto) |
| Divisórias | — | volta ao padrão | redimensiona | — |
| Modal com lista (paleta, seletor, ajuda, pickers) | escolhe o item (sem confirmar) | confirma, como `Enter` | — | rola a lista |
| Fora do modal, com modal aberto | ignorado | ignorado | ignorado | ignorado |

**Editor, esquema padrão.**

- O clique põe o cursor no caractere sob o ponteiro (ou no fim da linha) e
  desfaz a seleção.
- `Shift`+clique estende a seleção até ali, e arrastar seleciona do ponto do
  clique até o ponteiro.
- Arrastar acima ou abaixo da área do editor rola uma linha por evento.
- O duplo clique seleciona a palavra (as mesmas regras do `Ctrl+←/→`), e o
  triplo, a linha inteira.
- A roda rola a vista. O cursor só se move quando sairia da tela, como no vim.

**Editor, vim** (decisão do usuário: como o Neovim com `mouse=a`):

- No normal, o clique move o cursor sem passar do último caractere da linha (a
  regra do normal).
- No insert, o clique move o cursor e o modo continua insert.
- Em visual, o clique sai do visual e move o cursor.
- Arrastar entra em visual por caractere a partir do ponto do clique (de
  qualquer modo, inclusive insert) e estende a seleção com o ponteiro.
- O duplo clique seleciona a palavra em visual (`viw`), e o triplo, a linha
  (`V`).
- A roda rola como no esquema padrão, sem mudar o modo.
- Um clique é um movimento: não entra no `.` nem no desfazer, e cancela uma
  contagem ou um operador pendente, como `Esc`.
- `gv` reseleciona a última seleção feita pelo mouse.
- Uma sessão de snippet termina quando o clique cai fora do placeholder atual,
  como acontece com as teclas de movimento.

O mouse nunca muda o texto. Colar com o botão do meio é o terminal que faz
(chega como texto colado).

**tmux**: o tmux só repassa o mouse com `set -g mouse on`, e o README diz isso.
Registrar na verificação manual o que o tmux não deixou testar.

### 6.6 Atalhos remapeáveis

#### 6.6.1 Formato (decisão do usuário)

```toml
[keys]                       # ações globais e de fora do editor
run = ["F5", "Ctrl+Enter"]   # uma tecla ou uma lista; substitui as padrão
format = "Alt+Shift+F"
explain_analyze = []         # sem atalho (continua na paleta)
toggle_keymap = "Ctrl+Alt+K" # ações só da paleta também aceitam tecla

[keys.files]
new_file = "n"

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # ou ",", "\\", …
run = "r"                    # a tecla depois da leader
explain = "e"
explain_analyze = "E"
format = "f"
```

- Tabelas: `[keys]` (escopos global e de fora do editor), `[keys.files]`,
  `[keys.databases]`, `[keys.result]`, `[keys.plan]`, `[keys.output]` e
  `[keys.vim]`.
- **Nomes das ações**: `snake_case` estável, um por ação, listados no README e
  conferidos por teste. A mesma ação em dois painéis (filtrar, trocar de aba de
  resultado) tem um nome em cada tabela.
- **Semântica**: definir uma ação substitui todas as teclas padrão dela naquele
  escopo. As ações que não aparecem ficam com o padrão. `[]` deixa a ação sem
  tecla.
- **Notação**: a mesma que a ajuda mostra.
  - Modificadores `Ctrl+`, `Alt+` e `Shift+`, sem diferença de caixa.
  - Teclas:
    - um caractere;
    - `F1`–`F12`, `Enter`, `Esc`, `Tab`, `Backspace`, `Delete`, `Insert`;
    - `Home`, `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`;
    - `Up`/`Down`/`Left`/`Right` (ou `↑↓←→`) e `Space`.
  - `Shift+Tab` é o `BackTab`. `Shift+a` é `A`.
  - Com `Ctrl`/`Alt`, a caixa da letra não importa, como hoje.

#### 6.6.2 `Bindings`

- `BINDINGS` vira `DEFAULT_BINDINGS` (a tabela padrão, intocada nos testes de
  README). `Bindings::build(&KeySettings, Keymap) -> (Bindings, Vec<KeyWarning>)`
  monta a tabela efetiva e os avisos.
- `Bindings` responde `action_for(&KeyEvent, KeyContext)`, `keys_label(Action)`
  e `status_hint()`, e fica no `App`. A ajuda (`F12`), a paleta, a barra de
  status, o aviso de conexão e as mensagens que citam uma tecla usam a tabela
  efetiva:
  - "Tecle F5 para executar";
  - "rode com F5";
  - o rodapé `[r] texto  [v] detalhes  [y] copiar` da aba Plan.

  Essas mensagens ganham um parâmetro `{key}`. As tabelas fixas de ajuda do vim
  e do autocomplete continuam fixas, salvo as linhas da leader, que mostram a
  leader efetiva.
- **`Shift` nas teclas que não são caracteres** passa a contar: `Alt+Shift+←`
  não é `Alt+←`. Hoje o `Shift` é ignorado ali, e o redimensionamento precisa da
  diferença. Nos caracteres, a regra atual continua.

#### 6.6.3 Validação e conflitos

Cada problema gera um aviso nos avisos de inicialização (como os do
`config.toml`), em pt-BR e en. A entrada problemática é ignorada **por inteiro**,
e a ação fica com as teclas padrão:

1. tabela ou ação desconhecida;
2. tecla que não se lê, ou o mesmo nome repetido com outra grafia;
3. **conflito**: a mesma tecla em duas ações cujos escopos podem valer ao mesmo
   tempo. Isso vale para global contra qualquer escopo, fora do editor contra
   qualquer painel e para o mesmo painel. O aviso diz a tecla e as duas ações.
   Quando o conflito é entre uma tecla do usuário e uma padrão de outra ação, a
   do usuário é a ignorada, e o aviso sugere remapear também a outra. Entre duas
   do usuário, a segunda na ordem das ações é a ignorada;
4. em `[keys.vim]`: a leader tem de ser uma tecla sem modificador, e as teclas
   depois dela têm de ser caracteres distintos.

Regras que não são erro:

- **Teclas de texto no `[keys]`** (um caractere sem `Ctrl`/`Alt`, `Tab`,
  `Shift+Tab`, `Enter`, `Backspace`, `Delete`, `Esc`, e setas, `Home`/`End` e
  `PgUp`/`PgDn` sem modificador) valem **só fora do editor**, como o `?` da
  ajuda faz hoje. Assim, nenhuma tecla do usuário rouba a digitação. A ajuda e o
  README dizem isso.
- **Sombra do vim**: com `keymap = "vim"`, uma tecla global do usuário que o vim
  também usa (`Ctrl+D/U/R/V/O/I/A/X/N/P/E/Y/W/H/T/B/F`) gera um aviso
  informativo ("vence o vim"). A tecla vale, porque as globais vencem o vim, como
  hoje. Os padrões não geram esse aviso; os casos já conhecidos estão no README.

A validação roda uma vez, na inicialização, e trocar o esquema pela paleta não
refaz os avisos.

### 6.7 Inicialização

- **Meta**: primeiro quadro em menos de **200 ms** (spec §4), sem contar
  conexões, num **perfil pesado**:
  - 20 abas restauradas (5 arquivos de 10 mil linhas e 15 consoles pequenos),
    com a ativa num arquivo de 10 mil linhas;
  - 5.000 entradas no histórico;
  - 200 conexões;
  - 2.000 arquivos no workspace, em 100 pastas;
  - 300 snippets;
  - um `config.toml` com 50 atalhos e um tema com cores próprias.

  Medida hoje com uma pasta vazia: cerca de 5 ms.
- **Teste**: `tests/startup_bench.rs`, `#[ignore]` e Unix. Ele monta o perfil
  pesado numa pasta temporária (`DATABASETUI_HOME`), roda o binário de release
  10 vezes num pseudo-terminal e responde às consultas do terminal como um
  terminal real. A medida vai do `spawn` ao primeiro quadro completo; depois o
  teste manda `Ctrl+Q` e confere a mediana. O `libc` (já na árvore de
  dependências) entra como dev-dependency para o `openpty`.
- **Mudanças já identificadas**:
  - `terminal.clear()` em `setup_terminal` pergunta a posição do cursor (uma
    ida e volta ao terminal; num terminal que não responde, o app morre depois de
    2 s). Na tela alternativa, o primeiro desenho já pinta tudo, então a limpeza
    vira um `Clear(All)` sem consulta.
  - A consulta do protocolo de teclado (kitty) fica: é a única ida e volta. Por
    SSH ela custa uma latência de rede, e o README diz isso.
- **Regra**: antes do primeiro quadro, nenhuma E/S de rede, nenhum keyring e
  nenhuma leitura proporcional ao tamanho do histórico. O que for mais lento que
  1 ms no perfil pesado vai para depois do primeiro quadro ou para uma thread. A
  task mede antes de mudar (com marcas de tempo temporárias, não por palpite).

### 6.8 Release e instalação

- **Alvos**:

  | Alvo | Runner | Observação |
  |---|---|---|
  | `x86_64-unknown-linux-musl` | `ubuntu-latest` | `musl-tools` |
  | `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | nativo |
  | `aarch64-apple-darwin` | `macos-latest` | nativo |
  | `x86_64-apple-darwin` | `macos-latest` | compilação cruzada pelo Xcode |

- **Artefatos** por alvo: `databasetui-<alvo>.tar.gz`, com a pasta
  `databasetui-<alvo>/` contendo o binário, as duas licenças, o `README.md` e o
  `CHANGELOG.md`. O nome não tem versão, para que
  `releases/latest/download/<arquivo>` funcione. Além deles, um `SHA256SUMS` e o
  `install.sh`.
- **Atestados** de procedência (`actions/attest-build-provenance`) para cada
  tar.gz. Quem quiser confere com `gh attestation verify`.
- **`release.yml`**:
  - roda com o push de uma tag `v*`. Confere que a tag é a versão do
    `Cargo.toml`, gera tudo e cria um **release rascunho**, com as notas tiradas
    da seção da versão no `CHANGELOG.md`;
  - roda também com `workflow_dispatch` e em PRs que mudem os arquivos de
    release, como **dry-run**: compila, empacota, testa e guarda os artefatos,
    sem criar release;
  - permissões mínimas por job (`contents: write` só no job do release).
- **Smoke test** em cada alvo antes de empacotar: `databasetui --version` (o
  arm64 do Linux e o macOS rodam nativo; o x86_64 do macOS roda pelo Rosetta,
  quando houver, senão só confere com `file`). No Linux, `ldd`/`file` confirmam
  que o binário é estático.
- **`mimalloc`** como alocador global só em `target_env = "musl"`. O plano mede
  `format_bench` e `editor_bench` no musl com e sem ele, e registra os números.
- **`install.sh`** (POSIX `sh`, aprovado pelo `shellcheck`):

  ```sh
  curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
  # opções: sh -s -- --version v0.1.0 --to ~/bin
  ```

  - detecta `uname -s`/`uname -m` (Linux x86_64/aarch64/arm64, Darwin
    x86_64/arm64) e falha com mensagem clara em qualquer outro;
  - baixa só com `curl`, só por HTTPS (sem `wget`: ver §10);
  - confere o SHA-256 contra o `SHA256SUMS` com `sha256sum` ou
    `shasum -a 256`, e falha se não houver nenhum dos dois;
  - extrai numa pasta temporária (removida na saída) e instala com modo 755 em
    `--to`, `$DATABASETUI_INSTALL_DIR` ou `~/.local/bin`, criando a pasta;
  - nunca chama `sudo`. Uma pasta sem permissão de escrita dá erro com a
    sugestão de `--to`. Se a pasta não estiver no `PATH`, ele diz como
    adicionar;
  - `DATABASETUI_INSTALL_BASE_URL` troca a origem (testes e espelhos);
  - `--help` explica tudo isso e como desinstalar (apagar o binário; os dados
    ficam nas pastas listadas por `databasetui --help`).
- **`scripts/test-install.sh`**: monta um release falso numa pasta e roda o
  `install.sh` contra ele com `file://`. Confere:
  - a instalação e o `--version` do binário falso;
  - o checksum errado, que deve falhar sem instalar nada;
  - a plataforma desconhecida (`uname` falso no `PATH`), que deve falhar;
  - `--to` com espaço no caminho.

  Roda na CI (Ubuntu e macOS), junto com um job de `shellcheck` dos scripts.
- **`docs/RELEASING.md`**: o roteiro de um release:
  1. ajustar a versão e o `CHANGELOG.md`;
  2. PR;
  3. tag;
  4. conferir o rascunho;
  5. publicar.

  Mais como testar em dry-run. O primeiro release é `v0.1.0`.

### 6.9 Pendências pequenas e visíveis

- **Caixa das palavras em frases do formatador** (M7): `WITH TIME ZONE`,
  `WITHOUT TIME ZONE`, `LOCK IN SHARE MODE`, `CURRENT ROW`, `AT TIME ZONE`,
  `CURRENT_TIMESTAMP` e afins. A palavra que não é palavra-chave do lexer (`TIME`,
  `MODE`, `ROW`, `LOCK`) muda de caixa **só dentro dessas frases**, reconhecidas
  pela sequência de tokens. Fora delas fica como está, porque `time` e `mode`
  são nomes comuns. A verificação de tokens continua comparando sem caixa.
  Também:
  - `KEY` em posição de nome de coluna (a lista de colunas de um
    `CREATE TABLE`) não muda de caixa;
  - um `;` solto (`;;`) fica colado no anterior em vez de virar `SELECT 1; ;`.
- **Autocomplete com colunas de nome de palavra-chave** (M7): o analisador
  aceita palavras-chave **não reservadas** (`next`, `skip`, `first`, `key`,
  `rows`, `zone`, `current`…) como nomes onde um nome é esperado (item do select
  com alias, coluna depois de `.`, nome de CTE). Assim, a derivação de colunas
  de uma subquery ou CTE não vira `Broken`. A lista de reservadas vem do lexer,
  e as não reservadas são as demais palavras-chave.
- **Título do ANALYZE** (M7): `ANALYZE desfeito` só quando o statement escreve
  (`classify` diferente de `Select`, ou uma CTE que modifica dados). Num `SELECT`
  o título diz `ANALYZE`, porque não houve escrita para desfazer. A segurança
  não muda: o ANALYZE continua sempre envolvido.
- **`RerunAbortsTx` cauteloso demais** (M7): rodar de novo enquanto um EXPLAIN
  roda numa transação aberta não pergunta quando cancelar o EXPLAIN não aborta
  a transação. Todo EXPLAIN, com ou sem ANALYZE, roda dentro do savepoint
  `dbtui_explain` quando há transação aberta (conferido em
  `PgSession::explain`/`MysqlSession::explain`), e o cancelamento só volta até
  ele. A aba guarda o tipo da execução em andamento: um EXPLAIN em andamento não
  pede a confirmação; uma query, sim.
- Do mesmo lugar (M7):
  - a rolagem horizontal do texto bruto do plano é limitada pela largura do
    painel;
  - testes de `h`/`l` no texto bruto, de ponta a ponta;
  - teste do `<Space>E` com confirmação de escrita.
- **Rótulo `F12 / ?`** (M1): a ajuda e o README dizem que o `?` vale fora do
  editor.
- **Formatar com o foco fora do editor** (M7): continua global, como `Run`, mas
  a mensagem diz qual aba foi formatada.
- **Renomear só a caixa no macOS** (M1): `a.sql` → `A.sql` num sistema de
  arquivos sem distinção de caixa passa por um nome temporário.
- **Linhas reais fracionárias do MySQL** (M7): ficam como estão. O PostgreSQL 18
  também passou a mostrar linhas por loop com casas decimais; é a média que o
  servidor informa. A pendência fecha como decisão, e o README explica.

### 6.10 Unicode no desenho do editor

- Um caractere de largura zero (marca combinante, `U+0300`–`U+036F` e afins) é
  desenhado na célula do caractere anterior. Hoje ele some. O cursor sobre uma
  marca combinante aparece na célula da letra.
- Caracteres invisíveis aparecem como um marcador visível (`·` com o estilo
  `dim`, uma célula). Assim não podem reordenar, esconder nem apagar texto do
  SQL ("Trojan Source"). O conjunto é a categoria Unicode Cf, menos os Cf que
  desenham de verdade (`U+0600`–`U+0605`, `U+06DD`, `U+070F`, `U+08E2`,
  `U+110BD`), mais os separadores de linha e parágrafo (`U+2028`, `U+2029`) e
  os preenchimentos Hangul em branco (`U+115F`, `U+1160`, `U+3164`, `U+FFA0`):
  `U+00AD`, `U+061C`, `U+115F`, `U+1160`, `U+180E`, `U+200B`–`U+200F`,
  `U+2028`–`U+202E`, `U+2060`–`U+206F`, `U+3164`, `U+FEFF`, `U+FFA0`,
  `U+FFF9`–`U+FFFB`, `U+1D173`–`U+1D17A`, `U+E0001`, `U+E0020`–`U+E007F`.
  Seletores de variação (`U+FE00`–`U+FE0F`, `U+E0100`–`U+E01EF`) são marcas
  combinantes e ficam presos à base. Uma marca de largura zero sem base
  desenhada (início da linha, depois de tab, controle ou `·`, ou base cortada
  pela rolagem horizontal) não é desenhada. Os controles C0 e C1 seguem a
  regra de hoje.
- O texto nunca muda: é só desenho. O movimento do cursor continua por
  caractere (não-objetivo em §3). Copiar copia os caracteres reais.

### 6.11 Configuração

Novidades no `config.toml` (todas opcionais; inválido gera aviso e padrão):

```toml
mouse = true          # captura o mouse (false: seleção nativa do terminal)

[theme]               # §6.3
[keys]                # §6.6, e [keys.files], [keys.databases], [keys.result],
                      # [keys.plan], [keys.output], [keys.vim]
```

### 6.12 Testes

- **Tema**:
  - detecção pelas variáveis, dadas como parâmetro e nunca lidas do ambiente
    real nos testes;
  - leitura do `[theme]` com cada erro;
  - aproximação de 256 (cores puras, cinzas, as cores do `dark`);
  - `light` com contraste mínimo entre texto e seleção;
  - nenhum `Color::` fora de `ui/theme.rs`.
- **Atalhos**:
  - `Chord::parse` com cada forma, inclusive inválidas, e a volta
    (`parse(label(c)) == c`);
  - `Bindings::build`: substituir, `[]`, ação e tabela desconhecidas, conflito
    usuário contra padrão e usuário contra usuário, tecla de texto no global (só
    fora do editor), sombra do vim, leader e teclas depois dela;
  - a ajuda, a paleta e a barra de status com teclas remapeadas;
  - `Alt+Shift+←` contra `Alt+←`;
  - os testes `readme_shortcuts*` continuam com os padrões, mais um que confere
    que cada ação tem seu nome na tabela do README.
- **Layout**: `compute` com tamanhos nos limites e em 80×24, teclas de
  redimensionar por foco, sessão antiga sem tamanhos, ida e volta da sessão,
  `‹ ›` na barra de abas.
- **Mouse** (`TestApp` desenha num `TestBackend` e manda `MouseEvent`): cada
  linha da tabela de §6.5, duplo e triplo clique, arrastar a borda, modal aberto,
  `mouse = false` (eventos ignorados), e o editor nos dois esquemas, inclusive
  insert, visual, contagem pendente, `.` e `u` sem efeito do clique e `gv`.
- **Inicialização**: `startup_bench` (§6.7) e um teste de que `setup_terminal`
  não consulta a posição do cursor (o comando escrito é conferido).
- **Release**: `scripts/test-install.sh` e `shellcheck` na CI, mais o dry-run do
  `release.yml` no PR.
- **Pendências** (§6.9): cada uma com o seu teste.
- **Unicode**: snapshot do editor com `e\u{301}`, com `U+202E` e com tab e
  caractere largo na mesma linha.

### 6.13 Documentação

- **README** (en e pt-BR):
  - instalação (`curl … | sh`, `--version`/`--to`, `cargo install --git`,
    desinstalar);
  - o nome `databasetui`;
  - as seções "Mouse", "Theme" e "Remapping keys", com a tabela de nomes de
    ações;
  - redimensionar painéis;
  - caminhos no macOS (pendência do M1);
  - limitações novas (tmux e mouse, `COLORTERM` por SSH, emojis com ZWJ, cursor
    por caractere).
- `docs/ARCHITECTURE.md`: `Bindings`, `HitMap`, tema e modo de cor,
  `PanelSizes`, caminho de inicialização e release.
- `docs/RELEASING.md` (novo), `CHANGELOG.md`, `CONTRIBUTING.md` (o
  `test-install.sh`, o `startup_bench` e a feature `testing`) e
  `SECURITY.md` (como verificar um binário).
- Rustdoc em todo item público.

## 7. Pendências incluídas

| Pendência | Origem | Onde |
|---|---|---|
| Unicode no editor: marcas combinantes somem; bidi e caracteres de formatação não tratados | M1 (M8) | §6.10 (só desenho; o cursor por grafema e os emojis com ZWJ ficam) |
| Barra de abas sem indicador de abas escondidas | M1 (M8) | §6.4 |
| Rótulo `F12 / ?` sem a ressalva do editor | M1 (M8) | §6.9 |
| Renomear só a caixa falha no macOS | M1 (M8) | §6.9 |
| Caminhos do README só de Linux | M1 (M8) | §6.13 |
| `db::testing` no binário de release | M4 (M8) | §6.2 |
| Palavras fora do lexer mantêm a caixa (`WITH time ZONE`), `KEY` como coluna, `;;` | M7 | §6.9 |
| Palavras-chave novas quebram a derivação do autocomplete (`next`, `skip`…) | M7 | §6.9 |
| `RerunAbortsTx` cauteloso demais num ANALYZE | M7 | §6.9 |
| Título "ANALYZE desfeito" quando nada foi escrito | usuário (M7) | §6.9 |
| Rolagem horizontal do texto bruto do plano; testes de `h`/`l` e do `<Space>E` com confirmação | M7 | §6.9 |
| `Action::Format` global sem dizer qual aba formatou | M7 | §6.9 |
| Linhas reais fracionárias do MySQL | M7 | §6.9 (decisão: ficam, documentado) |

Ficam nos arquivos de follow-ups, porque não tocam tema, layout, teclas,
inicialização nem release:

- robustez do lock de instância, da sessão e dos rascunhos (M2);
- histórico e `MAX_STALE` (M1/M2);
- drivers, SSH, segredos e metadados (M4–M6);
- `.` do vim com snippets (M6);
- o resto do formatador do M7 (espaçamentos finos, largura 40, aninhamento
  profundo);
- cache de tokens (M7).

Os canais de distribuição que o usuário não escolheu agora (crates.io,
Homebrew, AUR, `.deb`/`.rpm`, repositórios apt/dnf/COPR) entram como pendências
novas do M8.

## 8. Decisões

**Do usuário**

- Binário **`databasetui`** (havia outro projeto ativo chamado `dbtui` no
  crates.io).
- Distribuição: **GitHub Releases** com instalação por **`curl … | sh`**; os
  outros canais ficam para depois.
- Atalhos em **`[keys]` no `config.toml`**, por contexto.
- Mouse no editor vim **como no Neovim** (`mouse=a`).

**Do arquiteto**

- Plataformas: Linux x86_64 e arm64 (musl estático) e macOS arm64 e x86_64.
- `mimalloc` no musl (medido no plano); workflow próprio, sem `cargo-dist`;
  release como rascunho; atestados de procedência.
- Mouse **ligado por padrão** (`mouse = false` desliga), como btop e lazygit;
  modos 1000/1002/1006, sem 1003.
- Mapa de alvos preenchido pelo desenho.
- Duas paletas por tema (truecolor e 256 à mão), temas `dark` e `light`, cores
  do usuário por nome semântico; detecção por `COLORTERM`/`TERM`.
- Remapear só a tabela de ações e a leader do vim (com as teclas depois dela);
  entrada problemática ignorada por inteiro com aviso; teclas de texto do
  `[keys]` valem só fora do editor; `Shift` conta nas teclas que não são
  caracteres.
- Divisórias em porcentagem, `Alt+Shift+←→↑↓`, `ResetLayout` na paleta,
  guardadas na sessão.
- Perfil pesado e medida no binário real, num pseudo-terminal; nenhuma
  consulta da posição do cursor.
- Caminhos, keyring e formatos gravados não mudam com o nome novo; os
  savepoints internos também não.
- Primeiro release `v0.1.0`.

## 9. Deixado para o plano

- os nomes exatos de tipos, funções e ações (a tabela `snake_case` final);
- as cores hexadecimais dos dois temas e o índice 256 do `light`;
- a distância usada na aproximação de 256;
- a forma exata do `HitMap` (vetor de retângulos ou grade);
- os textos pt-BR/en;
- a lista final das frases do formatador e das palavras-chave não reservadas;
- o que medir e mover no caminho de inicialização (depois de medir);
- a ordem e a divisão das tasks, e quais usam o modelo mais forte. Pedido do
  usuário: o mais forte no caminho de inicialização, no sistema de atalhos
  (conflitos, vim), no mouse do editor vim, no instalador e no workflow
  (segurança), nas pendências do ANALYZE e do formatador/autocomplete e na
  revisão final.

## 10. Emendas da implementação

Cada item abaixo muda ou detalha o que o desenho dizia; o commit que o fez está
entre parênteses.

- **Mouse no insert do vim (emenda a §6.5, "não entra no `.` nem no
  desfazer").** Um clique ou um giro da roda que mova o cursor no insert
  encerra o insert digitado até ali, como o `start_arrow` do Vim faz com as
  setas: esse trecho vira um passo próprio do desfazer e a última mudança do
  `.`, e o insert recomeça no novo lugar (gravado como `i` mais o que vier
  depois, inclusive um item do autocomplete aceito, um snippet ou uma colagem).
  O clique em si continua fora do `.` e do desfazer. Um insert com contagem
  perde a contagem, e um insert em bloco para de copiar o texto para as outras
  linhas. `Shift`+clique no vim estende a seleção, como o `mousemodel` padrão
  do Neovim (`popup_setpos`). A lista do autocomplete tem alvos próprios
  (`CompletionItem(i)` e a área inteira): clique seleciona, duplo clique
  aceita, a roda move a seleção, e nada disso chega ao texto embaixo.

- **Instalador só com `curl` (emenda a §6.8, "baixa com `curl` (ou `wget`)").**
  O `wget --https-only` não impede um redirecionamento de HTTPS para HTTP fora
  do modo recursivo; o `curl --proto '=https' --tlsv1.2` impede. Sem `curl`, o
  instalador falha com uma mensagem que aponta o download manual e o
  `SECURITY.md`. Também mudou, por revisão (d45bb3e): o corpo todo está em
  `main()`, chamada na última linha, então um `curl | sh` cortado define funções
  e não executa nada; o arquivo é validado antes de extrair (`tar -tzf` lista
  exatamente os arquivos do pacote, sem caminhos absolutos, `..`, prefixo `./`
  nem links simbólicos ou rígidos; só o binário é extraído); a linha do
  `SHA256SUMS` é exatamente uma, para o nome exato (modo texto ou binário);
  `--version 0.1.0` vira `v0.1.0` e, no macOS sob Rosetta, vale o build arm64.
- **Atestado só em tags (emenda a §6.8).** O job `attest` roda só quando a
  referência é uma tag `v*` (push da tag ou execução manual sobre uma tag); um
  dry run em ramo ou PR não atesta nada. Ele atesta também o `SHA256SUMS` e o
  `install.sh`. O `check-version` exige tag == `v<versão>` para qualquer
  referência de tag, e as notas exigem a seção da versão no `CHANGELOG.md`; o dry
  run usa `[Unreleased]` (novo `scripts/release-notes.sh`). Os comandos de
  verificação da documentação levam `--source-ref refs/tags/vX.Y.Z` e
  `--signer-workflow`. As ações de terceiros ficam em versões maiores, como no
  `ci.yml`; fixar por SHA ficou como pendência (d45bb3e, 73b62bf).
- **`mimalloc` mantido, com números (cumpre a decisão de §6.8).** No alvo
  `x86_64-unknown-linux-musl`, em release, mediana de 3 execuções: o formatador
  de 10 mil linhas caiu de cerca de 77-82 ms para 38-45 ms e o `editor_bench` de
  cerca de 44 µs para 39 µs por tecla (a primeira sincronização, de 12-14 ms para
  6 ms); a glibc fica em 41-48 ms e 42-49 µs. O ganho passa dos 10% do critério,
  então ele fica, só com `target_env = "musl"` (73b62bf).
- **A consulta de teclado depois do primeiro quadro (emenda a §6.7, "a consulta
  do protocolo de teclado fica").** O primeiro quadro não espera nenhuma ida e
  volta: a consulta `CSI ?u` + `CSI c` do crossterm roda depois dele e antes da
  thread de entrada, e as teclas digitadas antes da resposta ficam na fila do
  crossterm, em ordem (verificado num pty). Num terminal que não responde, o
  primeiro quadro sai em 3-5 ms e o app fica de pé além dos 2 s do crossterm. O
  `setup_terminal` escreve a tela alternativa, a colagem entre colchetes, os
  modos do mouse e um `Clear(All)` simples (`write_setup`, testado para não
  conter consulta). O lexing da aba ativa fica antes do primeiro quadro, porque
  ele mostra o realce; as outras abas de arquivo abrem vazias e são lidas em
  `App::finish_startup`, e o `snippets.toml` é lido numa thread própria
  (c9cf07f, 567668c).
- **Conjunto dos caracteres invisíveis (detalha §6.10).** Desenhados como um `·`
  apagado de uma célula: a categoria Cf do Unicode menos os Cf que desenham de
  verdade, mais U+2028/U+2029 e os preenchimentos Hangul em branco. Seletores de
  variação continuam colados ao caractere anterior, e uma marca combinante órfã
  não é desenhada. Os testes conferem células, não snapshots (6d42117, b73d3ca).
- **Listas com rolagem própria e pegajosa (detalha §6.5).** Files, Databases,
  Output, a grade e o plano guardam a sua primeira linha visível, que é
  limitada a `len - altura` quando a lista encolhe; o teclado rola só na borda
  (Up move o destaque dentro da janela e rola só no topo, Down na base), e a
  roda move a seleção de 3 em 3 nas listas. Os títulos `Result | Output` do dock
  entram na borda superior, e só quando cabem ao lado do título do próprio
  painel. A faixa de uma divisória cobre as colunas `x` e `x+1`. Os modais
  supõem linhas de uma célula (3419a5f, adeae0d).
- **`left_pct` é `Option` (detalha §6.4).** `None` mantém a regra de hoje (22%
  da largura, entre 24 e 40 colunas) e `Some(p)` é uma escolha, de 16 colunas até
  deixar 40 para o editor; o ajuste fino e o ponteiro escolhem o percentual cujo
  tamanho desenhado fica mais perto do alvo (grosso em terminais largos); cada
  ação de redimensionar tem a sua linha na ajuda e no README; `sizes` só vai para
  o `session.toml` quando difere do padrão (6401c6d, c1b71dc).
- **Resolução dos conflitos de teclas (detalha §6.6).** Primeiro as teclas do
  usuário contra as padrão (em todas as entradas ativas), depois as do usuário
  entre si (a entrada seguinte na ordem da tabela sai); as entradas derrubadas
  que voltam a caber são reativadas, e os avisos saem da tabela final. A ordem de
  desempate é por tabela e depois por ação, a do README. Avisos informativos (a
  tecla vale): uma tecla de painel sobre a navegação do painel e, no teclado
  padrão, uma global sobre `Ctrl+Z/Y/X/C/V/A` e `Ctrl+Espaço`. `Shift+F5` deixou
  de executar; teclas de edição com `Shift` contam como teclas de texto; sem a
  leader no espaço, o espaço é o movimento `l`, e `d<Espaço>` apaga um caractere;
  `Ctrl+e` aparece como `Ctrl+E`. `LeaderKeys` mora no `VimShared`, e um valor mal
  tipado em `[keys]` vira aviso (`KeySpec::Invalid`) em vez de derrubar o arquivo.
  A ajuda fecha com as teclas de Ajuda do usuário, não com `F12`/`?` fixos
  (5ee87cd, ca2537f, b1a868c).
- **Tema e modo de cor pelo `Settings` (detalha §6.3).** O `ColorMode` detectado
  viaja em `Settings::color_mode` (`#[serde(skip)]`, `Indexed256` por padrão),
  não como parâmetro de `App::new`; o `Settings` deriva só `PartialEq` porque
  guarda o `[theme]` bruto (`Option<toml::Value>`), de modo que até `theme = 3`
  só avisa e mantém o resto do arquivo. Os avisos saem na ordem das chaves, não
  na do arquivo (b0b2e14, 7e8a0f7).
- **EXPLAIN e o cancelamento no PostgreSQL (detalha §6.9).** A confirmação do
  `ConfirmAnalyze` responde a `Enter`, como todas as confirmações, não a `y`. Uma
  nova execução sobre um EXPLAIN em andamento não pergunta nada, no SQLite também
  (o `EXPLAIN QUERY PLAN` não escreve); uma consulta em andamento ainda pergunta.
  O título "ANALYZE desfeito" só aparece quando a instrução escreve
  (`PlanTab::writes`). Para a transação do usuário não se perder, nenhum cancelamento
  é enviado enquanto o savepoint do EXPLAIN é aberto ou desfeito
  (`net::SendGate`: o pedido espera a liberação, para o prazo do cancelamento
  continuar valendo), e um cancelamento tardio sobre o `RELEASE` volta ao
  savepoint (714392d, 166933f, da1919f).
- **Formatador e autocomplete (detalha §6.9).** As frases são uma tabela de
  dados (`format::phrases`); qualquer palavra-chave não reservada em posição de
  coluna mantém a caixa (não só `KEY`), e `ON true` passou a `ON TRUE`; uma
  palavra depois de vírgula numa lista de tabelas é nome, e nenhuma frase de
  mais de uma palavra começa depois de vírgula; um apelido implícito só vale para
  identificador simples; `GROUPS BETWEEN` só é frase com o seu limite. No
  autocomplete, `sql::keywords::is_reserved` é a lista conservadora e o analisador
  lê uma palavra-chave não reservada como nome em itens de SELECT, nomes de CTE e
  listas de colunas (5870b36, d8bf4c6).
- **Mouse no editor (detalha §6.5).** No vim, o clique e a roda nunca saem do
  insert nem entram no `.`/desfazer por si, mas o insert digitado até ali é
  encerrado como um passo (ver a emenda acima); arrastar, duplo e triplo clique
  saem do insert por um `Esc` de verdade e encerram antes o snippet. O duplo
  clique do teclado padrão segue as classes de `Ctrl+←/→`. A roda que tira o
  cursor do marcador do snippet encerra o snippet, como o clique. A geometria do
  editor é refeita na hora do evento (19d220d, 4a77df9).
- **Pequenas pendências (detalha §6.9).** A ajuda marca com `*` cada tecla de
  digitação do escopo "fora do editor" e traz uma nota geral; `Ctrl+Alt+L` com o
  foco num painel diz `formatted: <aba>`; a troca só de caixa de um nome de
  arquivo passa por `<nome>.dbtui-rename-<pid>` (o mesmo arquivo é decidido por
  dispositivo e inode, e o nome de destino não pode estar listado, para um
  hard link no Linux não ser fundido), e uma volta que falha informa o caminho
  temporário em que o arquivo ficou. Clicar num item da lista de completação
  mantém a janela como foi desenhada (b1a868c, b32e4e3).
- **`db::testing` atrás da feature `testing` (detalha §6.2).** O driver falso e
  o túnel SSH falso existem só sob `cfg(any(test, feature = "testing"))`; testes e
  exemplos recebem a feature por uma dev-dependency do próprio crate. O binário de
  release foi de 30047672 para 18742776 bytes com o perfil novo (thin LTO, uma
  unidade, `strip`) (3bea062).
- **Linhas fracionárias do MySQL (fecha §6.9).** Ficam como o servidor as dá
  (média por laço) e o README diz isso; não há arredondamento.
