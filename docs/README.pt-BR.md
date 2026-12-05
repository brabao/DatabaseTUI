# DatabaseTUI

Um cliente de banco de dados rápido para o terminal, com fluxo de trabalho parecido com
o DataGrip, escrito em Rust com [ratatui](https://ratatui.rs). O binário se chama `databasetui` (durante o desenvolvimento era `dbtui`; para continuar digitando o nome curto, `alias dbtui=databasetui`).

> **Status: em desenvolvimento inicial — o marco M8 (acabamento) está pronto.**
> Mouse, temas, teclas remapeáveis e binários prontos com instalador, sobre os planos
> EXPLAIN e o formatador de SQL (M7), o autocomplete e os snippets (M6), o túnel SSH
> (M5), os bancos de rede, as transações e as proteções para produção (M4), a fundação
> com SQLite (M1), a produtividade (M2) e o teclado vim (M3).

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
- **Modo vim (M3):** um teclado vim opcional para o editor (modos normal, inserção,
  visual, visual de linha e visual de bloco, operadores, text objects, contadores, `.`,
  busca, comandos `:` e um registrador ligado ao clipboard) e navegação vim nos painéis.
  Nos dois teclados, `/` filtra as árvores de Arquivos e Bancos e busca na grade de
  Resultado.
- **Bancos de rede (M4):** PostgreSQL 13+, MySQL 8.0+ e MariaDB 10.6+ ao lado do SQLite:
  formulário de conexão com "Testar conexão", TLS, senhas no keyring do sistema (ou
  pedidas quando não há um), todas as databases do PostgreSQL na árvore, uma conexão e
  uma database por aba, e cancelamento de verdade no servidor (`F9`).
- **Transações (M4):** modo autocommit ou manual por aba, `F7` commit e `F8` rollback,
  indicadores `TX` / `TX!` / `TX?` / `MANUAL`, e uma pergunta antes de fechar uma aba com
  transação aberta.
- **Segurança (M4):** conexões de produção marcadas com um `●` vermelho que confirmam
  statements destrutivos antes de executá-los, e erros do banco com linha e coluna ("ir
  para o erro" pela Saída).
- **Túnel SSH (M5):** alcance um banco por um bastion (ou uma cadeia deles) usando o seu
  `~/.ssh/config`, o ssh-agent ou arquivos de chave, com confirmação da chave do host e
  senhas pedidas dentro do app. Veja [Túneis SSH](#túneis-ssh).

- **Autocomplete e snippets (M6):** uma lista de sugestões no estilo do DataGrip, com
  palavras-chave, funções, schemas, tabelas, colunas, aliases e cláusulas `JOIN … ON`
  montadas a partir das chaves estrangeiras, e snippets com placeholders. Funciona nos
  dois teclados e nunca atrapalha a digitação. Veja
  [Autocomplete e snippets](#autocomplete-e-snippets).

- **EXPLAIN (M7):** `Ctrl+E` mostra o plano do statement sob o cursor como uma árvore numa
  aba Plan, e `Alt+E` o executa com `EXPLAIN ANALYZE` e sempre desfaz. Veja
  [EXPLAIN](#explain).
- **Formatar SQL (M7):** `Ctrl+Alt+L` (ou `Alt+Shift+F`) reorganiza o arquivo ou as linhas
  selecionadas, e o vim ganha o operador `=`. Só muda espaços e a caixa das
  palavras-chave. Veja [Formatar SQL](#formatar-sql).

- **Acabamento (M8):** o mouse nos painéis e no editor (veja [Mouse](#mouse)), um tema
  truecolor com alternativa de 256 cores, um tema claro e cores próprias (veja
  [Tema](#tema)), atalhos remapeáveis (veja [Remapear teclas](#remapear-teclas)), painéis
  redimensionáveis com `Alt+Shift`+setas e binários prontos para Linux e macOS com um
  instalador de uma linha (veja [Instalar](#instalar)).

Em seguida: os canais de distribuição listados nos follow-ups (crates.io, Homebrew, AUR,
`.deb` e `.rpm`). Veja o roteiro abaixo.

Também disponível em: [English](../README.md).

## Uso

### Instalar

Há binários prontos para Linux (x86_64 e aarch64, estáticos, para qualquer distribuição) e
macOS (Apple silicon e Intel) na [página de releases](https://github.com/brabao/DatabaseTUI/releases).
O instalador escolhe o da sua máquina, confere o SHA-256 e copia o `databasetui` para
`~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
# um release específico, outra pasta:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.1.0 --to ~/bin
```

- `--to PASTA` (ou `DATABASETUI_INSTALL_DIR=PASTA`) instala em outro lugar; a pasta é
  criada se faltar. `--version vX.Y.Z` escolhe o release; `--help` mostra tudo.
- Ele precisa do `curl` e só baixa por HTTPS (um redirecionamento para HTTP simples é
  recusado), nunca usa `sudo` e não escreve nada fora dessa pasta. Se a pasta não estiver
  no `PATH`, ele mostra a linha para adicionar.
- Para ler o script antes: baixe o `install.sh`, leia e rode `sh install.sh`.

O checksum pega um download corrompido; ele não prova de onde o arquivo veio. Cada arquivo
tem um atestado de procedência assinado que o liga ao workflow de release deste
repositório e à tag do release. Para conferir, baixe o arquivo e verifique com o
[GitHub CLI](https://cli.github.com), indicando o release (aqui `v0.1.0`):

```sh
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \
  --source-ref refs/tags/v0.1.0 \
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml
```

Os arquivos se chamam `databasetui-<alvo>.tar.gz`, com `<alvo>` entre
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` e
`x86_64-apple-darwin`; cada um traz o binário, as licenças, o README e o changelog. Veja o
[SECURITY.md](../SECURITY.md#verifying-a-release-binary) (em inglês) para conferir um
binário à mão.

Do código-fonte, com Rust 1.94 ou mais novo (o binário vai para `~/.cargo/bin`):

```sh
cargo install --locked --git https://github.com/brabao/DatabaseTUI
```

Para desinstalar, apague o binário (`rm ~/.local/bin/databasetui`, ou
`cargo uninstall databasetui`). Suas configurações, conexões e arquivos SQL ficam nas
pastas que o `databasetui --help` lista (veja [Arquivos e dados](#arquivos-e-dados));
apague-as também para remover tudo.

### Rodar

```sh
databasetui
# de um clone: cargo run --release
# ou: cargo build --release && ./target/release/databasetui
```

`databasetui --version` e `databasetui --help` (uso e as pastas que ele usa) são as
únicas opções.

Para experimentar com dados de exemplo, crie um banco SQLite de demonstração (50 clientes,
1200 pedidos) e adicione-o no painel Bancos com `a` (o caminho pode começar com `~`;
caminhos relativos são resolvidos a partir do diretório atual):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # usa o sqlite3, ou `cargo run --example demo_db` se não houver
```

Depois pressione `F6` para escolher essa conexão na aba atual, digite
`select * from orders;` e pressione `F5`.

Para experimentar um banco de rede, suba um dos servidores do `compose.yaml` (Docker com o
plugin Compose) e adicione uma conexão `postgres` para o host `127.0.0.1`, porta `54318`,
usuário e database `dbtui`, com a senha escrita no `compose.yaml`:

```sh
docker compose up -d --wait pg18   # também: pg13, mysql80, mysql84, mariadb106, mariadb114
```

### Atalhos de teclado

As tabelas abaixo reproduzem o que a ajuda (`F12`) mostra; um teste confere que elas
batem com a tabela de atalhos em `src/app/keys.rs`. Na ajuda, uma tecla de digitação que só
vale fora do editor (como o `?` de `F12 / ?`) leva um `*`. São as teclas padrão: qualquer uma
pode ser trocada no `config.toml` (veja [Remapear teclas](#remapear-teclas)).

**Globais**

| Tecla | Ação |
|---|---|
| `F5 / Ctrl+Enter` | Executar |
| `Ctrl+E` | Explain |
| `Alt+E` | Explain analyze |
| `Ctrl+Alt+L / Alt+Shift+F` | Formatar SQL |
| `F9` | Cancelar execução |
| `F7` | Commit |
| `F8` | Rollback |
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
| `F11 / Alt+M` | Editor em tela cheia |
| `Tab / Shift+Tab` | Mudar foco (fora do editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Mover foco |
| `Alt+Shift+←` | Mover divisória para a esquerda |
| `Alt+Shift+→` | Mover divisória para a direita |
| `Alt+Shift+↑` | Mover divisória para cima |
| `Alt+Shift+↓` | Mover divisória para baixo |
| `Esc` | Voltar ao editor (fora do editor; só no teclado padrão) |

`F1`–`F4` (ou `Alt+1`–`Alt+4`) mostram e focam um painel oculto, focam um painel visível e
ocultam o painel quando ele já está em foco. Resultado e Saída dividem o painel inferior.

**Redimensionar.** `Alt+Shift+←→↑↓` movem a divisória mais próxima (2 colunas ou 1 linha por
toque): `←`/`→` movem a borda da coluna esquerda; `↑`/`↓` movem a borda entre Arquivos e
Bancos quando um deles está em foco, e a borda acima do painel inferior quando o foco está no
editor ou embaixo. Os tamanhos são porcentagens do terminal, ficam na sessão e param nos
mínimos (a coluna esquerda a partir de 16 colunas, deixando 40 para o editor; Arquivos e
Bancos com 3 linhas cada). "Restaurar tamanhos dos painéis" na paleta volta aos padrões
(22% / 40% / 40%). Quando a barra de abas não comporta todas, `‹` e `›` marcam as abas
escondidas de cada lado.

`Ctrl+Alt+L` bloqueia a tela em vários desktops Linux (KDE, Xfce, Cinnamon); por isso
`Alt+Shift+F` também formata. A formatação vale para as linhas selecionadas ou para o
arquivo inteiro, só muda espaços e a caixa das palavras-chave, num único passo de undo
(veja Configuração).

**Arquivos** (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Abrir arquivo / expandir pasta |
| `a` | Novo arquivo |
| `A` | Nova pasta |
| `r` | Renomear (só a caixa, `a.sql` para `A.sql`, funciona também em sistemas de arquivos sem distinção de caixa) |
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

**Plano** (painel em foco, numa aba de resultado que mostra um plano)

| Tecla | Ação |
|---|---|
| `[` | Resultado anterior |
| `]` | Próximo resultado |
| `Enter` | Expandir / recolher nó do plano |
| `←` / `h` | Recolher nó / ir ao pai (bruto: rolar ←) |
| `→` / `l` | Expandir nó do plano (bruto: rolar →) |
| `v` | Detalhes do nó do plano |
| `r` | Plano: árvore / texto bruto |
| `y` | Copiar texto do plano |

A árvore, o texto bruto e a lista de nós andam com as teclas de navegação abaixo (`↑`
`↓`, `PgUp` `PgDn`, `Home` `End` e, com vim, `j` `k` `gg` `G`).

**Saída** (painel em foco)

| Tecla | Ação |
|---|---|
| `Enter` | Ir para o erro (nas outras entradas: abrir SQL em novo console) |
| `o` | Abrir SQL em novo console |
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

Com o teclado vim, cada tecla aparece também com o equivalente vim (`^` também é `0`;
`Ctrl+u` / `Ctrl+d` andam meia página). Contadores funcionam (`5j`, `3G`, `12gg`, até
99999); `gg` e `G` mantêm a coluna na grade de resultado, e `{n}G` além das linhas
carregadas vai à última linha carregada enquanto busca mais linhas. As setas sempre
funcionam.

**Autocomplete** (editor, nos dois teclados; no vim, no modo inserção)

| Tecla | Ação |
|---|---|
| `Ctrl+Space / Ctrl+@` | Abrir a lista agora |
| `Enter / Ctrl+Y` | Aceitar a sugestão |
| `Tab` | Aceitar e substituir o resto da palavra |
| `↑ / ↓ / Ctrl+N / Ctrl+P` | Mover na lista |
| `Esc / Ctrl+E` | Fechar só a lista |
| `prefix+Tab` | Expandir o prefixo de snippet |
| `Tab / Shift+Tab` | Campo seguinte / anterior do snippet |

`Ctrl+P` é a paleta de comandos enquanto a lista está fechada; com a lista aberta ele
sobe. Com o teclado vim, `Ctrl+N` / `Ctrl+P` no modo inserção abrem a lista, como no
próprio vim, então a paleta se alcança com `Esc` e depois `Ctrl+P`. Veja
[Autocomplete e snippets](#autocomplete-e-snippets).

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
| `<Space>e` | EXPLAIN da consulta |
| `<Space>E` | EXPLAIN ANALYZE da consulta |
| `<Space>f` | Formatar SQL (o arquivo ou a seleção) |
| `={motion} / == / =` | Formatar linhas (movimento, linha, seleção) |
| `:w` | Salvar o arquivo |
| `:q` | Fechar a aba (ou sair) |
| `:q!` | Fechar descartando mudanças |
| `:wq` | Salvar e fechar |
| `:e {file}` | Abrir um arquivo |
| `:{N}` | Ir à linha N |
| `:s/a/b/g` | Substituir por padrão |
| `:noh` | Limpar o destaque da busca |

A ajuda só mostra esta seção com o teclado vim ligado; veja o [Modo vim](#modo-vim) para
tudo o que ele suporta. Com o teclado vim, `Esc` num painel só cancela um contador,
filtro ou busca pendente e mantém o foco; saia do painel com `F1`–`F4`, `Alt`+setas ou
`Tab`.

No teclado padrão, `Ctrl+V` cola do clipboard do sistema quando há um (senão, do
clipboard interno do databasetui); colar pelo terminal continua funcionando como antes. No vim,
`Ctrl+v` começa um visual de bloco e `p` / `P` colam.

### Conectar ao PostgreSQL, MySQL e MariaDB

No painel Bancos, `a` abre o formulário de conexão, `e` edita a conexão selecionada e `d`
a exclui. No formulário, `Tab` / `↓` e `Shift+Tab` / `↑` andam entre os campos, `Espaço`
ou `←` / `→` trocam uma opção, `Enter` salva, `Ctrl+T` testa a conexão e `Esc` fecha o
formulário.

| Campo | Significado |
|---|---|
| Nome | O nome mostrado na árvore e nas abas |
| Tipo | `sqlite`, `postgres`, `mysql` ou `mariadb`; trocá-lo sugere a porta padrão (5432 ou 3306), a não ser que você tenha digitado uma |
| Caminho | Só SQLite: o arquivo do banco |
| Host, Porta, Usuário | Onde e como quem conectar |
| Senha | Digitada mascarada (`•`). Ao editar, deixe vazia para manter a senha salva |
| Modo da senha | `keyring` (padrão), `perguntar` ou `nenhuma`; veja abaixo |
| Database | A database a abrir (PostgreSQL) ou o schema padrão (MySQL, MariaDB); vazio usa o padrão do servidor |
| TLS | `disable`; `prefer` (padrão: TLS quando o servidor oferece, sem TLS se não); `require` (TLS, sem conferir o certificado); `verify-ca` (o certificado precisa ser assinado por uma CA confiável); `verify-full` (confere também o nome do host) |
| CA | Só com `verify-ca` / `verify-full`: um arquivo PEM confiável além das raízes do sistema |
| Túnel SSH | Bancos de rede: `não` (padrão) ou `sim`; veja [Túneis SSH](#túneis-ssh) |
| SSH host, SSH usuário, SSH porta, SSH chave | Com o túnel ligado: um alias do `ssh_config` ou um nome de host, e substituições opcionais do que o `~/.ssh/config` diz |
| Segredos SSH | `keyring` (padrão), `ask` ou `none`: onde ficam senhas SSH e passphrases de chave |
| Produção | Marca a conexão como de produção (veja [Conexões de produção](#conexões-de-produção)) |
| Transações | `padrão` (manual em conexões de produção, autocommit nas outras), `auto` ou `manual` |

**Testar conexão** (`Ctrl+T`) conecta em segundo plano, sem salvar, e mostra
`OK — {produto} {versão}` ou o erro abaixo dos campos; `Esc` interrompe um teste em
andamento e mantém o formulário. Conectar nunca trava a interface e desiste depois de
`connect_timeout_secs` (10 segundos por padrão, veja [Configuração](#configuração));
`F9` numa aba que ainda está conectando desiste na hora.

**Senhas.** O databasetui nunca grava uma senha em arquivo, log, histórico ou mensagem. Com
`keyring`, a senha fica no keyring do sistema (o Secret Service no Linux, como o GNOME
Keyring ou o KWallet; o Keychain no macOS) no serviço `databasetui`: a digitada no
formulário, ao salvar, e a digitada no diálogo de senha, depois que ela funciona. Com
`perguntar`, ela é pedida na primeira vez que uma conexão precisa dela e fica na memória
até você sair. Com `nenhuma`, nenhuma senha é enviada (autenticação trust ou peer); o
databasetui ignora `PGPASSWORD`, `.pgpass` e as outras variáveis `PG*`, então uma conexão só
usa o que está salvo nela. Quando falta a senha ou o servidor a recusa, um diálogo a pede
(com a mensagem do servidor) e a ação que precisava da conexão (executar, expandir a
árvore, exportar, testar) continua; `Esc` desiste. Excluir uma conexão apaga a senha
dela, e trocar o Tipo descarta a senha salva (ela é de outra conta).

Quando não há keyring utilizável (nenhum Secret Service rodando, um erro ou nenhuma
resposta em 5 segundos, por exemplo enquanto ele espera ser desbloqueado), o databasetui avisa
uma vez por execução e guarda as senhas só na memória: elas são pedidas de novo na
próxima vez que você abrir o app.

**Databases e abas.** Uma conexão PostgreSQL lista sob o seu nó todas as databases do
servidor que aceitam conexão (os templates ficam de fora), com a padrão marcada com `*`;
cada database expandida abre a sua própria conexão para os metadados. MySQL e MariaDB
listam os schemas direto, como o SQLite. `F6` escolhe a conexão da aba e depois a
database (a lista carrega em segundo plano, com a database padrão selecionada). O rótulo
da aba fica `[conexão/database] título`. Escolher outra database abre uma sessão nova no
PostgreSQL e executa `USE` no MySQL e no MariaDB; um `USE` que você mesmo executa também
atualiza o rótulo. Os arquivos e a sessão lembram a database de cada aba.

**Versões do servidor.** Servidores mais antigos que PostgreSQL 13, MySQL 8.0 e MariaDB
10.6 geram um aviso na barra de status, uma vez por conexão e execução, e o databasetui conecta
mesmo assim. Um servidor MariaDB salvo como `mysql` (ou o contrário) é usado como o que
ele realmente é, com um aviso.

**Valores.** Os statements que você digita usam o protocolo de texto, então toda coluna
chega como texto e é mostrada conforme o tipo: inteiros, floats e decimais (um inteiro
grande demais para 64 bits, como um `BIGINT UNSIGNED` grande, vira decimal), booleanos
(só no PostgreSQL; o `TINYINT(1)` do MySQL continua número, como o servidor diz), bytes,
JSON, UUIDs, datas e horas como o servidor as escreve. Tipos que o databasetui não conhece
(enums, arrays, geometria, extensões) aparecem como texto e nunca fazem a consulta
falhar. As sessões MySQL e MariaDB mantêm o `sql_mode` e o fuso horário do servidor, como
o cliente oficial.

**Cancelar.** `F9` envia o cancelamento do próprio banco por uma conexão extra curta
(`pg_cancel_backend` no PostgreSQL, `KILL QUERY` no MySQL e no MariaDB), um por toque; se
o statement não parar em 5 segundos, toque de novo. O databasetui espera o cancelamento
terminar antes de começar qualquer outra coisa naquela conexão, então um cancelamento
atrasado nunca atinge o statement seguinte; se a conexão extra não responder em 5
segundos, ele fecha a conexão da aba (a próxima execução reconecta). Um pedido de
cancelamento que falha aparece na barra de status e a consulta continua.

Uma execução nova numa aba cujo resultado ainda tem linhas a buscar primeiro cancela esse
resultado no servidor. Dentro de uma transação PostgreSQL, onde cancelar abortaria a
transação inteira, o databasetui lê e descarta as linhas restantes
(`Descartando o resultado…`); `F9` então pergunta antes de cancelar mesmo assim. Uma
execução nova enquanto um statement de uma transação aberta ainda roda também pergunta,
exceto no MySQL e no MariaDB: cancelá-lo aborta a transação no PostgreSQL, e no SQLite
interromper uma escrita desfaz a transação inteira. Um `Ctrl+E` ou `Alt+E` em andamento não
pergunta: cancelá-lo só volta até o seu savepoint (o plano do SQLite não escreve nada), e a
transação continua aberta. Se um cancelamento não alcança o servidor em 5 segundos, a
conexão da aba é fechada e uma transação aberta se perde, para um plano como para uma
consulta.

Se a conexão cair (o servidor reiniciou, a rede falhou), a aba fica livre, a mensagem diz
quando uma transação aberta foi perdida e a próxima execução reconecta.

### Túneis SSH

Ligue **Túnel SSH** no formulário da conexão (PostgreSQL, MySQL e MariaDB; SQLite é um
arquivo local) para alcançar um banco que só um bastion enxerga. O databasetui abre a conexão
SSH sozinho, em segundo plano (não precisa do binário `ssh`, exceto para um
`ProxyCommand`), e o driver do banco fala com um socket Unix privado que o túnel encaminha
para o host e a porta do banco do formulário. O túnel é compartilhado por todas as abas e
sessões da mesma conexão salva e fecha cerca de um minuto depois do último uso.

No `connections.toml` o túnel é uma subtabela da conexão:

```toml
[[connection]]
id = "pedidos"
name = "pedidos"
kind = "postgres"
host = "db.interno"         # o host do banco, como o bastion o enxerga
port = 5432
user = "app"

[connection.ssh]
host = "bastion-prod"       # um alias do ~/.ssh/config, ou um nome de host / IP
# user = "eu"               # opcional: sobrepõe o ~/.ssh/config
# port = 22022
# identity_file = "~/.ssh/id_ed25519"
secrets = "keyring"         # keyring | ask | none (senhas SSH e passphrases)
```

**Precedência**, como em `ssh -l usuario -p porta -i chave alias`: um campo preenchido no
formulário, depois o `~/.ssh/config`, depois o `/etc/ssh/ssh_config`, depois os padrões do
OpenSSH (porta 22, o seu usuário local, `~/.ssh/id_{rsa,ecdsa,ecdsa_sk,ed25519,ed25519_sk}`).
Uma chave dada no formulário é tentada antes das linhas `IdentityFile`. O formulário mostra,
enquanto você digita, o que o `~/.ssh/config` dá para cada campo vazio e os saltos. O config
é relido a cada túnel novo, então editá-lo não pede reinício.

**LocalForward.** Se o alias tem um `LocalForward 33306 db.interno:3306`, o formulário
oferece o destino como Host e Porta do banco (uma vez, até você mudá-los), porque esse é o
endereço que o bastion enxerga. O encaminhamento em si nunca é aberto.

**O que é lido do `~/.ssh/config`.** Padrões de `Host` (`*`, `?`, `!`), `Match` com `all`,
`host`, `originalhost`, `user` e `localuser` (`final` e `canonical` valem como verdadeiros),
`Include` (globs, até 16 níveis) e os tokens `%%`, `%h`, `%p`, `%r`, `%u`, `%n`, `%d`, `%l`,
`%L`, `%i`, `%k` e `%j` onde o OpenSSH os aceita, além de `~` e `${VAR}`. O primeiro valor
vence; `IdentityFile` e `CertificateFile` acumulam.

| Grupo | Palavras-chave |
|---|---|
| Destino | `HostName`, `Port`, `User`, `HostKeyAlias` |
| Chaves | `IdentityFile`, `CertificateFile`, `IdentitiesOnly`, `IdentityAgent`, `AddKeysToAgent` (ignorada: o databasetui nunca coloca chaves no agent) |
| Métodos | `PubkeyAuthentication`, `KbdInteractiveAuthentication`, `PasswordAuthentication`, `PreferredAuthentications`, `BatchMode`, `NumberOfPasswordPrompts` |
| Saltos | `ProxyJump` (uma cadeia, `user@host:porta`, ou `none`), `ProxyCommand` (executado com `sh -c`; `none` desliga) |
| Chaves de host | `UserKnownHostsFile`, `GlobalKnownHostsFile`, `StrictHostKeyChecking`, `HashKnownHosts` |
| Tempo | `ConnectTimeout`, `ServerAliveInterval`, `ServerAliveCountMax` |
| Formulário | `LocalForward` (só para sugerir host e porta do banco) |

As outras palavras-chave são ignoradas. As que mudariam o comportamento e não são
suportadas (`ControlMaster`, `ControlPath`, `ProxyUseFdpass`, `CanonicalizeHostname`)
aparecem como avisos sob os campos e no resultado do Testar conexão. `RevokedHostKeys` e
`KnownHostsCommand` decidem se uma chave de host é confiável; com qualquer valor diferente
de `none` a conexão é recusada (ainda não são suportados). Um bloco `Match` com critério não
suportado (`exec`, `localnetwork`, `tagged`) é ignorado, o que pode descartar um
`ProxyJump`; um aviso informa. Os avisos de um túnel recém-estabelecido (estes e os do
login: agente inacessível, arquivo de chave ausente, `known_hosts` não gravável) também
aparecem uma vez na barra de status ao conectar.

**Autenticação.** Os métodos são tentados na ordem do OpenSSH, respeitando
`PreferredAuthentications`: o seu **ssh-agent** (`SSH_AUTH_SOCK`, ou `IdentityAgent`),
depois **arquivos de chave** (ed25519, ECDSA e RSA; formatos OpenSSH e PKCS#8; com
certificados), depois **senha**, depois **keyboard-interactive**. Uma chave com passphrase
que não está no agent pede a passphrase num diálogo; uma senha, uma passphrase ou uma
pergunta keyboard-interactive (um código de uso único, por exemplo) é pedida do mesmo jeito,
com o texto do próprio servidor, e uma resposta errada pergunta de novo (`A resposta
anterior foi recusada`). Vários fatores em sequência (chave e depois um código) funcionam.

**Chaves de host.** O databasetui lê os mesmos arquivos `known_hosts` do OpenSSH
(`UserKnownHostsFile` e `GlobalKnownHostsFile`; nomes com hash e `@revoked` são entendidos;
linhas `@cert-authority` não). Um host desconhecido abre um diálogo com o host, o algoritmo,
o fingerprint e o arquivo onde a chave seria gravada: `y` confia na chave e a grava no
primeiro `UserKnownHostsFile`, `n` ou `Esc` recusa; `Enter` não faz nada, de propósito. Com
`StrictHostKeyChecking yes` um host desconhecido é erro, e com `accept-new` ou `no` ele é
gravado sem perguntar. **Uma chave de host que mudou é sempre erro** (com o aviso no estilo
do OpenSSH e o arquivo e a linha a corrigir), em qualquer modo e sem pergunta. Se a chave não
puder ser gravada, ela vale só para esta execução, e a mensagem diz por quê.

**Segredos.** Como as senhas do banco, senhas SSH e passphrases de chave seguem a opção
**Segredos SSH**: `keyring` guarda o que você digitou depois que funcionou (no keyring do
sistema, sob o serviço `databasetui`, só para o último salto da cadeia), `ask` mantém na
memória até você sair e `none` nunca guarda. Respostas keyboard-interactive (códigos de uso
único) nunca são guardadas. Nada é gravado no `connections.toml`.

**Testar conexão** (`Ctrl+T`) abre um túnel separado, confere que o bastion consegue abrir o
host e a porta do banco, conecta ao banco e mostra
`SSH ok: <host> (<algoritmo>) · <produto> <versão>`, então uma falha diz em que etapa
ocorreu. Se o túnel cair com a conexão aberta, a aba diz `Túnel SSH caiu` e a próxima
execução o reconecta.

**Não suportado:** Windows; Kerberos/GSSAPI; `@cert-authority` no `known_hosts`; chaves FIDO
(`sk-*`) fora do agent e chaves DSA; reaproveitar o `ControlMaster` do OpenSSH; agent
forwarding, `RemoteForward`, `DynamicForward`; `Match exec`, `localnetwork` e `tagged`, e a
canonização de nomes de host; colar um comando `ssh …` ou uma URL `ssh://`.

### Transações

Cada aba roda em modo **autocommit** (o padrão) ou **manual**. O campo Transações da
conexão define o modo inicial (`padrão` é manual em conexões de produção e autocommit nas
outras), e "Alternar autocommit/manual" na paleta de comandos (`Ctrl+P`; não tem atalho)
troca o da aba atual. Voltar para autocommit com uma transação aberta pede commit ou
rollback antes.

- No modo manual a transação abre sozinha: PostgreSQL e SQLite recebem um `BEGIN` antes
  do primeiro statement de uma execução quando não há transação aberta, e MySQL e MariaDB
  rodam com `SET autocommit = 0`. Os seus próprios `BEGIN`, `COMMIT`, `ROLLBACK` e
  savepoints valem nos dois modos, e `SET autocommit = …` no MySQL ou no MariaDB troca o
  modo da aba.
- No SQLite em modo rollback journal (não WAL), o `BEGIN` do modo manual antes de um
  `SELECT` mantém um lock de leitura no arquivo até o commit ou o rollback, e outros
  processos não conseguem gravar no banco enquanto isso. Conexões de produção começam no
  modo manual: encerre a transação com `F7` ou `F8` depois de ler, ou use autocommit.
- `F7` faz commit e `F8` faz rollback da transação da aba (os dois também estão na
  paleta).
- No PostgreSQL, statements que não rodam dentro de transação (`VACUUM`,
  `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`, `ALTER SYSTEM` e afins) rodam sozinhos
  no modo manual quando não há transação aberta. Com uma aberta, o databasetui os recusa antes
  de enviá-los, para que um erro previsível nunca aborte o seu trabalho.
- O rótulo da aba e a borda do editor mostram o estado: `TX` (há uma transação aberta),
  `TX!` (ela falhou: no PostgreSQL um erro dentro de uma transação faz com que ela só
  aceite rollback, e `F7` então faz rollback e avisa), `TX?` (desconhecido, por exemplo
  depois de um `CALL` no MySQL, cuja procedure pode fazer commit) e `MANUAL` (modo
  manual, sem transação aberta).
- O SQLite informa o estado real. Nos bancos de rede o databasetui acompanha os statements que
  executa e, no MySQL e no MariaDB, consulta o servidor depois de `CALL`,
  `SET … autocommit` e `USE`.

**Fechar com transação aberta.** Fechar a aba, `:q`, escolher outra conexão ou database
para ela, editar ou excluir a conexão dela, trocar o modo e sair do app perguntam antes
quando a transação dela está aberta (`TX`, `TX!` ou `TX?`): `C` faz commit, `R` faz
rollback, `Esc` cancela. Sair pergunta uma vez por aba, na ordem das abas. A ação só
continua depois que o commit ou o rollback dá certo (10 segundos no máximo); um commit
que falha mantém a aba aberta e mostra o erro. `:q!` faz rollback sem perguntar (é o
"descartar" do vim). Fechar o terminal não pergunta: a conexão cai e o servidor desfaz a
transação.

### Conexões de produção

Marque Produção no formulário de uma conexão e o databasetui:

- mostra um `●` vermelho antes do nome dela na árvore e antes do `[` das abas dela;
- abre as abas dela no modo manual (a não ser que o campo Transações diga `auto`);
- confere cada execução antes de enviá-la (`F5`, `Ctrl+Enter`, `<Space>r`, uma seleção)
  e, quando há um statement destrutivo, lista os statements perigosos e o motivo num
  diálogo "Conexão de produção": `Enter` executa tudo, `Esc` cancela tudo.

Destrutivo é `DELETE` ou `UPDATE` sem `WHERE` no próprio nível (um `WHERE` só dentro de
uma subquery não conta), também dentro de uma CTE (`WITH x AS (DELETE …)`) ou na forma
multi-tabela do MySQL; `DROP` de qualquer coisa; e `TRUNCATE`. `EXPLAIN ANALYZE` conta como
o statement que ele executa. Commit e rollback nunca perguntam.

### Erros e posições

Quando um statement falha e o banco diz onde, a barra de status mostra
`Linha L, coluna C: mensagem`; o cursor fica onde estava. Na Saída, `Enter` numa entrada
de erro vai até o erro: ativa a aba e põe o cursor no erro quando o statement ainda está
no mesmo lugar do editor, o encontra em outro ponto do texto quando ele mudou de lugar e,
senão, avisa que o statement não está mais no editor. Nas outras entradas `Enter` abre o
SQL num console novo, e `o` faz isso em qualquer entrada.

O PostgreSQL dá o caractere exato; MySQL e MariaDB dão uma linha (`at line N`), então o
cursor vai para o começo daquela linha do statement; a posição do SQLite é de melhor
esforço.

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
  consulta da aba de novo numa conexão nova e grava todas as linhas em streaming. Por ser
  outra conexão, ela não vê o que a aba mudou e ainda não confirmou (modo manual ou
  transação aberta). Ela usa
  a conexão que produziu o resultado, mesmo que a aba tenha trocado de conexão depois; se
  essa conexão foi apagada, a exportação falha com um erro. Ela conecta com a mesma senha
  e o mesmo limite de tempo da aba: enquanto conecta, o diálogo mostra `Conectando…` e
  `Esc` cancela. `F9` cancela uma consulta em execução; sem execução, cancela a exportação
  em andamento.

**Clipboard.** Copiar sempre grava no clipboard interno do databasetui e envia uma sequência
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
`exp` acha "Exportar…", por exemplo. Com a [lista do autocomplete](#autocomplete-e-snippets)
aberta, `Ctrl+P` anda nela, e no modo inserção do vim ele abre a lista: aperte `Esc`
antes para chegar à paleta. "Recarregar metadados" e "Recarregar snippets" também estão
na paleta.

### Autocomplete e snippets

A lista de sugestões aparece sozinha enquanto você digita, abaixo do cursor, e funciona
igual nos teclados padrão e vim (no modo inserção). Cada linha mostra uma letra do tipo
(`k` palavra-chave, `f` função, `s` schema, `t` tabela, `v` view, `c` coluna, `a` alias,
`j` cláusula JOIN, `+` snippet), o nome com as letras encontradas em destaque e, à
direita, o detalhe (tipo e tabela de uma coluna, schema de uma tabela, argumentos de uma
função). O rodapé mostra a posição (`1/3`) e, quando há o que dizer, o estado dos
metadados (`carregando…`, `metadados: Ctrl+Space para conectar`, `metadados: erro`).
Aparecem no máximo 10 linhas por vez, e 200 são mantidas.

**O que sugere.** O analisador lê o statement em volta do cursor token a token, então
acompanha subconsultas, CTEs e aliases e continua funcionando com o statement incompleto:

- depois de `FROM`, `JOIN`, `UPDATE`, `INSERT INTO` e semelhantes: schemas e tabelas
  (views incluídas; as partições de uma tabela particionada do PostgreSQL ficam de
  fora);
- depois de `JOIN`: primeiro a cláusula inteira montada com as chaves estrangeiras entre
  as tabelas que já estão na consulta (`customers c ON c.id = o.customer_id`), depois as
  tabelas;
- depois de `alias.` ou `tabela.`: as colunas da tabela, com o tipo;
- depois de `schema.`: as tabelas do schema (ele carrega quando você digita o ponto);
- em `SELECT`, `WHERE`, `ON`, `GROUP BY` e afins: as colunas das tabelas da consulta,
  aliases, funções e palavras-chave;
- no início de um statement: snippets e palavras-chave.

A ordem é: cláusulas `JOIN` por chave estrangeira, aliases e colunas das tabelas da
consulta, tabelas do search path, snippets, funções, palavras-chave e, por último,
colunas de outras tabelas. Essas colunas só aparecem a partir de 2 caracteres digitados
(1 depois de `Ctrl+Space`) e casam no início de uma palavra. A busca é aproximada,
ignora maiúsculas e acentos e trata as corcovas do camelCase como início de palavra. Uma
coluna que existe em várias tabelas da consulta é inserida como `alias.coluna`. Um nome
que precisa de aspas (maiúsculas e minúsculas misturadas, espaço, palavra reservada) é
citado conforme o dialeto (`"…"` no PostgreSQL e no SQLite, crases no MySQL e no
MariaDB), e digitar `"Ped` completa `"Pedido"`. `keyword_case` (abaixo) define a caixa
das palavras-chave.

**Abrir e fechar.** A lista abre sozinha 60 ms depois da última tecla quando há algo a
oferecer, ou quando o schema que você digitou carrega (`auto_open_delay_ms`;
`auto_open = false` desliga). Colar, desfazer e mover o cursor nunca a abrem.
`Ctrl+Space` (`Ctrl+@` é a mesma tecla em muitos terminais) abre na hora e mostra
`nenhuma sugestão` por um instante quando nada serve (enquanto os metadados carregam ela
fica, com `carregando…`). As teclas estão na
tabela de [Atalhos de teclado](#atalhos-de-teclado). `Enter` ou `Ctrl+Y` substituem o que
você digitou do nome; `Tab` substitui também o resto da palavra sob o cursor. `Esc` ou
`Ctrl+E` só fecham a lista (no vim você continua no modo inserção; o próximo `Esc` sai
dele). Digitar um caractere que não faz parte de um nome fecha a lista e o digita. Com o
teclado vim, aceitar um item faz parte do insert: `.` repete o texto inserido e `u`
desfaz o insert inteiro.

**Snippets.** Um snippet é uma abreviação que expande para SQL com campos a preencher.
Escolha um na lista (`Tab` ou `Enter`) ou digite o prefixo e aperte `Tab` com a lista
fechada (como os live templates do DataGrip). Isso só vale onde snippets são oferecidos,
no início de um statement e em posições de palavra-chave, nunca dentro do nome de uma
coluna ou tabela, onde `Tab` continua indentando. Depois da expansão o primeiro campo
fica selecionado: digite para substituí-lo, `Tab` vai ao próximo campo, `Shift+Tab` ao
anterior, e o último `Tab` (ou `Esc`) encerra a sessão com o cursor em `$0`. Um campo que
aparece duas vezes (`$1` usado em dois lugares) é um espelho: copia o que você digita no
primeiro. Com o teclado vim, `u` e `.` tratam o snippet inteiro, com o que foi digitado
nele, como uma edição só. Os snippets embutidos:

| Prefixo | Expande para |
|---|---|
| `sel` | `SELECT * FROM tabela` |
| `selw` | `SELECT … FROM tabela WHERE condição` |
| `selc` | `SELECT count(*) FROM tabela` |
| `cnt` | `SELECT count(*) FROM tabela WHERE condição` |
| `ins` | `INSERT INTO tabela (colunas) VALUES (valores)` |
| `upd` | `UPDATE tabela SET coluna = valor WHERE condição` |
| `del` | `DELETE FROM tabela WHERE condição` |
| `cte` | `WITH nome AS (…) SELECT … FROM nome` |
| `join` | `JOIN tabela t ON t.id = outra` |
| `ljoin` | `LEFT JOIN tabela t ON t.id = outra` |
| `grp` | `SELECT coluna, count(*) FROM tabela GROUP BY coluna` |
| `ord` | `ORDER BY coluna DESC` |
| `case` | `CASE WHEN … THEN … ELSE … END` |

Os seus snippets ficam em `snippets.toml` na pasta de configuração, ao lado do
`config.toml` (`~/.config/databasetui/snippets.toml`):

```toml
[[snippet]]
prefix = "selw"                  # o que você digita antes do Tab
description = "SELECT … WHERE"   # opcional, aparece na lista
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
dialects = ["postgres", "mysql"] # opcional: postgres, mysql, sqlite (o mariadb usa mysql)
```

Num corpo, `$N`, `${N}` e `${N:padrão}` são campos (o padrão pode conter outros campos),
`$0` é onde o cursor termina (o fim do snippet quando falta), `\$`, `\}` e `\\` são
escapes, e um tab no corpo vira a indentação da aba. Numa string TOML `"""` a barra
invertida precisa ser dobrada (`\\$`; uma string `'''` a mantém como está). As linhas
depois da primeira mantêm a indentação da linha onde o snippet expande. Um snippet com o
mesmo prefixo de um embutido o substitui, só nos dialetos que ele lista (em todos, sem
`dialects`). O arquivo é lido quando o databasetui abre e por "Recarregar snippets" na paleta
de comandos. Um erro de sintaxe ou de TOML ignora o arquivo inteiro, mantém os
embutidos e escreve um aviso com a linha na Saída (`f` mostra entre "todas" as
entradas). As descrições dos embutidos são traduzidas quando o databasetui abre; o idioma não
muda enquanto ele roda.

**Metadados.** As sugestões vêm do mesmo cache do painel Bancos, carregado em segundo
plano numa conexão própria, então digitar nunca espera pela rede. O que vale saber:

- O carregamento para o autocomplete nunca pergunta nada. Ele só usa um túnel SSH que já
  esteja aberto, e quando uma conexão precisa de uma senha que não está no keyring (ou
  ainda não foi digitada) o rodapé da lista diz `metadados: Ctrl+Space para conectar`.
  Ler o keyring ao abrir o app faz parte de um carregamento silencioso, então um keyring
  bloqueado pode mostrar o pedido de desbloqueio do seu sistema.
- `Ctrl+Space` e "Recarregar metadados" na paleta de comandos são explícitos: podem
  pedir a senha, a passphrase ou a chave do host, e uma falha de conexão é escrita uma
  vez na Saída como aviso.
- "Recarregar metadados" é uma só ação da paleta. Pelo editor, recarrega os metadados da
  aba ativa sem mexer na árvore; pelo painel Bancos (`R` também), recarrega o nó
  selecionado.
- Depois que um DDL tem sucesso os metadados recarregam sozinhos: na hora no MySQL e no
  MariaDB (o DDL confirma implicitamente lá) e, no modo de transação manual, depois do
  Commit, inclusive um `COMMIT` ou `END` digitado.
- No PostgreSQL e no SQLite os schemas pesquisados são o `search_path` do servidor
  (SQLite: `main` e os bancos anexados). No MySQL e no MariaDB é a database da aba (o
  rótulo `[conexão/database]`), ou a database padrão da conexão antes de a aba escolher
  ou usar uma; sem nenhuma das duas, as databases são sugeridas.
- Uma conexão usada só pelo autocomplete é fechada quando nenhuma aba aberta a usa.

**Configuração.** No `config.toml`:

```toml
[completion]
auto_open = true            # abre sozinha enquanto digita
auto_open_delay_ms = 60     # de 0 a 1000
keyword_case = "preserve"   # "preserve" (como digitado), "upper" ou "lower"
```

### EXPLAIN

`Ctrl+E` (`<Space>e` no vim) mostra o plano do statement sob o cursor, ou dos statements
selecionados, sem executá-lo. `Alt+E` (`<Space>E`) o executa com `EXPLAIN ANALYZE`, e o
plano passa a mostrar também as linhas, os loops e os tempos reais. As duas ações também
estão na paleta de comandos. Um statement que já começa com `EXPLAIN` (ou `DESCRIBE`, ou
`ANALYZE` no MariaDB) não é explicado de novo: a barra de status manda rodá-lo com `F5`.

Um explain é uma execução como as outras: substitui as abas de resultado da aba do editor
(uma aba **Plan** por statement), o `F9` cancela, uma aba sem conexão pede uma, e cada
statement vira uma entrada na Saída (o resultado diz `plano`). Um erro do banco aponta para o
seu statement, não para o texto `EXPLAIN …` que o databasetui enviou.

| Banco | Plano estimado | `Alt+E` |
|---|---|---|
| PostgreSQL 13+ | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| MySQL 8.0.18+ | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| MySQL 8.0.16–8.0.17 | `EXPLAIN FORMAT=TREE` | o plano estimado, com uma nota |
| MySQL antes do 8.0.16 | `EXPLAIN FORMAT=JSON`: só o texto bruto | o mesmo, com uma nota |
| MariaDB 10.6+ | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| SQLite | `EXPLAIN QUERY PLAN` | o plano estimado, com uma nota (o SQLite não mede) |

**O `EXPLAIN ANALYZE` sempre é desfeito.** Ele executa o statement de verdade, então o databasetui
o envolve numa transação (ou, quando a aba tem uma transação aberta, num savepoint) que é
desfeita em qualquer saída: sucesso, erro e `F9`. Isso vale também para um `SELECT` simples,
porque um `SELECT` pode chamar funções que escrevem. Antes de um `Alt+E` em qualquer coisa
que não seja um `SELECT` somente de leitura, um diálogo avisa que o statement vai rodar de
verdade e será desfeito; numa conexão de produção é o diálogo de produção. O `Ctrl+E` simples
nunca pergunta, porque não executa nada. A exceção são as **tabelas não transacionais do
MySQL e do MariaDB (MyISAM, MEMORY)**: as escritas nelas não podem ser desfeitas, e o diálogo
avisa. Uma transação aberta continua como estava; só o savepoint `dbtui_explain` vem e vai.

**A aba Plan** mostra as operações como uma árvore, com o objeto, o custo, as linhas
(estimadas, e reais com o `Alt+E`), os loops, o tempo e a parcela de cada nó. O título diz
`estimado`, `ANALYZE` (uma consulta: nada foi escrito) ou `ANALYZE desfeito` (um statement
que escreve) e, quando o banco informa, os tempos de planejamento e de execução. O nó mais
caro (pelo tempo próprio com ANALYZE, senão pelo custo próprio) fica destacado, e uma
contagem de linhas errada por 10× ou mais é marcada. Em painéis estreitos somem primeiro as
colunas de loops, objeto e custo. As teclas estão na tabela do Plano acima: `Enter`, `←`/`→`
recolhem e expandem a árvore, `v` mostra todos os atributos de um nó (inclusive as condições
de filtro e de índice), `r` alterna para o texto bruto que o banco devolveu (JSON indentado,
o texto TREE ou a árvore do SQLite; role-o, inclusive de lado, com as teclas de navegação e
`←`/`→` ou `h`/`l`) e `y` o copia. O texto bruto não tem busca: copie-o com `y` para
procurar em outro lugar. Se o databasetui não consegue ler um plano (uma versão nova do
servidor), a aba mostra o texto bruto com uma nota.

### Formatar SQL

`Ctrl+Alt+L` formata o arquivo inteiro, ou as linhas que uma seleção toca (a seleção é
estendida a linhas inteiras). `Alt+Shift+F` faz o mesmo: o `Ctrl+Alt+L` é o atalho de
bloqueio de tela de vários desktops Linux (KDE, Xfce, Cinnamon), que o capturam antes de o
terminal ver. Também está na paleta de comandos. No vim, `<Space>f` formata o arquivo ou a
seleção visual e `=` é um operador (`=ip`, `==`, `=G`, `=` no visual; veja Modo vim). A
formatação inteira é um único passo de undo e o cursor fica sobre o mesmo token. Linhas cuja
primeira começa dentro de uma string, nome entre aspas, comentário ou corpo `$$` não são
formatadas (a barra de status avisa): lido dali, o interior desse literal seria tomado por
SQL. Um trecho que termina dentro de um deles o mantém inteiro. Pedida de um painel (as
teclas são globais), a barra de status diz qual aba foi formatada: `formatado: console-1`.

O layout é compacto: cada cláusula (`SELECT`, `FROM`, `JOIN`, `WHERE`, `GROUP BY`, …) começa
uma linha, o conteúdo fica nela quando cabe em `max_line_length` e, senão, uma lista quebra
um item por linha e uma condição quebra antes de cada `AND` / `OR`. Subqueries, chamadas de
função, `CASE` e `VALUES` seguem a mesma regra:

```sql
SELECT o.id, c.name, sum(i.total) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'
GROUP BY o.id, c.name
ORDER BY total DESC;
```

O formatador só muda espaços e a caixa das palavras-chave; todo resultado é conferido contra
a entrada (os mesmos tokens, na mesma ordem) e um statement que não passa fica como estava.
Nomes (tabelas, aliases, colunas, funções, tipos) mantêm a caixa onde são nomes: no MySQL,
nomes de tabela e aliases podem diferenciar maiúsculas de minúsculas (no Linux), então o
formatador nunca muda a caixa de um nome. Uma tabela ou um alias com nome de palavra-chave
também a mantém (`FROM t1, nulls first`), assim como uma coluna com nome de palavra-chave
numa lista de colunas, num item sozinho do `SELECT` ou do `ORDER BY` e no alvo de um `SET`
(`SELECT key, next`, `CREATE TABLE t (key int)`); fora disso, um nome de coluna que também é
palavra-chave (`WHERE key = 1`) pode mudar de caixa, o que não muda seu sentido (nomes de
coluna sem aspas ignoram a caixa em todos os bancos suportados). Algumas palavras-chave são
frases cujas palavras o lexer em parte lê como nomes (`WITH TIME ZONE`, `AT TIME ZONE`,
`LOCK IN SHARE MODE`, `CURRENT ROW`, `NULLS FIRST`, `TRUE`): suas palavras mudam de caixa
juntas, e as mesmas palavras fora de uma dessas frases (`SELECT time, mode`) são nomes e
mantêm a caixa. Ele formata `SELECT`, `WITH`, `VALUES`, `TABLE`, `INSERT`, `REPLACE`,
`UPDATE`, `DELETE`, `CREATE VIEW`, `CREATE TABLE` e `CREATE INDEX`; qualquer outro statement
(`ALTER`, `CREATE FUNCTION`, o corpo de um `CREATE TRIGGER … BEGIN … END`, `DO`, `SET`,
`GRANT`, …) fica exatamente como estava, e a barra de status os conta (`formatado; 2
statements não suportados ficaram como estavam`).

Os ajustes ficam no `config.toml` (veja [Configuração](#configuração)): `keyword_case`
(`upper`, o padrão, `lower` ou `preserve`), `lines_between_statements` (de 0 a 2, padrão 1) e
`max_line_length` (de 40 a 1000, padrão 120). Num arquivo do workspace, o `.editorconfig`
vence: `indent_style`, `indent_size` e `tab_width` definem a indentação (um tab conta
`tab_width` colunas e um caractere largo conta dois) e `max_line_length` a largura (`off` é
sem limite: as cláusulas continuam em linhas próprias, mas as listas nunca quebram). Consoles
usam o `[editor]` e o `[format]` do `config.toml`.

### Filtrar as árvores e buscar na grade

Valem nos dois teclados.

- `/` em Arquivos filtra o workspace inteiro (até 10.000 entradas; acima disso um aviso
  diz que o filtro foi limitado) e em Bancos os nós já carregados. Um nome casa quando
  contém o texto, sem diferenciar maiúsculas nem acentos; as pastas acima de uma
  ocorrência continuam visíveis. O título do painel mostra `/{texto}`. `Enter` encerra a
  digitação e mantém o filtro (outro `Enter` abre ou expande a seleção), `Esc` o apaga; a
  entrada selecionada continua selecionada (em Arquivos, com as pastas dela expandidas).
- `/` na grade de Resultado busca nas células carregadas do mesmo jeito; `Enter` vai à
  primeira ocorrência a partir do cursor, `n` / `N` à próxima / anterior (voltando ao
  início, com uma mensagem), e as células na tela que casam ficam destacadas. `Esc` apaga
  a busca.
- No teclado padrão, o primeiro `Esc` apaga um filtro ou busca aplicado e o seguinte
  volta ao editor; no vim, `Esc` nunca sai do painel.

### Modo vim

Ative com `keymap = "vim"` no `config.toml` (o padrão é `"standard"`), ou só para a
execução atual com "Alternar teclado padrão/vim" na paleta de comandos (`Ctrl+P`; não há
atalho). A troca pela paleta não é gravada: o databasetui nunca escreve o `config.toml`.
Trocar de teclado põe todas as abas no modo normal (ou de volta no editor padrão), fecha
um insert em andamento como um passo de undo e descarta as seleções visuais. No modo
inserção `Ctrl+N` e `Ctrl+P` abrem e andam na lista do autocomplete, como no próprio vim,
então a paleta é `Esc` e depois `Ctrl+P` (no modo normal `Ctrl+P` a abre direto).

**Modos.** Normal, inserção, visual, visual de linha e visual de bloco. O modo aparece à
esquerda da barra de status, seguido das teclas digitadas até então em notação vim
(`2d`, `g`, `<Space>`), e à direita da borda superior do editor. O cursor é um bloco no
normal e no visual, uma barra na inserção e nas linhas de entrada, e um sublinhado
enquanto um operador ou um char (`r`, `f`, `t`, …) está pendente; o teclado padrão e a
saída do app devolvem ao terminal o formato de cursor dele. No normal, `Esc` (ou
`Ctrl+C`) só cancela teclas pendentes.

**Comandos.** O que não está na lista é ignorado em silêncio no normal, como o vim sem
bipe.

- Movimentos: `h j k l w b e W B E 0 ^ $ gg G f F t T ; , % { }`, `Ctrl+d` / `Ctrl+u`
  (meia altura do editor; contador ignorado), `n N * #`, `/` e `?`; também as setas,
  `Home`, `End`, `PgUp` e `PgDn`. Contadores vão até 99999 (`3w`, `5j`, `12G`, `12gg`);
  dígitos além disso são ignorados.
- Operadores `d c y =` com movimento ou text object (`d2w`, `2dw`, `ci(`, `d/from<CR>`,
  `=ip`); `dd cc yy == D C x X s S Y J r ~ p P o O i a I A`; `u`, `Ctrl+r` e `.`; `gv`;
  `v V Ctrl+v`; `:`; `<Space>r`, `<Space>e`, `<Space>E` e `<Space>f`.
- Text objects: ``iw aw iW aW i" a" i' a' i` a` i( a( ib ab i) a) i[ a[ i] a] i{ a{ iB
  aB ip ap`` (contador em text object é ignorado). Os de aspas pegam o par na linha do
  cursor, ou o primeiro à frente nela; aspa dobrada dentro (`'it''s'`) é escape, como no
  SQL, e a barra invertida não é especial. Parênteses, colchetes e chaves atravessam
  linhas.
- Nos modos visuais: movimentos, text objects, `d x c s y p P r ~ u U J o O $ : =`,
  `<Space>r`, `<Space>e`, `<Space>E`, `<Space>f` e `F5`; `I` e `A` só no visual de bloco
  (onde `O` vai ao outro canto na mesma linha).
- Fora: macros, registradores nomeados, marcas além de `'<` e `'>`, `>` e `<`,
  `gu` / `gU`, modo de substituição (`R`), `Ctrl+a` / `Ctrl+x`, `H M L`, `zz`.

A inserção digita chars, `Enter` (mantendo a indentação), `Backspace`, `Delete` e `Tab`
(indenta conforme o `.editorconfig`); as setas, `Home`, `End`, `PgUp` e `PgDn` movem sem
sair dela (e o `.` as repete). `Esc` ou `Ctrl+C` volta ao normal com o cursor um char à
esquerda. Os acordes do insert do vim (`Ctrl+W`, `Ctrl+U`, `Ctrl+R`, `Ctrl+O`) não
existem. Colar pelo terminal digita o texto na inserção; no normal e no visual ele entra
no cursor como um `P` de chars (um passo de undo, continuando no normal).

**Atalhos globais vêm primeiro.** Todo atalho da tabela Globais funciona em qualquer modo
do vim, inclusive na inserção, e no meio de um comando pendente: `Ctrl+W` fecha a aba,
`Ctrl+H` abre o substituir, `Ctrl+F` a busca e `Ctrl+T` um console novo, como no teclado
padrão. O vim só usa acordes que a tabela deixa livres: `Ctrl+r`, `Ctrl+v`, `Ctrl+d`,
`Ctrl+u` e `Ctrl+c` (que é o `Esc`). A barra de busca (`Ctrl+F`, `Ctrl+H`) funciona como
sempre. A leader (`<Space>`) e as teclas depois dela podem ser trocadas no `[keys.vim]`
(veja [Remapear teclas](#remapear-teclas)). Por exemplo, com `,` de leader e `x` para o
EXPLAIN:

```toml
[keys.vim]
leader = ","
run = "r"        # ,r executa
explain = "x"    # ,x faz o EXPLAIN
explain_analyze = "X"
```

**Registrador e clipboard.** Há um registrador só, o padrão. Todo yank, delete e change
grava nele e também copia o texto para o clipboard (OSC 52 e, quando existe, o clipboard
do sistema — como o vim com `clipboard=unnamedplus`; valem os limites de
[Copiar e exportar](#copiar-e-exportar)). `p` / `P` leem o clipboard, então texto
copiado em outro lugar (uma célula da grade com `y`, outro programa) também cola: se for
o próprio texto do registrador, mantém o tipo dele (chars, linhas ou bloco); senão cola
como linhas se terminar em quebra de linha e como chars se não. Uma colagem cujo texto
chega do clipboard do sistema depois que o buffer mudou é descartada com uma mensagem.
Colar ou repetir um insert com mais de 10.000.000 chars é recusado (`Contador grande
demais`).

**Desfazer e repetir.** Uma mudança é um passo de undo: o comando e o insert que ele
abriu, um `.`, um `:s`, um insert em bloco com as cópias. `u` põe o cursor no início da
mudança. `.` repete a última mudança; `{n}.` troca o contador dela (depois de `d3w`,
`2.` apaga duas palavras). Uma mudança feita no visual se repete numa região do mesmo
formato a partir do cursor. Movimentos, yanks, `u` / `Ctrl+r` e comandos `:` não são
repetidos.

**Busca.** `/` (para frente) e `?` (para trás) recebem um padrão na
[sintaxe do crate `regex`](https://docs.rs/regex/latest/regex/#syntax), mais `\<` e `\>`
(limites de palavra, os dois viram `\b`) e `\c` / `\C` em qualquer ponto (sem / com
diferença de maiúsculas; `\c` ganha se aparecerem os dois). A busca diferencia
maiúsculas por padrão. `n` / `N` vão à próxima / anterior; depois do fim a busca volta
ao início com uma mensagem. Um padrão vazio (`/<CR>`) repete o último, e `/` e `?` também
funcionam depois de um operador (`d/from<CR>`). Enquanto você digita, as ocorrências do
que já foi digitado ficam destacadas (um padrão inválido não destaca nada e só dá erro
no `Enter`); depois do `Enter` elas continuam destacadas até o `:noh`, e uma busca nova
liga o destaque de novo. `*` / `#` buscam a palavra sob o cursor como palavra inteira,
diferenciando maiúsculas.

**Comandos `:`.** A linha de comando ocupa a última linha do editor. Ela aceita chars,
`Backspace` (na linha vazia, fecha), `Ctrl+U` (limpa), `Enter` e `Esc`; não há
histórico. Os atalhos globais continuam funcionando com ela aberta.

- `:w` salva o arquivo; num console sem arquivo abre o "Salvar como", como o `Ctrl+S`.
  `:w!` é igual.
- `:w {arquivo}` (ou `:w! {arquivo}`) salva como `{arquivo}`, um caminho relativo à raiz
  do workspace que precisa ficar dentro dela. Como o "Salvar como", cria um arquivo novo
  (com `.sql` quando o nome não tem extensão) e nunca sobrescreve um existente; dar o
  nome do próprio arquivo da aba só salva.
- `:q` fecha a aba como o `Ctrl+W` (uma aba com alterações não salvas pergunta antes); na
  última aba, sai como o `Ctrl+Q`. `:q!` fecha a aba descartando as alterações sem
  perguntar e, na última aba, sai.
- `:wq` e `:x` salvam a aba se ela tem alterações e só a fecham se ficou limpa: num
  console sem arquivo abrem o "Salvar como" e mantêm a aba, e uma falha ao salvar também
  a mantém.
- `:e {arquivo}` abre um arquivo existente do workspace (ou vai à aba dele). Arquivo
  inexistente ou fora do workspace é erro e nada é criado; `:e` sem arquivo também é
  erro.
- `:{N}` vai à linha N (limitada ao texto), no primeiro char não branco.
- `:[intervalo]s/padrão/substituto/[flags]` substitui, linha a linha. O intervalo é `%`
  ou um ou dois endereços `a,b`, cada um `N`, `.`, `$`, `'<` ou `'>` com `+N` / `-N`
  opcionais; sem intervalo, a linha do cursor. Qualquer pontuação serve de delimitador,
  menos `\`, `"` e `|` (`:s#a#b#`). Flags: `g` (todas as ocorrências da linha), `i` / `I`
  (sem / com diferença de maiúsculas). O padrão usa a sintaxe da busca acima, e um padrão
  vazio é a última busca. No substituto, `&` e `\0` são a ocorrência, `\1`–`\9` os
  grupos, `\r` e `\n` uma quebra de linha, `\t` um tab, e `\&`, `\\` e a barra invertida
  antes do delimitador valem o próprio char. Tudo vira um passo de undo e a última busca
  (destacada), e a barra de status diz `{n} substituições em {lines} linhas`; sem
  ocorrência é erro.
- `:noh` (ou `:nohlsearch`) apaga o destaque da busca.

`:` no visual abre a linha já com `'<,'>`, e um contador antes do `:` vira intervalo
(`3:` abre `:.,.+2`). Os comandos também aceitam os nomes completos ou abreviados do vim
(`:write`, `:quit`, `:xit`, `:edit`, `:sub`, `:nohl`).

**Visual de bloco.** `Ctrl+v` seleciona um retângulo. `I` insere antes do bloco em cada
linha que alcança a coluna esquerda dele (linhas mais curtas ficam como estão); `A`
acrescenta depois do bloco, completando com espaços as linhas curtas, e depois de `$`
acrescenta no fim de cada linha; `c` apaga o bloco e insere como o `I`. O texto digitado
aparece nas outras linhas quando você sai da inserção com `Esc`; se ele tiver quebra de
linha, só a primeira linha o recebe. `y` copia o bloco (as linhas unidas por quebras de
linha) e `p` / `P` colam um bloco copiado como bloco. As colunas são chars, como no resto
do editor: com tabs ou caracteres largos o bloco destacado pode parecer irregular, mas é
exatamente o que será editado.

Por exemplo, para transformar uma lista de valores em literais SQL:

```text
10       '10',
20   →   '20',
300      '300',
```

digite `gg<C-v>GI'<Esc>gv$A',<Esc>`: `gg` vai à primeira linha, `Ctrl+v` começa um
bloco, `G` o estica até a última linha, `I'<Esc>` põe `'` antes de cada linha, `gv`
seleciona o bloco de novo, `$` o estende até o fim de cada linha e `A',<Esc>` acrescenta
`',` em cada uma. Depois, `G$x` tira a última vírgula.

**Executar.** `<Space>r`, `F5` e `Ctrl+Enter` executam o statement sob o cursor; no
visual executam o texto selecionado (no bloco, o texto que o `y` copiaria) e a seleção
continua. `<Space>e` e `<Space>E` fazem o EXPLAIN e o EXPLAIN ANALYZE do mesmo texto, como
`Ctrl+E` e `Alt+E`. O leader é o `Space`, sem tempo limite; o leader seguido de qualquer
tecla que não seja `r`, `e`, `E` ou `f` não faz nada.

**Formatar.** `=` é um operador, como `d` e `y`, e sempre age em linhas inteiras: `=ip`
formata o parágrafo (que costuma ser o statement), `==` a linha do cursor (`3==`, três
linhas), `=G` até o fim e `=gg` até o começo; nos modos visuais `=` formata as linhas que
a seleção toca (no bloco, as linhas do bloco). O `.` repete e o `u` desfaz num passo só.
`<Space>f` formata o arquivo inteiro, ou as linhas selecionadas no visual, como o
`Ctrl+Alt+L`, e o `.` não o repete. O cursor fica sobre o mesmo token.

**Painéis.** Em Arquivos, Bancos, Resultado e Saída o teclado vim acrescenta `h j k l`,
`gg`, `G`, `{n}G`, `{n}gg`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u` e contadores às setas
(veja a tabela Navegação): `h` / `l` recolhem e expandem nas árvores (`l` num arquivo o
abre) e andam entre colunas na grade. O contador pendente aparece na barra de status.
`Esc` num painel cancela um contador, filtro ou busca pendente e nunca tira o foco do
painel; saia dele com `F1`–`F4`, `Alt`+setas ou `Tab`.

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

O databasetui grava `session.toml` a cada 5 segundos quando algo mudou e ao sair: abas abertas
(arquivos pelo caminho no workspace, consoles com o texto), a conexão de cada aba,
cursores, a aba ativa e os painéis visíveis. Ao reabrir, tudo volta; um arquivo que sumiu
é descartado com um aviso. Como os consoles são salvos com a sessão, sair só pede
confirmação quando uma aba de arquivo tem alterações não salvas. Um `session.toml`
corrompido é renomeado para `session.toml.bak` e o databasetui abre com um console vazio e um
aviso.

A cada 5 segundos, cada aba suja cujo texto mudou também é gravada em
`drafts/<chave da aba>.sql`. Salvar ou fechar a aba apaga o rascunho, e sair normalmente
também. Depois de uma queda, um rascunho substitui o texto da aba restaurada com a mesma
chave (um passo de undo; a aba continua suja); um rascunho sem aba abre como console. Uma
mensagem na barra de status avisa quando isso acontece.

Só um databasetui por vez salva a sessão e os rascunhos de uma pasta de dados (ele trava o
`instance.lock` dela). Outro databasetui aberto sobre a mesma pasta avisa que a sessão e os
rascunhos dele não serão salvos: abre com um console vazio, nunca mexe nos arquivos do
primeiro e pede confirmação ao sair com consoles não salvos.

Um arquivo lembra a conexão escolhida para ele (`file-connections.toml`, indexado pelo
caminho no workspace); renomear ou apagar no painel Arquivos atualiza esse índice.

### Mouse

Com `mouse = true` (o padrão) o mouse funciona nos painéis, nas abas, nas divisórias e nos
diálogos. Um clique é apertar e soltar no mesmo lugar; um duplo clique são dois cliques em
até 400 ms na mesma célula; a roda anda 3 linhas.

| Onde | Clique | Duplo clique | Arrastar | Roda |
|---|---|---|---|---|
| Qualquer painel | foca e age como abaixo | | | rola o painel sob o ponteiro, sem mudar o foco |
| Abas do editor | ativa (o botão do meio fecha, com as confirmações de sempre) | | | troca de aba |
| `‹` / `›` da barra de abas | ativa a aba escondida vizinha | | | |
| Títulos `Result` / `Saída` e abas de resultado | troca de aba | | | |
| Arquivos / Bancos | seleciona; no `▸` / `▾` abre ou fecha | `Enter` (abre o arquivo, expande) | | rola |
| Grade de resultado | seleciona a célula; `Shift`+clique estende | abre o valor da célula | seleciona o intervalo | rola; `Shift`+roda ou roda horizontal anda nas colunas |
| Saída | seleciona a entrada | `Enter` (vai ao erro ou reabre) | | rola |
| Plano | seleciona o nó; no marcador recolhe ou expande | recolhe ou expande | | rola (árvore e texto bruto) |
| Divisórias entre painéis | | volta ao tamanho padrão | redimensiona | |
| Diálogos com lista (paleta, seletores, ajuda) | escolhe o item sem confirmar | confirma, como `Enter` | | rola a lista |
| Fora de um diálogo aberto | ignorado | ignorado | ignorado | ignorado |

Com um diálogo aberto, só o diálogo responde ao mouse.

#### Mouse no editor

O mouse nunca muda o texto: ele move o cursor e seleciona. Um clique fecha a lista do
autocomplete; enquanto um snippet é preenchido, um clique fora do placeholder atual o encerra
(um clique dentro dele, não), assim como um giro da roda que tire o cursor dele. Sobre a
própria lista do autocomplete, um clique seleciona um item, um duplo clique o aceita (como o
`Enter`) e a roda move a seleção; o texto sob a lista nunca é tocado.

No esquema padrão:

| Ação | Efeito |
|---|---|
| Clique | põe o cursor no caractere sob o ponteiro (ou no fim da linha) e desfaz a seleção |
| `Shift`+clique | estende a seleção até ali |
| Arrastar | seleciona de onde o botão foi apertado até o ponteiro; acima ou abaixo do texto a vista rola uma linha por movimento |
| Duplo clique | seleciona a palavra (as mesmas palavras de `Ctrl+←` / `Ctrl+→`) |
| Triplo clique | seleciona a linha inteira |
| Roda | rola a vista; o cursor só se move quando sairia da tela |

No esquema vim o mouse funciona como no Neovim com `mouse=a`:

| Ação | Efeito |
|---|---|
| Clique no normal | move o cursor, nunca além do último caractere da linha |
| Clique no insert | move o cursor e continua no insert |
| Clique no visual | sai do visual e move o cursor |
| `Shift`+clique | estende a seleção até ali: no visual, move a ponta do cursor; fora dele, começa uma seleção visual por caractere a partir do cursor (a partir do insert, o insert termina como com `Esc`) |
| Arrastar | seleção visual por caractere a partir de onde o botão foi apertado (de qualquer modo; a partir do insert, o insert termina como com `Esc`) |
| Duplo clique | seleciona a palavra em visual (`viw`) |
| Triplo clique | seleciona a linha (`V`) |
| Roda | rola como no esquema padrão, sem mudar o modo |

Um clique é um movimento: o `.` nunca o repete e o `u` nunca o desfaz, e ele cancela uma
contagem ou um operador pendente (`3d`) como o `Esc`. No insert, ele encerra o texto digitado
até ali, como as setas fazem no vim: o `.` repete o que foi digitado depois do último clique, e
o `u` desfaz as duas partes uma de cada vez. Um giro da roda que mova o cursor no insert faz o
mesmo. O `gv` seleciona de novo a última seleção feita com o mouse.

O app pede ao terminal os cliques e os movimentos com um botão apertado; por isso o terminal
deixa de selecionar texto sozinho. Para selecionar texto com o terminal mesmo assim, segure
`Shift` ao arrastar (`Option` na maioria dos terminais do macOS). Dentro do tmux, os eventos do
mouse só chegam com `set -g mouse on`. Para deixar o mouse com o terminal de vez, use
`mouse = false` no `config.toml`.

### Configuração

`~/.config/databasetui/config.toml` (todas as chaves são opcionais; um arquivo inválido
significa valores padrão e um aviso na barra de status):

```toml
language = "pt-BR"     # ou "en"; senão LANG/LC_ALL decide
clipboard = "auto"     # "auto", "osc52" ou "system"
keymap = "standard"    # ou "vim"
mouse = true           # false deixa o mouse com o terminal (veja Mouse)
connect_timeout_secs = 10  # de 1 a 120: quanto tempo conectar pode levar

[completion]           # veja Autocomplete e snippets
auto_open = true
auto_open_delay_ms = 60 # de 0 a 1000
keyword_case = "preserve" # ou "upper" / "lower"

[editor]               # padrões para consoles e para arquivos sem .editorconfig
indent_style = "space" # ou "tab"
indent_size = 4
# tab_width = 4        # padrão: indent_size
insert_final_newline = false
trim_trailing_whitespace = false

[format]               # Ctrl+Alt+L / Alt+Shift+F
keyword_case = "upper" # ou "lower" / "preserve"
lines_between_statements = 1 # 0 a 2
max_line_length = 120  # 40 a 1000; vale quando o .editorconfig não tem

[theme]                # veja Tema abaixo
name = "dark"          # ou "light"
colors = "auto"        # "auto", "truecolor" ou "256"
# keyword = "#7aa2f7"  # qualquer cor da lista abaixo, em "#rrggbb" ou de 0 a 255

[keys]                 # veja Remapear teclas abaixo (também [keys.files], [keys.vim], …)
# run = ["F5", "Ctrl+Enter"]
```

Para arquivos do workspace valem os `.editorconfig` dentro da pasta do workspace (os de
pastas acima da raiz são ignorados): `indent_style`, `indent_size`, `tab_width`,
`max_line_length` (a largura do formatador; `off` é sem limite), `insert_final_newline` e
`trim_trailing_whitespace`. Ao salvar, os ajustes viram um único passo de undo. As regras são
lidas de novo quando o "Salvar como" dá nome a um console.

### Tema

O `[theme]` do `config.toml` escolhe uma paleta embutida (`name = "dark"`, o padrão, ou
`"light"` para terminais de fundo claro) e pode trocar cores individuais.

- **Modo de cor.** Com `colors = "auto"`, o databasetui usa truecolor se `COLORTERM` for
  `truecolor` ou `24bit`, ou se `TERM` terminar em `-direct`; senão, a paleta de 256 cores.
  Ele lê o ambiente uma vez, na abertura, e nunca consulta o terminal. Por SSH o
  `COLORTERM` costuma não chegar, e no tmux depende da configuração
  (`set -g default-terminal "tmux-256color"` e `set -as terminal-features ",*:RGB"`);
  nesses casos use `colors = "truecolor"` se o terminal suportar, ou `"256"` para forçar
  a paleta menor.
- **Trocas.** Cada um destes nomes aceita `"#rrggbb"` ou um número de 0 a 255 (índice da
  paleta, usado como está nos dois modos): `accent`, `on_accent`, `border`,
  `border_focused`, `text`, `dim`, `keyword`, `string`, `number`, `comment`, `identifier`,
  `null`, `selection_bg`, `cursor_line_bg`, `search_bg`, `search_current_bg`,
  `placeholder_bg`, `error`, `warning`, `ok`, `production`. No modo 256, uma cor
  hexadecimal vira o índice mais próximo do cubo 6x6x6 ou da escala de cinzas (16 a 255).
- **Erros.** Um nome de tema desconhecido, um `colors` inválido, uma cor mal escrita ou uma
  chave desconhecida geram um aviso na barra de status e o campo fica com o padrão; o
  resto do arquivo vale.

### Remapear teclas

Toda ação das tabelas de atalhos pode ganhar outras teclas no `config.toml`, e também as
ações que só estão na paleta de comandos:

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

- **Substituir.** Definir uma ação substitui todas as teclas padrão dela naquela tabela; as
  ações que não aparecem ficam com as delas. `[]` deixa a ação sem tecla (a paleta continua
  rodando-a). A ajuda (`F12`), a paleta, a barra de status e as mensagens que citam uma
  tecla ("Tecle F5 para executar", o rodapé da aba Plan) mostram as suas teclas.
- **Notação.** A mesma que a ajuda mostra: `Ctrl+`, `Alt+` e `Shift+`, sem diferença de
  caixa, e depois um caractere, `F1`–`F12`, `Enter`, `Esc`, `Tab`, `Backspace`, `Delete`,
  `Insert`, `Home`, `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`, `Up`/`Down`/`Left`/`Right`
  (ou `↑↓←→`) ou `Space`. `Shift+Tab` é a tecla de tab reverso e `Shift+a` é `A`; com
  `Ctrl` ou `Alt`, a caixa da letra não importa (a ajuda a mostra maiúscula: `Ctrl+E`). Nas
  teclas que não são caracteres o `Shift` conta: `Alt+Shift+←` não é `Alt+←`, e `Shift+F5`
  não executa.
- **Teclas de digitação valem só fora do editor.** No `[keys]`, um caractere sem
  `Ctrl`/`Alt`, `Tab`, `Shift+Tab`, `Enter`, `Backspace`, `Delete`, `Esc`, as setas,
  `Home`/`End` e `PgUp`/`PgDn` (sozinhas ou com `Shift`) valem só com o foco num painel,
  como o `?` da ajuda: com `run = "r"` o editor continua digitando `r`. As tabelas de
  painel (`[keys.files]`, `[keys.result]`, …) valem no painel delas.
- **Conflito nunca passa em silêncio.** A mesma tecla em duas ações que podem valer ao mesmo
  tempo (uma global e qualquer outra; uma de fora do editor e a de qualquer painel; duas do
  mesmo painel) gera um aviso na inicialização com a tecla e as duas ações, e o app fica
  com o padrão. Quando a sua tecla é a padrão de outra ação, a sua é ignorada: remapeie a
  outra também (`format = "Ctrl+F"` precisa de `find = "Ctrl+G"` ou parecido). Entre duas
  teclas suas, fica ignorada a que vem depois na lista abaixo (os conflitos com as teclas
  padrão se resolvem primeiro, e uma entrada ignorada só por causa de outra que também
  foi ignorada recupera as teclas dela; os avisos descrevem o resultado final). Tabela ou
  ação desconhecida, ou tecla que não se lê, também gera aviso e deixa a ação com as
  teclas padrão; o resto do arquivo continua valendo.
- **Tecla escondida também avisa.** A sua tecla vence, com um aviso informativo, quando
  esconde uma tecla que ali faria outra coisa (as teclas padrão da própria ação nunca
  avisam):
  - uma tecla que vale num painel (qualquer tecla de uma tabela de painel, e qualquer
    tecla do `[keys]`) numa das teclas de navegação dos painéis: as setas, `PgUp`/`PgDn` e
    `Home`/`End`, sozinhas ou com `Shift`, e `Ctrl+Home`/`Ctrl+End`; com `keymap = "vim"`
    também `h`/`j`/`k`/`l`, `0`–`9`, `g`, `G`, `^`, `$` e `Ctrl+D`/`Ctrl+U`
    (`focus_up = "Up"`, ou `[keys.result] copy = "j"` com o vim);
  - no esquema padrão, uma tecla global numa das teclas de edição do editor:
    `Ctrl+Z`/`Y`/`X`/`C`/`V`/`A` e `Ctrl+Space`/`Ctrl+@` (o autocomplete).
- **Vim.** Com `keymap = "vim"`, uma tecla global sua num `Ctrl` que o vim usa
  (`Ctrl+D/U/R/V/O/I/A/X/N/P/E/Y/W/H/T/B/F`) gera um aviso informativo: a sua tecla vence
  o vim, como as globais padrão (veja [Modo vim](#modo-vim)). O `[keys.vim]` define a
  leader, um caractere sem `Ctrl`/`Alt` (quando não é o espaço, o espaço anda um caractere
  para a direita, como no vim), e as teclas depois dela, caracteres distintos.
- **Não são remapeáveis**, por serem as convenções de cada esquema: as teclas de edição no
  editor (setas, `Ctrl+C`/`V`/`Z` do esquema padrão, movimentos e operadores do vim), as
  teclas de navegação dos painéis, as da lista do autocomplete e as dos diálogos. Sequências
  de teclas (`Ctrl+K Ctrl+C`) não existem, e uma mudança só vale depois de reiniciar.

Os nomes, por tabela (a ordem da lista decide entre duas teclas suas):

| Tabela | Nome | Ação |
|---|---|---|
| `[keys]` | `run` | Executar |
| `[keys]` | `explain` | Explain |
| `[keys]` | `explain_analyze` | Explain analyze |
| `[keys]` | `format` | Formatar SQL |
| `[keys]` | `cancel` | Cancelar execução |
| `[keys]` | `commit` | Commit |
| `[keys]` | `rollback` | Rollback |
| `[keys]` | `choose_connection` | Escolher conexão |
| `[keys]` | `new_console` | Novo console |
| `[keys]` | `close_tab` | Fechar aba |
| `[keys]` | `next_tab` | Próxima aba |
| `[keys]` | `prev_tab` | Aba anterior |
| `[keys]` | `save` | Salvar |
| `[keys]` | `quit` | Sair |
| `[keys]` | `help` | Ajuda |
| `[keys]` | `toggle_files` | Arquivos: mostrar, focar, ocultar |
| `[keys]` | `toggle_databases` | Bancos: mostrar, focar, ocultar |
| `[keys]` | `toggle_result` | Resultado: mostrar, focar, ocultar |
| `[keys]` | `toggle_output` | Saída: mostrar, focar, ocultar |
| `[keys]` | `fullscreen` | Editor em tela cheia |
| `[keys]` | `focus_next` | Focar o próximo painel |
| `[keys]` | `focus_prev` | Focar o painel anterior |
| `[keys]` | `focus_left` | Focar o painel à esquerda |
| `[keys]` | `focus_right` | Focar o painel à direita |
| `[keys]` | `focus_up` | Focar o painel acima |
| `[keys]` | `focus_down` | Focar o painel abaixo |
| `[keys]` | `resize_left` | Mover divisória para a esquerda |
| `[keys]` | `resize_right` | Mover divisória para a direita |
| `[keys]` | `resize_up` | Mover divisória para cima |
| `[keys]` | `resize_down` | Mover divisória para baixo |
| `[keys]` | `reset_layout` | Restaurar tamanhos dos painéis |
| `[keys]` | `back_to_editor` | Voltar ao editor |
| `[keys]` | `command_palette` | Paleta de comandos |
| `[keys]` | `find` | Buscar |
| `[keys]` | `replace` | Substituir |
| `[keys]` | `toggle_keymap` | Alternar teclado padrão/vim |
| `[keys]` | `toggle_tx_mode` | Alternar autocommit/manual |
| `[keys]` | `reload_snippets` | Recarregar snippets |
| `[keys.files]` | `open` | Abrir arquivo / expandir pasta |
| `[keys.files]` | `new_file` | Novo arquivo |
| `[keys.files]` | `new_folder` | Nova pasta |
| `[keys.files]` | `rename` | Renomear |
| `[keys.files]` | `delete` | Excluir arquivo |
| `[keys.files]` | `filter` | Filtrar árvore |
| `[keys.databases]` | `filter` | Filtrar árvore |
| `[keys.databases]` | `toggle` | Expandir / recolher nó |
| `[keys.databases]` | `new_connection` | Nova conexão |
| `[keys.databases]` | `edit_connection` | Editar conexão |
| `[keys.databases]` | `delete_connection` | Excluir conexão |
| `[keys.databases]` | `reload` | Recarregar metadados |
| `[keys.result]` | `view_cell` | Ver valor |
| `[keys.result]` | `prev_tab` | Resultado anterior |
| `[keys.result]` | `next_tab` | Próximo resultado |
| `[keys.result]` | `copy` | Copiar seleção |
| `[keys.result]` | `copy_as` | Copiar como… |
| `[keys.result]` | `export` | Exportar… |
| `[keys.result]` | `select_all` | Selecionar tudo |
| `[keys.result]` | `search` | Buscar na grade |
| `[keys.result]` | `next_match` | Próxima ocorrência |
| `[keys.result]` | `prev_match` | Ocorrência anterior |
| `[keys.plan]` | `prev_tab` | Resultado anterior |
| `[keys.plan]` | `next_tab` | Próximo resultado |
| `[keys.plan]` | `toggle` | Expandir / recolher nó do plano |
| `[keys.plan]` | `collapse` | Recolher nó / ir ao pai (bruto: rolar ←) |
| `[keys.plan]` | `expand` | Expandir nó do plano (bruto: rolar →) |
| `[keys.plan]` | `details` | Detalhes do nó do plano |
| `[keys.plan]` | `raw` | Plano: árvore / texto bruto |
| `[keys.plan]` | `copy_raw` | Copiar texto do plano |
| `[keys.output]` | `filter` | Filtro: todas / aba / conexão da aba |
| `[keys.output]` | `search` | Pesquisar no histórico |
| `[keys.output]` | `go_to_error` | Ir para o erro |
| `[keys.output]` | `reopen` | Abrir SQL em novo console |
| `[keys.output]` | `view_sql` | Ver SQL completo |
| `[keys.output]` | `copy_sql` | Copiar SQL |
| `[keys.vim]` | `leader` | A leader (`Space` por padrão) |
| `[keys.vim]` | `run` | Executar a consulta |
| `[keys.vim]` | `explain` | EXPLAIN da consulta |
| `[keys.vim]` | `explain_analyze` | EXPLAIN ANALYZE da consulta |
| `[keys.vim]` | `format` | Formatar SQL (o arquivo ou a seleção) |

### Limitações conhecidas

- O editor move o cursor por caractere, não por grafema: uma letra com acento combinante
  pede duas teclas de seta (o cursor fica na célula da letra sobre o acento), e sequências
  de emoji ligadas por ZWJ são desenhadas como emojis separados. Caracteres invisíveis de
  direção e formatação (como `U+202E` ou `U+200B`, e os preenchimentos Hangul em branco) aparecem como um `·` apagado; o texto
  nunca muda e copiar mantém os caracteres reais.
- Os statements são separados por `;` e linhas em branco, sem um parser SQL completo;
  por isso o corpo de um `CREATE TRIGGER ... BEGIN ...; END` (ou qualquer statement com
  `;` ou linha em branco) é dividido em pedaços inválidos. O comando `DELIMITER` do
  cliente `mysql` não é SQL e não existe aqui: um script que o usa falha com a mensagem do
  servidor.
- MySQL e MariaDB: um `CALL` mostra só o primeiro result set da procedure (uma mensagem
  diz quantos outros ela devolveu), e no MySQL a aba mostra `TX?` depois de um `CALL`,
  porque a procedure pode ter feito commit ou aberto uma transação (o MariaDB informa).
- Uma aba no modo manual mostra `TX?`, e pergunta antes de fechar, enquanto um statement
  ainda roda ou segura uma página de linhas, mesmo sem transação aberta ainda.
- A conferência de produção lê os tokens do statement; ela não olha dentro de código que
  roda depois ou a partir de texto: `PREPARE` / `EXECUTE`, os corpos de triggers, funções
  e procedures (nem o `CALL` que as executa) e blocos `DO` do PostgreSQL. `ALTER … DROP
  COLUMN` e um `WHERE` sempre verdadeiro também não são detectados.
- As sessões PostgreSQL rodam com `TimeZone = UTC` (a biblioteca do driver define isso),
  então valores `timestamptz` aparecem com `+00` e `now()::date` é a data em UTC.
- Colunas `JSON` do MariaDB aparecem como texto (o servidor as envia como `LONGTEXT`).
- MySQL e MariaDB: um resultado vazio de `SELECT` ou `RETURNING`, e a consulta que o
  databasetui faz depois de `CALL`, `SET … autocommit` e `USE` para acompanhar o estado da
  transação, zeram o `SHOW WARNINGS`, que então não descreve mais o seu statement.
- As senhas são apagadas da memória em melhor esforço: o driver do banco guarda as
  próprias cópias enquanto uma conexão existe.
- A posição de erro do SQLite é de melhor esforço; alguns erros vêm sem ela.
- `COPY … FROM STDIN` / `TO STDOUT` não é suportado (use um arquivo no servidor ou o
  `\copy` do `psql`), nem o `LOAD DATA LOCAL` do MySQL.
- Túneis SSH não existem no Windows, e um aviso do `~/.ssh/config` só aparece no formulário
  e no Testar conexão (veja [Túneis SSH](#túneis-ssh)).
- Quando uma seleção executa vários statements, um `SELECT` que não é o último para na
  primeira página de 500 linhas (registrado como `500+ linhas`) para não segurar os
  seguintes; execute-o sozinho para percorrer todas as linhas. Escritas com `RETURNING`
  sempre vão até o fim.
- Muitos terminais mandam `Ctrl+Backspace` como `Ctrl+H` (byte `0x08`), então ele abre o
  substituir em vez de apagar uma palavra.
- Ao abrir, o databasetui faz uma única pergunta ao terminal: se ele suporta o protocolo de
  teclado do kitty. A pergunta vem depois de desenhar a primeira tela, então a tela nunca
  espera por ela, mas as teclas digitadas antes da resposta só são tratadas quando ela
  chega: por SSH, uma ida e volta pela rede; num terminal que nunca responde, até 2
  segundos (e o protocolo conta como não suportado). Nada mais na inicialização espera o
  terminal.
- Exportar "todas as linhas" só re-executa statements somente de leitura (um `SELECT`, ou
  um `WITH` sem `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) numa conexão nova; para o
  resto só dá para exportar as linhas carregadas.
- Com o clipboard do sistema em uso, uma cópia muito grande é formatada na thread da
  interface e pode travá-la por um instante.
- Uma cópia acima do limite do OSC 52 (1.000.000 bytes de base64) não é enviada ao
  terminal; veja as notas sobre o clipboard acima.
- O `trim_trailing_whitespace` do `.editorconfig` também apara dentro de literais de
  string SQL de várias linhas.
- O MySQL não tem árvore para um `UPDATE` ou `DELETE` de uma tabela só (8.0 e 8.4) nem
  para um `INSERT … VALUES` (8.0): o `EXPLAIN FORMAT=TREE` e o `EXPLAIN ANALYZE` respondem
  `<not executable by iterator executor>` sem executá-lo. O databasetui então pede o
  `EXPLAIN FORMAT=JSON` e mostra essa estimativa como texto bruto, com uma nota (o `Alt+E`
  acrescenta que o banco não mede). O MariaDB os executa sob `ANALYZE` (desfeito).
- O plano TREE do MySQL é lido de texto: uma operação que o databasetui não conhece continua
  sendo um nó, mas sem o objeto; o texto bruto sempre tem tudo. As linhas reais do MySQL
  são médias por loop e podem aparecer com fração.
- Planos: o SQLite não tem `ANALYZE` e o MySQL antes do 8.0.16 não tem árvore (só o JSON
  bruto); a aba Plan avisa. Uma aba Plan não é salva na sessão, como qualquer aba de
  resultado.
- O formatador não tem parser de SQL: trabalha com os statements que reconhece pelas
  primeiras palavras-chave e com uma estrutura rasa, e um statement que não conhece fica
  intacto. Um `CREATE TRIGGER`/`PROCEDURE` com corpo `BEGIN … END` fica como está (uma
  linha em branco entre o cabeçalho e o `BEGIN` ainda o divide). Em larguras estreitas
  (`max_line_length` de 40) uma chamada curta pode quebrar por causa do texto que vem
  depois dela, e a linha de um frame de janela (`ROWS BETWEEN … AND …`) nunca quebra.
- O `Ctrl+Alt+L` é do bloqueio de tela no KDE, no Xfce e no Cinnamon; use `Alt+Shift+F` lá.
- Um `.part` deixado por uma queda impede exportar para aquele destino até você removê-lo.
- O JSON reformatado no visualizador de valores serve só para leitura; copiar entrega o
  texto original.
- Modo vim: os atalhos globais têm prioridade sobre o vim em todos os modos, então na
  inserção `Ctrl+W` fecha a aba em vez de apagar uma palavra (e `Ctrl+H` abre o
  substituir).
- Modo vim: as colunas do visual de bloco são chars, não colunas da tela, então com tabs
  ou caracteres largos um bloco pode parecer irregular.
- Modo vim: os padrões da busca e do `:s` usam a sintaxe do crate `regex` (mais `\<`,
  `\>`, `\c` e `\C`), não o dialeto de regex do próprio vim (`\v`, `\(…\)`, `\{n}` e
  afins).
- Modo vim: sem macros, registradores nomeados, marcas além de `'<` / `'>`, `>` / `<`,
  `gu` / `gU`, modo de substituição, `Ctrl+a` / `Ctrl+x`, `H M L` nem `zz`.
- Autocomplete: `SET search_path` e `ATTACH` digitados numa aba não mudam as sugestões
  (PostgreSQL e SQLite usam o search path da conexão como foi carregado); no MySQL e no
  MariaDB um `USE` muda.
- Autocomplete: uma conexão com senha ou túnel SSH só carrega os metadados sozinha
  depois que você conectou a ela uma vez nesta execução (ou se a senha está no keyring e
  o túnel está aberto); antes disso, `Ctrl+Space` pede o que falta.
- Autocomplete: o analisador lê tokens, não uma gramática SQL completa, então sintaxe
  incomum (extensões de fornecedor, corpos procedurais longos) pode ficar sem sugestões
  ou com sugestões erradas; ele nunca trava a digitação. Numa tabela com partições só a
  tabela-mãe é sugerida.
- Autocomplete: o idioma das descrições dos snippets embutidos é fixado quando o databasetui
  abre.
- A troca de teclado pela paleta de comandos vale até você sair; defina `keymap` no
  `config.toml` para mantê-la.
- O filtro de Bancos só vê os nós já carregados (expanda antes uma conexão ou schema).
- A busca na grade só vê as linhas carregadas (role até o fim, por exemplo com `G` ou
  `Ctrl+End`, para carregar o resto); num resultado muito grande ela pausa depois de
  250.000 células e `n` / `N` continuam de onde pararam.

### Idioma

A interface existe em inglês e português do Brasil. O idioma vem de `language = "en"` ou
`"pt-BR"` no `config.toml`; sem isso, `LANG`/`LC_ALL` começando com `pt` escolhe português
e qualquer outro valor, inglês.

### Arquivos e dados

| Caminho | Conteúdo |
|---|---|
| `~/.config/databasetui/config.toml` | configurações (`language`, `clipboard`, `keymap`, `connect_timeout_secs`, `[editor]`, `[completion]`, `[format]`, `[theme]`, `[keys]`, `mouse`) |
| `~/.config/databasetui/snippets.toml` | seus snippets (opcional; veja [Autocomplete e snippets](#autocomplete-e-snippets)) |
| `~/.config/databasetui/connections.toml` | conexões salvas (nunca contém senhas; elas vão para o keyring do sistema) |
| `~/.local/share/databasetui/workspace/` | seus arquivos SQL (e seus `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | histórico de execução, com a database e a posição do erro de cada entrada (modo 0600, últimas 5.000 entradas) |
| `~/.local/share/databasetui/session.toml` | abas abertas, conexões e databases, cursores e painéis (modo 0600) |
| `~/.local/share/databasetui/file-connections.toml` | a conexão e a database que cada arquivo do workspace lembra |
| `~/.local/share/databasetui/drafts/` | rascunhos de abas sujas, apagados ao sair normalmente (pasta 0700, arquivos 0600) |
| `~/.local/share/databasetui/instance.lock` | travado pelo databasetui dono da sessão e dos rascunhos (modo 0600) |

Os caminhos acima são os do Linux (`$XDG_CONFIG_HOME` e `$XDG_DATA_HOME` os movem). No
macOS as duas pastas são `~/Library/Application Support/databasetui` (configuração e dados
lado a lado); no Windows são `%APPDATA%\databasetui\config` e `\data`. `databasetui --help`
mostra as pastas em uso.

Defina `DATABASETUI_HOME=<dir>` para usar `<dir>/config` e `<dir>/data`.

## Roteiro

Detalhes em [docs/superpowers/plans/2026-11-28-roadmap.md](superpowers/plans/2026-11-28-roadmap.md).

| Marco | Objetivo |
|---|---|
| M1 (concluído) | Fundação e SQLite ponta a ponta: painéis, abas de editor, executar o statement sob o cursor, grade paginada, histórico |
| M2 (concluído) | Produtividade de editor e resultado: copiar/exportar, buscar/substituir, paleta de comandos, restaurar sessão |
| M3 (concluído) | Modo vim |
| M4 (concluído) | PostgreSQL, MySQL e MariaDB |
| M5 (concluído) | Túnel SSH |
| M6 (concluído) | Autocomplete e snippets |
| M7 (concluído) | EXPLAIN e formatação de SQL |
| M8 (pronto) | Polimento: mouse, temas, atalhos remapeáveis, empacotamento |

## Compilar e testar

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
scripts/it.sh   # testes de integração com PostgreSQL, MySQL e MariaDB no Docker
```

Veja [CONTRIBUTING.md](../CONTRIBUTING.md) e [ARCHITECTURE.md](ARCHITECTURE.md) (em inglês).

## Licença

Licenciado sob [Apache License 2.0](../LICENSE-APACHE) ou [licença MIT](../LICENSE-MIT),
à sua escolha.
