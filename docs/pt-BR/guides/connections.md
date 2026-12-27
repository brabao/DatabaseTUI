---
title: Conexões
description: Conectar ao SQLite, PostgreSQL, MySQL, MariaDB e MongoDB.
---

Adicione, edite e teste conexões no painel Bancos, escolha como as senhas são guardadas, selecione uma database por aba e veja como valores, versões e cancelamento funcionam em cada banco.

![Gerenciando conexões](../../media/connections.gif)

No painel Bancos, `a` abre o formulário de conexão, `e` edita a conexão selecionada e `d`
a exclui. No formulário, `Tab` / `↓` e `Shift+Tab` / `↑` andam entre os campos, `Espaço`
ou `←` / `→` trocam uma opção, `Enter` salva, `Ctrl+T` testa a conexão e `Esc` fecha o
formulário.

| Campo | Significado |
|---|---|
| Origem | `✎ manual` ou `🐳 docker`; só aparece quando o Docker roda um container de banco, ou quando a conexão já segue um; veja [Containers Docker](#containers-docker) |
| Container | Com origem `docker`: o container que a conexão segue; `Enter` escolhe outro |
| Nome | O nome mostrado na árvore e nas abas |
| Grupo | Opcional: a pasta em que a conexão fica, como a empresa ou o cliente a que ela pertence; veja abaixo |
| Tipo | `sqlite`, `postgres`, `mysql`, `mariadb` ou `mongodb` (veja o guia do [MongoDB](mongodb.md)); trocá-lo sugere a porta padrão (5432, 3306 ou 27017), a não ser que você tenha digitado uma |
| Caminho | Só SQLite: o arquivo do banco |
| Host, Porta, Usuário | Onde e como quem conectar |
| Senha | Digitada mascarada (`•`). Ao editar, deixe vazia para manter a senha salva |
| Modo da senha | `keyring` (padrão), `perguntar` ou `nenhuma`; veja abaixo |
| Database | A database a abrir (PostgreSQL) ou o schema padrão (MySQL, MariaDB); vazio usa o padrão do servidor. No MongoDB, onde o `db` começa; vazio é `test` |
| TLS | `disable`; `prefer` (padrão: TLS quando o servidor oferece, sem TLS se não); `require` (TLS, sem conferir o certificado); `verify-ca` (o certificado precisa ser assinado por uma CA confiável); `verify-full` (confere também o nome do host) |
| CA | Só com `verify-ca` / `verify-full`: um arquivo PEM confiável além das raízes do sistema |
| Túnel SSH | Bancos de rede: `não` (padrão) ou `sim`; veja [Túneis SSH](ssh-tunnels.md) |
| SSH host, SSH usuário, SSH porta, SSH chave | Com o túnel ligado: um alias do `ssh_config` ou um nome de host, e substituições opcionais do que o `~/.ssh/config` diz |
| Segredos SSH | `keyring` (padrão), `ask` ou `none`: onde ficam senhas SSH e passphrases de chave |
| Produção | Marca a conexão como de produção (veja [Conexões de produção](production-safety.md#conexões-de-produção)) |
| Transações | `padrão` (manual em conexões de produção, autocommit nas outras), `auto` ou `manual`; um servidor MongoDB standalone fica sempre em autocommit (veja [Transações](transactions.md#mongodb)) |

## Grupos

Dê um Grupo às conexões para separá-las em pastas, uma por empresa, cliente ou projeto. Na
árvore Bancos, cada grupo é uma pasta: os grupos vêm primeiro, em ordem alfabética, depois
as conexões sem grupo, na ordem em que foram salvas. Uma pasta abre e fecha como qualquer
outro nó da árvore, e filtrar a árvore também encontra as conexões dentro de pastas
fechadas. Escolher conexão (`F6`) lista as conexões sob o nome do seu grupo, e abrir uma
conexão abre a pasta dela.

No formulário, `→` no campo Grupo completa o grupo que já existe e começa com o que você digitou, com a grafia
salva. `a` numa pasta, ou numa conexão dentro dela, abre o formulário com esse grupo
preenchido. Grupos ignoram maiúsculas e os espaços em volta: `acme` e `Acme ` são uma pasta
só, com o nome escrito como na primeira conexão do grupo no arquivo. Um Grupo vazio deixa a
conexão fora de qualquer pasta. Grupos têm um nível só: não há pastas dentro de pastas.

No `connections.toml`, o grupo é a chave `group` da conexão (veja
[connections.toml](../reference/config.md#connectionstoml)). A
[linha de comando](cli.md#grupos) e o [servidor MCP](mcp.md#grupos) também usam grupos.

## Containers Docker

Quando o Docker roda um container PostgreSQL, MySQL, MariaDB ou MongoDB nesta máquina, o
formulário começa com uma linha Origem: `✎ manual` ou `🐳 docker`. Escolher `docker` lista
os containers, primeiro os que estão rodando (`●`), depois os parados (`○`): o banco, o
projeto e o serviço do Compose (`loja · db`) ou o nome do container, a imagem e o endereço
que ele publica. `↑` / `↓` andam, `Enter` (ou um clique) escolhe, `Esc` volta ao
formulário.

Escolher um container preenche Tipo, Host, Porta, Usuário, Senha, Database e, se estiver
vazio, Nome. Usuário, senha e database vêm das variáveis de ambiente do container
(`POSTGRES_USER`, `MYSQL_PASSWORD`, `MARIADB_DATABASE`, `MONGO_INITDB_ROOT_USERNAME`…; sem usuário próprio, um container
MySQL ou MariaDB fica com `root` e a senha de root), e cada um desses campos diz em cinza de
onde veio o valor (`de POSTGRES_USER`). Variáveis terminadas em `_FILE` não são lidas: digite
essa senha você mesmo. A senha é guardada como o Modo da senha manda, como qualquer outra.

A conexão lembra o container: o projeto e o serviço do Compose, ou o nome do container fora
do Compose. A cada conexão (na TUI, no Testar conexão, na CLI, no servidor MCP, nas
exportações), o databasetui pergunta de novo ao Docker o endereço que o container publica,
então uma porta que muda a cada `docker compose up` continua funcionando. Host e Porta
salvos são só uma reserva, usada quando o Docker não pode ser consultado; se a conexão então
falhar, a mensagem diz isso. Quando o Docker publica em todos os endereços (`0.0.0.0`), vale
o Host salvo, então um Docker remoto funciona se você digitar o nome dele em Host. Um serviço
do Compose escalado em vários containers conecta no primeiro que está rodando.

- Um container rodando que não publica a porta do banco aparece em cinza e não pode ser
  escolhido: publique a porta (`ports:` no arquivo do compose).
- Um container parado pode ser escolhido; conectar nele avisa que ele não está rodando. O
  databasetui nunca liga, para nem cria containers.
- Escolher `✎ manual` desfaz o vínculo e mantém os valores. Uma conexão que segue um
  container não usa túnel SSH, e o Tipo só oferece os bancos de rede.
- A árvore Bancos, o Escolher conexão (`F6`) e o cabeçalho do editor marcam essas conexões
  com `🐳` (no conjunto de ícones `none`, nada).

O databasetui roda o comando `docker` (`docker ps` e `docker inspect`), então funciona com
Docker Desktop, OrbStack, Colima e contextos do Docker. Defina `DATABASETUI_DOCKER` para rodar
outro programa, como `podman`. O Docker tem 3 segundos para responder; quando não está
instalado, não está rodando ou demora demais, o formulário simplesmente não tem a linha
Origem. No `connections.toml` o vínculo é a subtabela `[connection.docker]` (veja
[connections.toml](../reference/config.md#connectionstoml)).

## Testar conexão

Testar conexão (`Ctrl+T`) conecta em segundo plano, sem salvar, e mostra
`OK — {produto} {versão}` ou o erro abaixo dos campos; `Esc` interrompe um teste em
andamento e mantém o formulário. Conectar nunca trava a interface e desiste depois de
`connect_timeout_secs` (10 segundos por padrão, veja [Configuração](../reference/config.md));
`F9` numa aba que ainda está conectando desiste na hora.

## Senhas

O databasetui nunca grava uma senha em arquivo, log, histórico ou mensagem. Com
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

## Databases e abas

Uma conexão PostgreSQL lista sob o seu nó todas as databases do
servidor que aceitam conexão (os templates ficam de fora), com a padrão marcada com `*`;
cada database expandida abre a sua própria conexão para os metadados. MySQL e MariaDB
listam os schemas direto, como o SQLite, e o MongoDB lista as suas databases. `F6` escolhe a conexão da aba e depois a
database (a lista carrega em segundo plano, com a database padrão selecionada). O rótulo
da aba fica `[conexão/database] título`. Escolher outra database abre uma sessão nova no
PostgreSQL e executa `USE` no MySQL e no MariaDB; no MongoDB a aba mantém a sessão e as
variáveis. Um `USE` (no MongoDB, `use`) que você mesmo executa também atualiza o rótulo. Os arquivos e a sessão lembram a database de cada aba.

Para começar um console numa conexão sem passar pelo `F6`, selecione-a no painel Bancos e
aperte `n`: um console novo abre nessa conexão e ganha o foco. Numa linha de database,
schema, tabela ou coleção, o console usa a database daquela linha (no MySQL e no MariaDB, o
schema é a database); na linha da própria conexão, a database configurada na conexão (no
PostgreSQL sem uma, o nome do usuário, como ao conectar; no MongoDB sem uma, `test`, como no
mongosh). Numa conexão MongoDB o console recebe JavaScript no estilo do mongosh e
[SELECT](mongodb-sql.md), como qualquer aba nela. O botão `❯` na borda de cima do painel faz o mesmo.

## Versões do servidor

Servidores mais antigos que PostgreSQL 13, MySQL 8.0, MariaDB 10.6
e MongoDB 6.0 geram um aviso na barra de status, uma vez por conexão e execução, e o databasetui conecta
mesmo assim. Um servidor MariaDB salvo como `mysql` (ou o contrário) é usado como o que
ele realmente é, com um aviso.

## Valores

Os statements que você digita usam o protocolo de texto, então toda coluna
chega como texto e é mostrada conforme o tipo: inteiros, floats e decimais (um inteiro
grande demais para 64 bits, como um `BIGINT UNSIGNED` grande, vira decimal), booleanos
(só no PostgreSQL; o `TINYINT(1)` do MySQL continua número, como o servidor diz), bytes,
JSON, UUIDs, datas e horas como o servidor as escreve. Tipos que o databasetui não conhece
(enums, arrays, geometria, extensões) aparecem como texto e nunca fazem a consulta
falhar. As sessões MySQL e MariaDB mantêm o `sql_mode` e o fuso horário do servidor, como
o cliente oficial.

## Cancelar

`F9` envia o cancelamento do próprio banco por uma conexão extra curta (`pg_cancel_backend`
no PostgreSQL, `KILL QUERY` no MySQL e no MariaDB) ou, no MongoDB, pede ao servidor que
encerre a operação (`killOp`), um por toque; se o statement não parar em 5 segundos, toque
de novo. O databasetui espera o cancelamento terminar antes de começar qualquer outra coisa
naquela conexão, então um cancelamento atrasado nunca atinge o statement seguinte; se a
conexão extra não responder em 5 segundos, ele fecha a conexão da aba (a próxima execução
reconecta). Um pedido de cancelamento que falha aparece na barra de status e a consulta
continua.

No MongoDB, o que o script escreveu antes do cancelamento fica, a não ser que estivesse numa
transação, e a mensagem diz quantas operações de escrita foram (veja
[Escrita](mongodb.md#escrita)). Numa transação, cancelar um statement que escreveu não deixa
nada para o commit (veja [Transações](transactions.md#mongodb)).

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
