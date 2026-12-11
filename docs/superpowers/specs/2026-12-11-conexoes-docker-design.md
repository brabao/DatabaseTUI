# Conexões a partir de containers Docker — Design

Data: 2026-12-11
Status: aprovado pelo usuário (abordagem B, esboços do formulário e as seis
propostas da conversa); o usuário deixou com o Claude todas as decisões de
implementação ("Daqui para frente é tudo com você"). As escolhas do Claude
estão marcadas como **[decisão do Claude]** e resumidas na §14.
Relacionados: `2026-12-10-grupos-conexoes-design.md` (formulário, seletor F6),
`2026-12-10-modo-cli-design.md` e `2026-12-10-mcp-local-design.md` (núcleo
headless, códigos de erro), `2026-12-07-redesenho-icones-design.md` (conjuntos
de ícones emoji/nerd/none).

## 1. Intenção

Quem roda bancos em Docker perde tempo descobrindo porta publicada, usuário e
senha de cada container. O usuário quer, na tela de nova conexão, escolher um
container MySQL, MariaDB ou Postgres da máquina e ter a conexão pronta. Ele
sobe os ambientes com `docker compose up`/`down`, mas o recurso precisa servir
a qualquer uso (porta fixa, porta sorteada, `docker run` avulso). É também um
diferencial frente a outros clientes.

Junto, o formulário de conexão fica mais visual: ícones dos bancos na linha
Tipo e um ícone do Docker para conexões ligadas a container.

## 2. Objetivos

- Formulário (novo e editar): linha **Origem** `✎ manual  🐳 docker` no topo,
  só quando há Docker com pelo menos um container de banco, ou quando a
  conexão editada já está ligada a um container.
- Lista de containers (● rodando, ○ parado), com ícone do banco, rótulo
  (`projeto · serviço` no Compose, nome do container fora dele), imagem e
  `host:porta` publicada. Escolher preenche Tipo, Host, Porta, Usuário, Senha,
  Database e, se vazio, Nome. Os valores vindos do container mostram a origem
  em cinza ("de POSTGRES_USER").
- **Vínculo salvo** com o container: Compose = projeto + serviço (sobrevive a
  `down`/`up`); fora do Compose = nome do container. Host e porta continuam
  salvos como reserva.
- **A cada conexão** (TUI, teste do formulário, CLI, MCP, exportação) a porta
  publicada é lida de novo do Docker.
- Mensagens claras: container parado, não encontrado, sem porta publicada.
- Ícones dos bancos na linha Tipo; 🐳 discreto na árvore de Databases, no
  seletor F6 e no cabeçalho do editor para conexões ligadas a container.

## 3. Não objetivos

- Ligar, parar ou criar containers (o app nunca muda o estado do Docker).
- Conectar pelo IP interno do container (só funciona no Linux) ou via
  `docker exec`.
- Docker do outro lado de um túnel SSH; Origem docker e túnel SSH são
  exclusivos.
- Ler a senha do container na hora de conectar: a senha sugerida segue o
  "Modo da senha" de sempre.
- SQLite em container.
- Gravar de volta no `connections.toml` a porta descoberta a cada conexão.

## 4. Abordagens consideradas

**A. Só preencher o cadastro.** Simples, sem mudar o arquivo, mas quebra com
porta sorteada e dá "connection refused" genérico com o container parado.

**B. Preencher e guardar o vínculo (escolhida pelo usuário).** Cobre porta
fixa e sorteada, dá mensagens claras e continua sendo uma conexão comum para
grupos, CLI e MCP. Custa um campo no toml e uma consulta ao Docker antes de
conectar.

**C. Seção Docker ao vivo na árvore.** Sem cadastro, mas polui a árvore, pede
credencial a cada vez e não combina com grupos, CLI e MCP.

Meio de falar com o Docker **[decisão do Claude, aceita pelo usuário]**: o
comando `docker` (`docker ps`, `docker inspect`), não o socket. Funciona com
Docker Desktop, OrbStack, Colima, contextos e Podman (alias `docker`), sem
nova dependência. A variável `DATABASETUI_DOCKER` troca o programa (por
exemplo `podman`) **[decisão do Claude]**.

## 5. Arquivo de configuração

Nova subtabela opcional de conexões de rede, irmã de `[connection.ssh]`:

```toml
[[connection]]
id = "…"
name = "meuprojeto-db"
kind = "postgres"
host = "127.0.0.1"        # reserva, e host usado quando o Docker publica em 0.0.0.0
port = 55432              # reserva: a porta real é lida a cada conexão
user = "app"
database = "app"

[connection.docker]
project = "meuprojeto"    # com.docker.compose.project
service = "db"            # com.docker.compose.service
container_port = 5432     # porta do banco dentro do container (opcional)
```

Fora do Compose: `container = "legado-mysql"` no lugar de `project`/`service`.
`container_port` ausente = porta padrão do engine (5432 ou 3306). Arquivos
antigos carregam sem mudança. Conexão com `docker` e `ssh` ao mesmo tempo:
o túnel vence e o vínculo é ignorado ao conectar **[decisão do Claude]**.

## 6. Descoberta (formulário)

- `docker ps -a -q` e depois `docker inspect <ids…>` (JSON completo).
  Tempo limite de 3 s no total; sem programa, daemon fora do ar, erro ou tempo
  esgotado = "indisponível" e a linha Origem não aparece.
- Roda em segundo plano ao abrir o formulário e de novo a cada vez que a lista
  é aberta; o resultado substitui o anterior quando chega. O cursor fica onde
  estava.
- **Engine** **[decisão do Claude]**: pelo nome da imagem (último trecho, sem
  tag): contém `mariadb` → MariaDB; `postgres`, `postgis`, `timescale` →
  Postgres; `mysql`, `percona` → MySQL. Senão pelas variáveis
  (`MARIADB_*`, `POSTGRES_*`/`POSTGRESQL_*`, `MYSQL_*`). Senão pela porta
  exposta (5432 → Postgres, 3306 → MySQL). Nada disso: o container não
  aparece (redis, nginx etc.).
- **Credenciais** sugeridas pelas variáveis:
  - Postgres: usuário `POSTGRES_USER` (ou `POSTGRESQL_USERNAME`, senão
    `postgres`), senha `POSTGRES_PASSWORD`/`POSTGRESQL_PASSWORD`, banco
    `POSTGRES_DB`/`POSTGRESQL_DATABASE` (senão o usuário).
  - MySQL/MariaDB: `MYSQL_USER`/`MARIADB_USER` com `MYSQL_PASSWORD`/
    `MARIADB_PASSWORD`; sem usuário próprio, `root` com
    `MYSQL_ROOT_PASSWORD`/`MARIADB_ROOT_PASSWORD`; banco `MYSQL_DATABASE`/
    `MARIADB_DATABASE`. Variáveis `*_FILE` não são lidas.
- **Porta**: a do banco dentro do container (`container_port`) é a padrão do
  engine se estiver exposta; senão a única porta TCP exposta. Rodando: a porta
  publicada em `NetworkSettings.Ports`. Parado: a de `HostConfig.PortBindings`
  quando fixa. Sem publicação (ou parado com porta sorteada e nenhuma
  conhecida): rodando sem porta = linha cinza, não escolhível, com a dica
  "publique a porta (`ports:` no compose)"; parado com porta sorteada =
  escolhível, porta fica a padrão do engine até a primeira conexão.
- **Host**: o IP da publicação; `0.0.0.0`, `::` ou vazio → `127.0.0.1`.
- **Rótulo**: Compose = `projeto · serviço`; senão o nome do container.
  Nome sugerido: `projeto-serviço` ou o nome do container.
- Ordem da lista: rodando primeiro, depois por rótulo.

## 7. Resolução ao conectar

Num único lugar, `db::connect_with`, antes do túnel e do driver: se a conexão
é de rede, tem `docker` e não tem `ssh`, o app consulta o Docker (tempo limite
de 3 s **[decisão do Claude]**):

1. Compose: `docker ps -a -q --filter label=com.docker.compose.project=P
   --filter label=com.docker.compose.service=S`; vários (scale): o primeiro
   rodando de menor `container-number`. Container: pelo nome.
2. `docker inspect` do escolhido.
3. Resultado:
   - nenhum container → erro "container `X` não encontrado no Docker (rodou
     `docker compose up`?)";
   - parado → erro "o container `X` não está rodando";
   - rodando sem a porta publicada → erro "o container `X` não publica a
     porta N";
   - rodando com porta → conecta em host/porta descobertos (host: o IP da
     publicação, ou o host salvo quando a publicação é em `0.0.0.0`/`::`, o
     que cobre daemons remotos em que o usuário digitou o host);
   - Docker indisponível → usa host/porta salvos; se a conexão então falhar,
     a mensagem ganha "(Docker indisponível: usou host:porta salvos)".
4. Conexões laterais (cancelamento) reaproveitam o alvo já resolvido; uma
   reconexão resolve de novo (cobre `down`/`up` com porta nova).

Erros novos em `DbError::Docker`, traduzidos (pt/en). CLI/MCP: código de erro
novo `docker` (saída 1).

## 8. Formulário

```
╭ Nova conexão ──────────────────────────────────────────────────────╮
│ Origem         ✎ manual   🐳 docker                                │
│ Container      🐘 meuprojeto · db   postgres:16                    │
│ Nome           meuprojeto-db                                       │
│ Grupo                                                              │
│ Tipo           🪶 sqlite  🐘 postgres  🐬 mysql  🦭 mariadb          │
│ Host           127.0.0.1                  do container             │
│ Porta          55432                      relida a cada conexão    │
│ Usuário        app                        de POSTGRES_USER         │
│ Senha          ••••••                     de POSTGRES_PASSWORD     │
│ Database       app                        de POSTGRES_DB           │
│ Modo da senha / TLS / CA / Produção / Transações como hoje          │
╰─[Salvar Enter][Testar conexão Ctrl+T][Cancelar Esc]────────────────╯
```

- **Origem** é derivada do vínculo **[decisão do Claude]**: escolher "docker"
  (←/→/Espaço/clique) abre a lista; escolher um container cria o vínculo; Esc
  na lista sem escolher volta a "manual". Escolher "manual" remove o vínculo e
  mantém os valores.
- **Container** só aparece com vínculo; Enter (ou Espaço) reabre a lista para
  trocar. Vínculo salvo sem container na descoberta: o rótulo salvo com "não
  encontrado" em cinza.
- Com vínculo: Tipo cicla só os engines de rede; linha Túnel SSH some.
  Host e porta continuam editáveis (reserva).
- Anotações em cinza à direita do valor ("do container", "relida a cada
  conexão", "de VAR"), quando cabem; editar o campo apaga a anotação dele.
  Ao editar uma conexão com vínculo, só Host e Porta têm anotação.
- **Lista de containers**: desenhada dentro do próprio formulário (título
  "Containers Docker"), ↑/↓ movem, Enter escolhe, Esc volta; clique escolhe.
  Enquanto procura: "Procurando containers…"; indisponível: "O Docker não
  respondeu". Uma linha cinza (sem porta) não é escolhível; Enter nela mostra
  a dica no rodapé.

```
╭ Containers Docker ─────────────────────────────────────────────────╮
│ ● 🐘 meuprojeto · db      postgres:16       127.0.0.1:55432        │
│ ● 🦭 loja · mariadb       mariadb:11.4      127.0.0.1:3307         │
│ ○ 🐬 legado-mysql         mysql:8.0         parado                 │
│ ● 🐘 api-cache            postgres:15       sem porta publicada    │
╰─[Escolher Enter][Voltar Esc]───────────────────────────────────────╯
```

- Linha Tipo: ícone antes de cada engine, no conjunto escolhido em `icons`
  (emoji, nerd; `none` mostra só o texto).
- Validação: Origem docker exige um container (já garantido pelo fluxo).
- "Testar conexão" passa pela mesma resolução da §7.

## 9. Ícones

- `Icon::Docker`: emoji 🐳, Nerd Font `md-docker` (U+F0868); nenhum no
  conjunto `none`. `Icon::Manual` (origem manual): ✎ (emoji/none), Nerd
  `md-pencil` (U+F03EB).
- 🐳 depois do nome da conexão na árvore de Databases, no seletor F6 e no
  cabeçalho do editor; o seletor F6 também ganha o ícone do engine antes do
  nome **[decisão do Claude]**.

## 10. CLI e MCP

- A resolução da §7 vale para `query`, `schemas`, `tables`, `describe` e todas
  as ferramentas do MCP, por estar em `connect_with`.
- `databasetui connections` e a ferramenta `list_connections` ganham a coluna
  `docker`: `projeto/serviço`, o nome do container ou nulo.
- Código de erro `docker` no JSON de erros.

## 11. Testes

- Unitários (JSON de `docker inspect` gravado como fixture): detecção de
  engine, credenciais, portas (rodando, parado, sorteada, sem publicação),
  host, rótulos, ordem; escolha do container no Compose com scale; resolução
  com um executor falso do comando `docker` (encontrado, parado, não
  encontrado, sem porta, indisponível → reserva).
- Config: ida e volta do toml com `[connection.docker]` nas duas formas;
  arquivo antigo carrega.
- Formulário: linha Origem só com descoberta ou vínculo; fluxo docker→lista→
  escolha preenche; Esc volta a manual; manual remove vínculo; Tipo sem
  sqlite; SSH some; anotações somem ao editar; snapshots 80x24 do formulário
  com Docker e da lista.
- Integração (`tests/net_docker.rs`, no job de integração que já sobe os
  containers do `compose.yaml`): descobre o serviço Postgres do próprio
  compose, conecta por vínculo Compose e por nome, e confere o erro de
  container inexistente.

## 12. Documentação

Guia do usuário (formulário, `[connection.docker]`, `DATABASETUI_DOCKER`,
limitações), referência do CLI (coluna `docker`, código `docker`), CHANGELOG.

## 13. O que fica para quem implementa

Nomes internos, divisão em módulos (`src/docker/`), formato exato das
mensagens dentro do espírito acima, larguras de colunas da lista.

## 14. Decisões do Claude

1. `DATABASETUI_DOCKER` troca o programa (`podman`).
2. Docker + SSH na mesma conexão: o túnel vence.
3. Detecção de engine por imagem, depois variáveis, depois porta exposta.
4. Tempo limite de 3 s para a descoberta e para a resolução.
5. Docker indisponível ao conectar: usa host/porta salvos e avisa se falhar.
6. Host salvo vale quando a publicação é em `0.0.0.0`/`::`.
7. Origem derivada do vínculo; a lista abre ao escolher "docker".
8. A lista é desenhada dentro do formulário, não como outro diálogo.
9. Seletor F6 ganha o ícone do engine junto do 🐳.
10. Container parado com porta sorteada é escolhível.
