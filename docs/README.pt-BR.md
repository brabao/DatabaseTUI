# DatabaseTUI

Um cliente de banco de dados rápido para o terminal, com fluxo de trabalho parecido com
o DataGrip, escrito em Rust com [ratatui](https://ratatui.rs). O binário se chama `dbtui`.

> **Status: em desenvolvimento inicial — marco M2 (SQLite).** Produtividade de editor e
> de resultado sobre a fundação do M1; por enquanto o SQLite é o único banco.

Disponível agora:

- **Painéis e editor (M1):** Arquivos, Bancos (árvore de conexões), Saída (histórico de
  execução) e grade de Resultado paginada; abas de editor SQL; executar o statement sob
  o cursor ou a seleção; conexões salvas.
- **Resultado (M2):** uma aba de resultado por statement; seleção de intervalo
  (`Shift`+movimento, `Ctrl+A`); copiar em oito formatos; exportar para arquivo
  (opcionalmente re-executando a consulta para obter todas as linhas); visualizador do
  valor completo de uma célula.
- **Editor (M2):** buscar e substituir (literal ou regex), suporte a `.editorconfig`,
  paleta de comandos (`Ctrl+P`) e arquivos que lembram a conexão.
- **Sessão (M2):** abas, conexões, cursores e painéis voltam ao reabrir o app, e as
  alterações não salvas sobrevivem a uma queda.
- **Saída (M2):** filtro por aba ou conexão, pesquisa com `/` e visualização ou cópia do
  SQL completo de uma entrada.

Em breve: PostgreSQL, MySQL e MariaDB, teclado vim, túnel SSH, autocomplete e snippets.
Veja o roteiro abaixo.

Também disponível em: [English](../README.md).

## Uso

```sh
cargo run --release
# ou: cargo build --release && ./target/release/dbtui
```

Para experimentar com dados de exemplo, crie um banco SQLite de demonstração (50 clientes,
1200 pedidos) e adicione-o no painel Bancos com `a` (o caminho pode começar com `~`;
caminhos relativos são resolvidos a partir do diretório atual):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # usa o sqlite3, ou `cargo run --example demo_db` se não houver
```

Depois pressione `F6` para escolher essa conexão na aba atual, digite
`select * from orders;` e pressione `F5`.

### Atalhos de teclado

As tabelas abaixo reproduzem o que a ajuda (`F12`) mostra; um teste confere que elas
batem com a tabela de atalhos em `src/app/keys.rs`.

**Globais**

| Tecla | Ação |
|---|---|
| `F5 / Ctrl+Enter` | Executar |
| `F9` | Cancelar execução |
| `F6` | Escolher conexão |
| `Ctrl+T` | Novo console |
| `Ctrl+W` | Fechar aba |
| `Ctrl+PgDn` | Próxima aba |
| `Ctrl+PgUp` | Aba anterior |
| `Ctrl+S` | Salvar |
| `Ctrl+Q` | Sair |
| `Ctrl+P` | Paleta de comandos |
| `Ctrl+F` | Buscar |
| `Ctrl+H` | Substituir |
| `F12 / ?` | Ajuda (`?` só fora do editor) |
| `F1 / Alt+1` | Arquivos: mostrar, focar, ocultar |
| `F2 / Alt+2` | Bancos: mostrar, focar, ocultar |
| `F3 / Alt+3` | Resultado: mostrar, focar, ocultar |
| `F4 / Alt+4` | Saída: mostrar, focar, ocultar |
| `F11 / Alt+m` | Editor em tela cheia |
| `Tab / Shift+Tab` | Mudar foco (fora do editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Mover foco |
| `Esc` | Voltar ao editor (fora do editor; só no teclado padrão) |

`F1`–`F4` (ou `Alt+1`–`Alt+4`) mostram e focam um painel oculto, focam um painel visível e
ocultam o painel quando ele já está em foco. Resultado e Saída dividem o painel inferior.

**Arquivos** (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Abrir arquivo / expandir pasta |
| `a` | Novo arquivo |
| `A` | Nova pasta |
| `r` | Renomear |
| `d` | Excluir arquivo (ou pasta) |
| `/` | Filtrar árvore |

**Bancos** (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Expandir / recolher nó |
| `a` | Nova conexão |
| `e` | Editar conexão |
| `d` | Excluir conexão |
| `R` | Recarregar metadados |
| `/` | Filtrar árvore |

**Resultado** (painel em foco)

| Tecla | Ação |
|---|---|
| `[` | Resultado anterior |
| `]` | Próximo resultado |
| `Enter` | Ver valor |
| `y / Ctrl+C` | Copiar seleção |
| `Y` | Copiar como… |
| `e` | Exportar… |
| `Ctrl+A` | Selecionar tudo |
| `/` | Buscar na grade |
| `n` | Próxima ocorrência |
| `N` | Ocorrência anterior |

`Shift` com uma tecla de movimento estende a seleção para um intervalo; `Ctrl+A`
seleciona tudo o que já foi carregado.

**Saída** (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Abrir SQL em novo console |
| `f` | Filtro: todas / aba / conexão da aba |
| `/` | Pesquisar no histórico |
| `v` | Ver SQL completo |
| `y` | Copiar SQL |

**Navegação** (Arquivos, Bancos, Resultado e Saída)

| Tecla | Ação |
|---|---|
| `↑` / `k` | Para cima |
| `↓` / `j` | Para baixo |
| `←` / `h` | Esquerda / recolher / ir ao pai |
| `→` / `l` | Direita / expandir / abrir arquivo |
| `PgUp` / `Ctrl+u` | Página acima |
| `PgDn` / `Ctrl+d` | Página abaixo |
| `Home` / `0` | Primeiro item (grade: primeira coluna) |
| `End` / `$` | Último item (grade: última coluna) |
| `Ctrl+Home` / `gg` | Primeira linha (grade: primeira célula) |
| `Ctrl+End` / `G` | Última linha (grade: última célula carregada) |

Com o teclado vim, cada tecla aparece também com o equivalente vim (`^` também é `0`). Contadores funcionam (`5j`, `3G`, `12gg`, até 99999); `gg` e `G` mantêm a coluna na grade de resultado, e `{n}G` além das linhas carregadas vai à última linha carregada enquanto busca mais linhas. As setas sempre funcionam.

**Vim** (teclado vim)

| Tecla | Ação |
|---|---|
| `i a I A o O` | Entrar no modo de inserção |
| `v / V / Ctrl+v` | Visual, visual de linha e visual de bloco |
| `u / Ctrl+r` | Desfazer / refazer |
| `.` | Repetir a última mudança |
| `gv` | Selecionar de novo |
| `/ ? n N * #` | Buscar no texto |
| `<Space>r` | Executar a consulta |
| `:w` | Salvar o arquivo |
| `:q` | Fechar a aba (ou sair) |
| `:q!` | Fechar descartando mudanças |
| `:wq` | Salvar e fechar |
| `:e {file}` | Abrir um arquivo |
| `:{N}` | Ir à linha N |
| `:s/a/b/g` | Substituir por padrão |
| `:noh` | Limpar o destaque da busca |

Com o teclado vim, `Esc` num painel só cancela um contador ou filtro pendente e mantém o foco; saia do painel com `F1`–`F4`, `Alt`+setas ou `Tab`.

`Ctrl+V` cola do clipboard do sistema quando há um (senão, do clipboard interno do
dbtui); colar pelo terminal continua funcionando como antes.

### Abas de resultado

Cada statement que devolve linhas ganha a sua aba de resultado, e um statement que falha
também (com o erro). Um statement sem linhas só mantém a aba (o resumo) se for o último e
nenhuma outra aba sobrar. Uma execução nova substitui todas as abas de resultado da aba de
editor; as abas de resultado não são salvas na sessão.

### Copiar e exportar

- `y` / `Ctrl+C` copia a seleção: uma célula copia o valor completo (`NULL` vira o texto
  `NULL`); um intervalo copia no formato de cópia atual (TSV com cabeçalho, por padrão).
  `Y` abre "Copiar como…" para trocar o formato e o cabeçalho, e a escolha vale para as
  próximas cópias da execução.
- `Enter` numa célula abre um visualizador com o valor completo (`w` quebra linhas, `y`
  copia). Valores JSON aparecem reindentados, mas a cópia entrega o texto original.
- `e` exporta o resultado para um arquivo. Formatos: CSV, TSV, JSON, JSON Lines,
  Markdown, SQL INSERT, HTML e texto alinhado. Em CSV e TSV um `NULL` vira campo vazio, em
  JSON e JSON Lines vira `null`, em SQL vira `NULL`, e em Markdown, HTML e texto alinhado
  vira o texto `NULL`; bytes saem completos em hexadecimal (`0x…`).
- O caminho padrão é `~/{nome da aba sem extensão}.{extensão}`; trocar o formato troca a
  extensão até você editar o caminho. Um arquivo existente pede confirmação. A gravação usa
  um temporário oculto `.{nome}.part` na mesma pasta e o renomeia no fim; falha ou
  cancelamento o apagam.
- Quando o resultado não está completo (há mais páginas), "todas as linhas" executa a
  consulta da aba de novo numa conexão nova e grava todas as linhas em streaming. Ela usa
  a conexão que produziu o resultado, mesmo que a aba tenha trocado de conexão depois; se
  essa conexão foi apagada, a exportação falha com um erro. `F9` cancela uma consulta em
  execução; sem execução, cancela a exportação em andamento.

**Clipboard.** Copiar sempre grava no clipboard interno do dbtui e envia uma sequência
OSC 52 ao terminal (funciona por SSH). Com um desktop local (macOS fora de SSH; Linux com
`DISPLAY` ou `WAYLAND_DISPLAY` e fora de SSH) também grava no clipboard do sistema.
Use `clipboard = "auto"` (padrão), `"osc52"` ou `"system"` no `config.toml`. O OSC 52 é
limitado a 1.000.000 bytes de base64; uma cópia maior não é enviada ao terminal e aparece
um aviso. No tmux, habilite com `set -g set-clipboard on`.

### Buscar e substituir

`Ctrl+F` abre a barra de busca na base do editor (uma seleção de uma linha vira o termo);
`Ctrl+H` mostra também a substituição. `Enter`/`↓` próxima ocorrência, `↑` anterior, `Tab`
alterna para a substituição (`Enter` ali substitui a ocorrência atual), `Alt+A` substitui
tudo (um único passo de undo), `Alt+C` / `Alt+W` / `Alt+R` alternam maiúsculas, palavra
inteira e regex (com regex ligado, `$1` e `${nome}` na substituição expandem grupos), `Esc`
fecha. Com a barra aberta, `Ctrl+C` / `Ctrl+X` / `Ctrl+V` copiam, recortam e colam no campo
ativo e `Delete` não faz nada, para nunca editarem o SQL atrás da barra. No máximo 10.000
ocorrências são destacadas.

### Paleta de comandos

`Ctrl+P` abre uma lista com busca aproximada de todas as ações; `Enter` executa. Digitar
`exp` acha "Exportar…", por exemplo.

### Saída

A Saída registra um `SELECT` grande na primeira página como `500+ linhas` (como no
DataGrip) e atualiza a entrada quando a consulta termina: a contagem final depois de
carregar todas as páginas (role até o fim, por exemplo com `Ctrl+End`), o erro se uma
página posterior falhar, ou as linhas carregadas até então (ainda com `+`) quando você a
interrompe. A entrada mantém o tempo até a primeira página. `f` alterna o filtro entre
todas as entradas, a aba atual e a conexão da aba; o filtro por aba também encontra
execuções de sessões anteriores de uma aba restaurada. `/` filtra as entradas carregadas
por SQL, conexão ou erro, sem diferenciar maiúsculas nem acentos.

### Sessão e rascunhos

O dbtui grava `session.toml` a cada 5 segundos quando algo mudou e ao sair: abas abertas
(arquivos pelo caminho no workspace, consoles com o texto), a conexão de cada aba,
cursores, a aba ativa e os painéis visíveis. Ao reabrir, tudo volta; um arquivo que sumiu
é descartado com um aviso. Como os consoles são salvos com a sessão, sair só pede
confirmação quando uma aba de arquivo tem alterações não salvas. Um `session.toml`
corrompido é renomeado para `session.toml.bak` e o dbtui abre com um console vazio e um
aviso.

A cada 5 segundos, cada aba suja cujo texto mudou também é gravada em
`drafts/<chave da aba>.sql`. Salvar ou fechar a aba apaga o rascunho, e sair normalmente
também. Depois de uma queda, um rascunho substitui o texto da aba restaurada com a mesma
chave (um passo de undo; a aba continua suja); um rascunho sem aba abre como console. Uma
mensagem na barra de status avisa quando isso acontece.

Só um dbtui por vez salva a sessão e os rascunhos de uma pasta de dados (ele trava o
`instance.lock` dela). Outro dbtui aberto sobre a mesma pasta avisa que a sessão e os
rascunhos dele não serão salvos: abre com um console vazio, nunca mexe nos arquivos do
primeiro e pede confirmação ao sair com consoles não salvos.

Um arquivo lembra a conexão escolhida para ele (`file-connections.toml`, indexado pelo
caminho no workspace); renomear ou apagar no painel Arquivos atualiza esse índice.

### Configuração

`~/.config/databasetui/config.toml` (todas as chaves são opcionais; um arquivo inválido
significa valores padrão e um aviso na barra de status):

```toml
language = "pt-BR"     # ou "en"; senão LANG/LC_ALL decide
clipboard = "auto"     # "auto", "osc52" ou "system"

[editor]               # padrões para consoles e para arquivos sem .editorconfig
indent_style = "space" # ou "tab"
indent_size = 4
# tab_width = 4        # padrão: indent_size
insert_final_newline = false
trim_trailing_whitespace = false
```

Para arquivos do workspace valem os `.editorconfig` dentro da pasta do workspace (os de
pastas acima da raiz são ignorados): `indent_style`, `indent_size`, `tab_width`,
`insert_final_newline` e `trim_trailing_whitespace`. Ao salvar, os ajustes viram um único
passo de undo.

### Limitações conhecidas

- Os statements são separados por `;` e linhas em branco, sem um parser SQL completo;
  por isso o corpo de um `CREATE TRIGGER ... BEGIN ...; END` (ou qualquer statement com
  `;` ou linha em branco) é dividido em pedaços inválidos.
- Quando uma seleção executa vários statements, um `SELECT` que não é o último para na
  primeira página de 500 linhas (registrado como `500+ linhas`) para não segurar os
  seguintes; execute-o sozinho para percorrer todas as linhas. Escritas com `RETURNING`
  sempre vão até o fim.
- Muitos terminais mandam `Ctrl+Backspace` como `Ctrl+H` (byte `0x08`), então ele abre o
  substituir em vez de apagar uma palavra.
- Exportar "todas as linhas" só re-executa statements somente de leitura (um `SELECT`, ou
  um `WITH` sem `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) numa conexão nova; para o
  resto só dá para exportar as linhas carregadas.
- Com o clipboard do sistema em uso, uma cópia muito grande é formatada na thread da
  interface e pode travá-la por um instante.
- Uma cópia acima do limite do OSC 52 (1.000.000 bytes de base64) não é enviada ao
  terminal; veja as notas sobre o clipboard acima.
- O `trim_trailing_whitespace` do `.editorconfig` também apara dentro de literais de
  string SQL de várias linhas.
- Um `.part` deixado por uma queda impede exportar para aquele destino até você removê-lo.
- O JSON reformatado no visualizador de valores serve só para leitura; copiar entrega o
  texto original.

### Idioma

A interface existe em inglês e português do Brasil. O idioma vem de `language = "en"` ou
`"pt-BR"` no `config.toml`; sem isso, `LANG`/`LC_ALL` começando com `pt` escolhe português
e qualquer outro valor, inglês.

### Arquivos e dados

| Caminho | Conteúdo |
|---|---|
| `~/.config/databasetui/config.toml` | configurações (`language`, `clipboard`, `[editor]`) |
| `~/.config/databasetui/connections.toml` | conexões salvas (nunca contém senhas) |
| `~/.local/share/databasetui/workspace/` | seus arquivos SQL (e seus `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | histórico de execução (modo 0600, últimas 5.000 entradas) |
| `~/.local/share/databasetui/session.toml` | abas abertas, conexões, cursores e painéis (modo 0600) |
| `~/.local/share/databasetui/file-connections.toml` | a conexão que cada arquivo do workspace lembra |
| `~/.local/share/databasetui/drafts/` | rascunhos de abas sujas, apagados ao sair normalmente (pasta 0700, arquivos 0600) |
| `~/.local/share/databasetui/instance.lock` | travado pelo dbtui dono da sessão e dos rascunhos (modo 0600) |

Defina `DATABASETUI_HOME=<dir>` para usar `<dir>/config` e `<dir>/data`.

## Roteiro

Detalhes em [docs/superpowers/plans/2026-11-28-roadmap.md](superpowers/plans/2026-11-28-roadmap.md).

| Marco | Objetivo |
|---|---|
| M1 | Fundação e SQLite ponta a ponta: painéis, abas de editor, executar o statement sob o cursor, grade paginada, histórico |
| M2 (concluído) | Produtividade de editor e resultado: copiar/exportar, buscar/substituir, paleta de comandos, restaurar sessão |
| M3 | Modo vim |
| M4 | PostgreSQL, MySQL e MariaDB |
| M5 | Túnel SSH |
| M6 | Autocomplete e snippets |
| M7 | EXPLAIN e formatação de SQL |
| M8 | Polimento: mouse, temas, atalhos remapeáveis, empacotamento |

## Compilar e testar

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Veja [CONTRIBUTING.md](../CONTRIBUTING.md) e [ARCHITECTURE.md](ARCHITECTURE.md) (em inglês).

## Licença

Licenciado sob [Apache License 2.0](../LICENSE-APACHE) ou [licença MIT](../LICENSE-MIT),
à sua escolha.
