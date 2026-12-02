# M5 — Túnel SSH — Design

Data: 2026-12-01
Status: implementado (ver "Emendas da implementação" no fim)
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md` (§7.5, 7.6, 8)
Roteiro: `docs/superpowers/plans/2026-11-28-roadmap.md` (linha M5)
Pendências incluídas: itens de `2026-12-01-m4-followups.md` (mapa na seção 7). Os
arquivos `2026-11-28-m1-followups.md` e `2026-11-29-m2-followups.md` não têm item
marcado para o M5.

## 1. Intenção

Muitos servidores de banco não ficam expostos na rede: só se chega a eles por um
bastion SSH. Hoje quem usa o `dbtui` nesses servidores abre um `ssh -L` (ou um
`LocalForward` no `~/.ssh/config`) num terminal e aponta a conexão para
`127.0.0.1`. O M5 embute o túnel no app. A conexão salva diz por onde passar, e o
app faz o resto: lê o `~/.ssh/config`, usa o ssh-agent e as chaves, confere o
`known_hosts`, pergunta o que precisa perguntar (fingerprint, passphrase, senha,
código 2FA) dentro da própria TUI e derruba o túnel quando ninguém mais usa.

O usuário que motivou o marco tem um caso simples: um salto, chave no agent, e
hoje usa isto:

```
Host tunel-7lagoas-db
  HostName 177.128.224.191
  Port 22222
  User srvmgf
  LocalForward 33306 db:3306
```

Mas o projeto é open source. Quem chega até um banco por SSH costuma ter
ProxyJump, ProxyCommand (cloudflared, AWS SSM), 2FA no bastion, chaves no
1Password ou no Secretive, certificados SSH. O túnel precisa se comportar como o
`ssh` do OpenSSH que essas pessoas já usam, na mesma configuração. Um alias que
funciona no terminal deve funcionar no `dbtui`. Quando não funcionar, a mensagem
diz o motivo.

O usuário delegou as decisões técnicas ao arquiteto do projeto (este documento).

## 2. Objetivos

1. **Túnel embutido** com `russh` para PostgreSQL, MySQL e MariaDB. Um bloco `ssh`
   opcional na conexão salva. O host e a porta do banco passam a ser vistos **a
   partir do bastion** (o `db:3306` do `LocalForward` acima).
2. **`~/.ssh/config` com a semântica do OpenSSH**, que também lê o
   `/etc/ssh/ssh_config`: `Host` (padrões, `!`), `Match` (critérios
   `all`/`host`/`originalhost`/`user`/`localuser`), `Include`, primeiro valor
   vence, tokens (`%h %p %r %u %n %d %%` e `~`) e as palavras-chave da §6.3.
3. **Autenticação como a do OpenSSH**: ssh-agent (`SSH_AUTH_SOCK` e
   `IdentityAgent`), chaves (`IdentityFile`, as padrão, com passphrase),
   certificados (`CertificateFile`, `*-cert.pub` e os do agent), `IdentitiesOnly`,
   keyboard-interactive (2FA, OTP, push) e senha.
4. **Saltos**: `ProxyJump` (vários saltos, cada um resolvido pelo
   `~/.ssh/config` e com seu próprio `known_hosts`) e `ProxyCommand`.
5. **`known_hosts` correto**: arquivos de usuário e globais, entradas com hash
   (`|1|`), padrões com curinga e `!`, `[host]:porta`, `@revoked`,
   `HostKeyAlias`, `StrictHostKeyChecking` e `HashKnownHosts`. Host desconhecido
   abre um modal com o fingerprint. Chave **mudada** é erro, nunca pergunta.
6. **Perguntas dentro da TUI, durante o login**: fingerprint, passphrase, senha e
   as perguntas do keyboard-interactive aparecem em modais enquanto o handshake
   espera. Não é preciso refazer a conexão para responder.
7. **Um túnel por conexão salva**, compartilhado pelas abas, pelos workers de
   metadados, pelo export e pela conexão auxiliar de cancelamento. O túnel faz um
   login só, mostra cada pergunta uma vez e fecha depois de um tempo sem uso.
8. **Segredos SSH no keyring** (senha SSH e passphrase), com os mesmos modos da
   senha do banco (`keyring`, `ask`, `none`) (§7.6 do spec).
9. **Formulário** com a seção SSH. Mostra o que o alias resolve
   (`srvmgf@177.128.224.191:22222`), sugere host e porta do banco a partir do
   `LocalForward` do alias e testa as duas etapas no **Testar conexão**.
10. **Erros que dizem onde falhou**: qual salto, qual etapa (rede, chave do host,
    autenticação, encaminhamento até o banco, ProxyCommand) e o que fazer.
11. **Testes**: unitários para config/known_hosts/autenticação, servidor `russh`
    em processo (roda na CI, Linux e macOS) e integração contra `openssh-server`
    na compose (dois bastions para o ProxyJump), passando pelo Postgres e pelo
    MySQL/MariaDB da matriz.
12. As **pendências do M4** escolhidas (seção 7).

## 3. Não-objetivos (M5)

- Windows (fora da v1 do projeto todo). O túnel usa socket Unix e o agent por
  socket Unix (Linux e macOS).
- Kerberos/GSSAPI, `@cert-authority` no `known_hosts` (a chave do host aparece
  como desconhecida e o usuário confirma pelo fingerprint), chaves FIDO
  (`sk-*`) fora do agent, chaves DSA.
- Reaproveitar o `ControlMaster`/`ControlPath` do OpenSSH, agent forwarding,
  `RemoteForward`, `DynamicForward`, `ProxyUseFdpass`.
- `Match exec`, `Match localnetwork`, `Match tagged`, `canonical`/`final` e
  `CanonicalizeHostname`. Um bloco `Match` com critério não suportado **não se
  aplica**, e o "Testar conexão" avisa qual linha foi ignorada.
- Túnel para SQLite (é arquivo local).
- Colar um comando `ssh …` ou uma URL `ssh://`.

## 4. Anti-objetivos (falhas mesmo que funcione)

- **Aceitar uma chave de host trocada** com uma tecla, ou conectar sem verificar
  a chave. `StrictHostKeyChecking no` vira `accept-new`: chave nova entra sem
  perguntar, chave mudada nunca é aceita.
- **Abrir o banco para outros usuários da máquina**. Uma porta TCP em
  `127.0.0.1` deixaria qualquer usuário local usar o túnel. O ponto local é um
  socket Unix num diretório `0700` do usuário (§6.2).
- **Segredo em texto puro** (senha SSH, passphrase, resposta de 2FA) em arquivo,
  log, histórico, mensagem ou `Debug`. Respostas de 2FA nunca são guardadas.
- **UI parada** esperando rede, agent, keyring ou o `ProxyCommand`. Tudo fora da
  thread de UI, com limite de tempo, exceto o tempo em que o usuário pensa num
  modal (esse não conta e é cancelável).
- **Mexer no ambiente SSH do usuário sem ele pedir**. O app só escreve no
  `known_hosts` quando o usuário confia num host (ou com `accept-new`). Nunca
  altera o `~/.ssh/config` nem adiciona chaves ao agent. Os testes nunca tocam no
  `~/.ssh` real.
- **Erro ambíguo**: "connection refused" sem dizer se foi o bastion ou o banco
  atrás dele.
- **Fluxo sem SSH piorar**: conexões sem bloco `ssh` se comportam exatamente
  como no M4, e todos os testes do M1–M4 continuam passando.

## 5. Abordagens consideradas

| Abordagem | Prós | Contras | Decisão |
|---|---|---|---|
| **A) Túnel embutido com `russh`**, uma sessão SSH por conexão salva, compartilhada, um canal `direct-tcpip` por conexão de banco | perguntas na TUI durante o handshake; erros estruturados; cancelável; testável em processo; sem depender do OpenSSH instalado; um login para todas as abas | parser de `ssh_config` e verificação de `known_hosts` escritos por nós (o `russh` só traz o básico) | **Escolhida** |
| B) Chamar o `ssh` do sistema (`ssh -N -L` ou `-W`) | herda todo o `ssh_config` de graça | fingerprint, passphrase e 2FA precisam de um TTY (ou de truques com `SSH_ASKPASS`); erros viram texto de stderr; depende do binário e da versão; um processo por túnel para gerenciar | descartada |
| C) `russh` com um login por sessão de banco | mais simples (sem gerente de túneis) | cada aba, worker de metadados e cancelamento faz um login novo no bastion e repete as perguntas; carga no bastion; 2FA a cada aba | descartada |

**Bibliotecas de apoio, avaliadas e descartadas.**
- O `russh-config` lê poucas palavras-chave e não tem `Include` nem `Match`.
- O `ssh2-config` não tem `Match`, `IdentitiesOnly`, `IdentityAgent`,
  `UserKnownHostsFile`, `HashKnownHosts` nem `HostKeyAlias`, e embute tabelas de
  algoritmos.
- O `russh::keys::known_hosts` casa o nome exato e entradas com hash, mas ignora
  padrões com curinga e `!` e marcadores como `@revoked`, e uma chave que não
  consegue ler numa linha do host faz a consulta falhar.

Por isso, `ssh::config` e `ssh::known_hosts` são módulos nossos, pequenos e
testados por tabela. O `russh` cuida do protocolo, das chaves (`russh::keys`,
que reexporta `ssh-key`) e do cliente de agent.

## 6. Desenho

### 6.1 Visão geral

```
UI ──(AppEvent::SshPrompt)──◄── Tunnels (gerente, compartilhado)
                                  │ um Tunnel por conexão salva
                                  │  ├─ sessão SSH (russh) ─ saltos (ProxyJump/ProxyCommand)
                                  │  └─ socket Unix privado  ◄── driver sqlx (Pg/MySQL)
open_session ─► Tunnels::lease ───┘        cada accept → canal direct-tcpip db_host:db_port
```

`db::open_session` continua sendo a entrada única. Para uma conexão com `ssh`:

1. resolve a senha do banco (como no M4; `PasswordRequired` continua no fluxo
   "falha, pergunta, retoma");
2. pede um `TunnelLease` ao `Tunnels`, que reusa um túnel vivo ou abre um. As
   perguntas SSH acontecem aqui, ao vivo (§6.6);
3. conecta o driver no ponto local do lease, com o limite de tempo do M4.

Para não espalhar parâmetros, `open_session` passa a receber um
`ConnectContext { secrets: Secrets, tunnels: Tunnels, prompter: Arc<dyn Prompter>,
progress: Option<ProgressFn> }` (todos `Clone`), em vez do `&Secrets` atual. O
`progress` recebe as etapas para o `SessionEvent::Connecting` (§6.10). Todo
chamador muda uma vez: worker, metadados, export, teste de conexão e testes de
rede.

O `TunnelLease` entra no `ConnectTarget` (campo novo `via: Option<TunnelLease>`,
um `Arc` clonável). A sessão do driver guarda o target, e a conexão auxiliar de
cancelamento guarda uma cópia. Assim o túnel vive enquanto houver uma sessão
usando-o, e o cancelamento passa pelo mesmo túnel.

O driver continua sendo escolhido pela configuração original. O registro de fakes
por host `fake://` do M4 segue funcionando.

### 6.2 O ponto local: socket Unix privado

Em vez da "porta local efêmera" do spec geral, o túnel escuta num **socket Unix**:

- Diretório: `$XDG_RUNTIME_DIR/databasetui/` quando existir; senão
  `<temp_dir>/databasetui-<uid>/`. Criado com `0700`. Se já existir, precisa ser
  do usuário e ter `0700`; senão é erro, nunca uso silencioso.
- Arquivo por túnel: `t<n>/.s.PGSQL.<db_port>`. O PostgreSQL exige esse nome
  dentro de um diretório, e o MySQL aceita qualquer caminho. O caminho completo
  fica abaixo de 100 bytes (limite do macOS); com `temp_dir` longo demais, vai
  para `/tmp/databasetui-<uid>/`.
- O diretório do túnel é apagado ao fechar o túnel. Na inicialização, sobras de
  processos que já morreram (o `pid` fica no nome do diretório `t<pid>-<n>`) são
  removidas.

Por que socket Unix: só o dono do diretório consegue conectar. Com uma porta TCP,
outro usuário da máquina usaria o túnel para alcançar o banco (no bastion de uma
empresa onde o próprio `dbtui` roda, spec §3, isso importa).

**TLS continua fim a fim e com o nome certo.** Conferido no código do
`sqlx 0.9.1`: os dois drivers fazem o upgrade TLS também sobre socket Unix. O
PostgreSQL usa `host` como nome do certificado mesmo com `.socket(dir)`; no MySQL
o nome vem de `.tls_sni_servername(db_host)`. Então `verify-full` contra o nome
real do banco funciona através do túnel (com `ssh -L` e `127.0.0.1` não
funciona).

**Plano B** (se algum teste de integração mostrar um problema do sqlx com socket
Unix): TCP em `127.0.0.1:0`, com `hostaddr` (PG) e `tls_sni_servername` (MySQL)
para o TLS. O túnel aceita só o número de conexões que foram pedidas
(`expect()` antes do connect) e recusa as outras. Essa troca fica restrita a
`ssh::tunnel` e ao `TunnelLease::endpoint()`.

### 6.3 Configuração: `connections.toml` e `~/.ssh/config`

`ConnectionParams::Network` ganha `ssh: Option<SshParams>` com
`#[serde(default)]`. No arquivo vira uma subtabela:

```toml
[[connection]]
id = "…"
name = "7lagoas"
kind = "mysql"
host = "db"                 # visto a partir do bastion
port = 3306
user = "app"
password = "keyring"

[connection.ssh]
host = "tunel-7lagoas-db"   # alias do ~/.ssh/config ou nome/IP
# user = "srvmgf"           # opcionais: sobrepõem o ~/.ssh/config
# port = 22222
# identity_file = "~/.ssh/id_ed25519"
secrets = "keyring"         # keyring | ask | none   (senha SSH e passphrase)
```

`SshParams { host: String, user: Option<String>, port: Option<u16>,
identity_file: Option<PathBuf>, secrets: PasswordMode }`. Arquivos sem `ssh`
continuam lendo e são gravados sem a subtabela. Um teste de ida e volta garante
que o `toml` grava a subtabela depois dos campos planos do `flatten`.

**Precedência** (como o `ssh -l user -p port -i key alias`): campo preenchido no
formulário > `~/.ssh/config` > `/etc/ssh/ssh_config` > padrão do OpenSSH (porta
22, usuário local, `~/.ssh/id_{rsa,ecdsa,ecdsa_sk,ed25519,ed25519_sk}`). O
`identity_file` do formulário entra **antes** dos `IdentityFile` do config, como
o `-i`.

**`ssh::config` (módulo nosso).** Ele cobre:
- **Leitura**: arquivo do usuário, depois o do sistema. Palavras-chave sem
  distinção de maiúsculas, `=` opcional, aspas e comentários. O primeiro valor
  obtido vence; `IdentityFile` e `CertificateFile` acumulam.
- **`Host`**: padrões com `*`, `?` e `!`.
- **`Match`**: critérios `all`, `host`, `originalhost`, `user` e `localuser`;
  os outros fazem o bloco não se aplicar e geram um aviso.
- **`Include`**: com glob, relativo a `~/.ssh` ou `/etc/ssh`, até 16 níveis.
- **Tokens**: `%%`, `%h`, `%p`, `%r`, `%u`, `%n`, `%d`, `%l`, `%L`, `%i`, `~` e
  `${VAR}`, onde o OpenSSH os aceita.

Palavras-chave usadas:

| Grupo | Palavras-chave |
|---|---|
| destino | `HostName`, `Port`, `User`, `HostKeyAlias` |
| chaves | `IdentityFile`, `CertificateFile`, `IdentitiesOnly`, `IdentityAgent`, `AddKeysToAgent` (ignorada, nunca adiciona) |
| métodos | `PubkeyAuthentication`, `KbdInteractiveAuthentication`, `PasswordAuthentication`, `PreferredAuthentications`, `BatchMode`, `NumberOfPasswordPrompts` |
| saltos | `ProxyJump`, `ProxyCommand` (`none` desliga) |
| host keys | `UserKnownHostsFile`, `GlobalKnownHostsFile`, `StrictHostKeyChecking`, `HashKnownHosts` |
| tempo | `ConnectTimeout`, `ServerAliveInterval`, `ServerAliveCountMax` |
| formulário | `LocalForward` (só para sugerir host/porta do banco) |

As outras palavras-chave são ignoradas. As que mudariam o comportamento e não
são suportadas (`ControlMaster`, `ControlPath`, `ProxyUseFdpass`,
`CanonicalizeHostname`, `GSSAPIAuthentication yes`) aparecem como avisos no
"Testar conexão".

O resultado é um `ResolvedHost` (host real, porta, usuário, identidades,
certificados, agent, saltos, arquivos de known_hosts, política de chave, tempos,
avisos), produzido por uma função pura
`resolve(alias, overrides, &SshEnv) -> Result<ResolvedHost, ConfigError>`.

**`SshEnv`**: diretório home, usuário local, caminhos dos arquivos de config,
`SSH_AUTH_SOCK` e o diretório de runtime. É lido uma vez em `main` e injetado.
Nenhum código da biblioteca lê `HOME`, `SSH_AUTH_SOCK` ou `~/.ssh` diretamente,
então os testes usam diretórios temporários.

O config é relido a cada túnel novo (é barato). Assim uma mudança no
`~/.ssh/config` vale sem reiniciar o app.

### 6.4 Estabelecer o túnel

`Tunnels` é um serviço `Clone` (como `Secrets`), criado em `main`, guardado no
`App` e copiado para `SessionSpec`, `ConnectSpec` e o teste de conexão.
`Tunnels::lease(&ConnectionConfig, &Secrets, &Prompter, timeout) ->
Result<TunnelLease, DbError>`.

- **Chave do túnel**: id da conexão + os campos que mudam o destino (`ssh`,
  `host` e `port` do banco). Editar a conexão cria outro túnel; o antigo morre
  quando o último lease cai.
- **Voo único**: pedidos simultâneos para a mesma chave esperam o mesmo
  estabelecimento (uma sessão restaurada com 5 abas faz um login só, e cada
  pergunta aparece uma vez). Se esse estabelecimento falhar, todos recebem o
  mesmo erro. Se o pedido que o iniciou for cancelado e houver outros
  esperando, o estabelecimento continua por eles.
- **Etapas**, para cada salto, do primeiro ao último:
  1. transporte: TCP (`ConnectTimeout` do config, senão o `connect_timeout` do
     app), `ProxyCommand` (§6.5) ou canal `direct-tcpip` pelo salto anterior;
  2. handshake e chave do host (§6.7). O `client::Config` de cada salto ordena
     `preferred.key` pelos algoritmos que o `known_hosts` já tem para aquele
     nome (como o OpenSSH), e `preferred.host_key_certificates` fica vazio;
  3. autenticação (§6.8).

  Depois do último salto, o túnel abre o socket local. Antes de devolver o
  lease, abre um canal de teste até `db_host:db_port` e o fecha. Com isso, "o
  bastion não alcança o banco" aparece como erro SSH claro
  (`ForwardRefused`), e não como uma falha vaga do driver.
- **Limites de tempo**: cada etapa de rede usa o limite acima. O tempo em que um
  modal espera o usuário **não conta**. Cancelar (`F9`, `Esc` no export, fechar a
  aba) larga o future e, se ninguém mais esperar, o estabelecimento para.
- **Encaminhamento**: cada `accept` no socket local abre um canal
  `channel_open_direct_tcpip(db_host, db_port, "127.0.0.1", 0)` e copia nos dois
  sentidos (`tokio::io::copy_bidirectional` sobre o stream do canal). Se o canal
  for recusado, o socket local é fechado e o driver vê a conexão cair. Para não
  ficar sem explicação, o túnel guarda o último erro e o `ConnectionLost`
  mostra esse motivo.
- **Keepalive**: `ServerAliveInterval` (padrão do app: 30 s) e
  `ServerAliveCountMax` (padrão 3). Com isso um bastion que sumiu derruba o
  túnel em cerca de 90 s, não em horas.
- **Vida**: o túnel fecha **60 s** depois do último lease cair (um reconectar
  rápido não refaz o login) e imediatamente ao sair do app. Quando o túnel cai
  com sessões vivas, os streams fecham e os drivers relatam `ConnectionLost` pelo
  caminho do M4, com o texto "Túnel SSH caiu: {motivo}". A próxima execução abre
  um túnel novo.
- Tudo roda em tasks tokio. O `russh` usa o backend criptográfico **`ring`**
  (o mesmo do rustls do projeto, sem `aws-lc`/cmake), com `rsa` ligado para
  chaves e hosts RSA.

### 6.5 ProxyJump e ProxyCommand

- **`ProxyJump a,b`** (ou `user@host:port`): cada salto é resolvido pelo
  `ssh::config` como um `Host` próprio, com config, chaves, `known_hosts` e
  perguntas próprios. O `ProxyJump`/`ProxyCommand` do próprio salto é seguido
  recursivamente, como no OpenSSH, até 8 saltos, e um ciclo é erro. O salto `n+1`
  é um `russh::client::connect_stream` sobre o canal `direct-tcpip` aberto no
  salto `n`. Se o host tiver `ProxyJump` e `ProxyCommand`, vale o primeiro que
  aparece, como no OpenSSH.
- **`ProxyCommand`**: roda com `sh -c` (o `$SHELL` não é usado, como no
  OpenSSH), com os tokens expandidos. O stdin/stdout do processo é o transporte.
  O stderr é lido, e as últimas 20 linhas entram na mensagem de erro se o
  processo sair antes ou durante o handshake. O processo é morto quando o túnel
  fecha (`kill_on_drop`). `%h %p %r %n %%` como no OpenSSH.

### 6.6 Perguntas ao usuário durante o login

O estabelecimento recebe um `Prompter` (`Arc<dyn Prompter>`):

```rust
#[async_trait]
pub trait Prompter: Send + Sync {
    async fn ask(&self, req: PromptRequest) -> PromptAnswer;
}
pub enum PromptRequest {
    HostKey { hop: HopLabel, host_key_name: String, algorithm: String,
              fingerprint_sha256: String, save_to: PathBuf },
    Passphrase { hop: HopLabel, key_path: PathBuf, retry: bool },
    Password { hop: HopLabel, retry: bool },
    KeyboardInteractive { hop: HopLabel, name: String, instruction: String,
                          prompts: Vec<(String, bool /*echo*/)> },
}
pub enum PromptAnswer { Trust, Secret(Secret), Answers(Vec<Secret>), Declined }
```

- No app, o `UiPrompter` manda `AppEvent::SshPrompt { id, request, reply:
  oneshot::Sender<PromptAnswer> }`. A UI enfileira os pedidos e mostra um por
  vez (fila FIFO). Se o `reply` foi largado (cancelado), o pedido sai da fila e o
  modal fecha.
- **Modal aberto**: uma pergunta SSH **passa na frente** de qualquer modal que
  não seja outra pergunta SSH. O modal aberto (paleta, ajuda, formulário durante
  o "Testar conexão", senha do banco…) é guardado com o seu estado e volta
  quando a fila de perguntas esvazia. Motivo: o servidor conta o
  `LoginGraceTime` (120 s no padrão do `sshd`) enquanto o usuário não responde,
  então a pergunta não pode ficar esperando atrás de um modal esquecido.
- **O servidor desiste enquanto espera** (`LoginGraceTime`): o túnel falha com
  `SshError::ServerGaveUp { hop }` ("o servidor encerrou o login enquanto
  esperava sua resposta; tente de novo"), sem reconectar sozinho. Nada do que
  já foi respondido se perde: a confiança no host já foi gravada e uma
  passphrase que decifrou a chave fica na memória na hora (§6.9). Assim, a
  nova tentativa só pergunta o que é de uso único.
- `AppEvent` deriva `Clone`, e `oneshot::Sender` não é `Clone`. Por isso, a
  resposta viaja num `PromptReply(Arc<Mutex<Option<oneshot::Sender<…>>>>)`,
  que responde uma vez só.
- Sem UI (testes de driver/integração): `ScriptedPrompter` com respostas
  prontas. Com `secrets = "none"` ou `BatchMode yes`, só a pergunta de chave de
  host pode aparecer; passphrase, senha e 2FA viram erro direto ("autenticação
  não interativa falhou").
- **Senha e passphrase** consultam primeiro o `Secrets`, com chaves novas por
  conexão (§6.9). Só perguntam quando não há segredo guardado ou quando o
  guardado falhou (`retry: true`, com o aviso "senha anterior recusada").
- **Keyboard-interactive**: uma rodada é tratada como **senha** (guardada
  conforme `secrets`) só quando tudo isto vale:
  - tem exatamente uma pergunta;
  - a pergunta é oculta;
  - o texto contém `password`, `senha`, `contraseña`, `passwort` ou
    `mot de passe` (sem distinção de maiúsculas);
  - o texto não contém `code`, `código`, `otp`, `token`, `verification`,
    `verificação` nem `one-time`.

  Servidores com PAM pedem a senha assim (`Password:`). O Google Authenticator
  (`Verification code:`) e o Duo não passam no filtro. Qualquer outra rodada é
  sempre perguntada e nunca guardada, nem em memória. Se uma resposta guardada
  pela regra falhar, a próxima tentativa pergunta (`retry`).

### 6.7 Chave do host (`ssh::known_hosts`, módulo nosso)

- **Nome procurado**: `HostKeyAlias`, se houver (usado como está, sem
  `[..]:porta`, como o OpenSSH); senão o `HostName` resolvido, e com porta
  diferente de 22, `[nome]:porta`. Cada salto usa o próprio nome.
- **Arquivos**: os `UserKnownHostsFile` (padrão `~/.ssh/known_hosts` e
  `~/.ssh/known_hosts2`) e os `GlobalKnownHostsFile` (padrão
  `/etc/ssh/ssh_known_hosts` e `ssh_known_hosts2`).
- **Linhas**: casam por padrão (`*`, `?`, `!`, lista com vírgulas) ou por hash
  HMAC-SHA1 (`|1|sal|hash`). Linhas inválidas ou de tipo de chave desconhecido
  são puladas, nunca derrubam o arquivo inteiro. `@cert-authority` é ignorado
  (§3).
- **Resultado**:
  - `Trusted`: alguma linha casa com a mesma chave.
  - `Revoked`: a chave aparece com `@revoked`. É erro.
  - `Changed { file, line, known_fingerprints }`: o nome casa, mas só com
    chaves diferentes, **de qualquer algoritmo**. É erro com o texto do OpenSSH
    adaptado ("A CHAVE DO HOST MUDOU… possível ataque… corrija a linha {file}:{line}").
    Nunca vira pergunta.
  - `Unknown`: nenhuma linha casa.
- **`StrictHostKeyChecking`**:
  - `ask` (padrão): `Unknown` abre o modal (§6.10).
  - `yes`: `Unknown` é erro.
  - `accept-new`, `no` ou `off`: grava sem perguntar.

  `Changed` e `Revoked` são sempre erro, em qualquer modo.
- **Gravar**: acrescenta uma linha ao **primeiro** `UserKnownHostsFile` (cria o
  arquivo `0600` e o diretório `0700` se faltarem), com hash quando
  `HashKnownHosts yes`. A linha entra numa única escrita `O_APPEND`, como o
  OpenSSH faz. Isso roda na task do túnel, nunca na UI. Se a gravação falhar, o
  host é confiado **só nesta execução do app** e o aviso diz por quê.
- **Algoritmo**: como no OpenSSH, o túnel prefere na negociação os algoritmos
  que o `known_hosts` já tem para o nome (§6.4), então "mesma máquina, outro
  algoritmo" quase não acontece. Se acontecer, o resultado é `Changed`
  (seguro), e a mensagem sugere conferir com `ssh-keyscan`.
- O `check_server_key` do `russh` recebe `PublicKeyOrCertificate`. Um
  certificado de host nunca é negociado (lista vazia), e o código trata o caso
  como `Unknown` pela chave pública dele, por defesa.

### 6.8 Autenticação

Segue a ordem do OpenSSH dentro dos métodos que o servidor oferece
(`PreferredAuthentications` muda a ordem), parando no primeiro sucesso:

**Vários fatores** (`AuthenticationMethods publickey,keyboard-interactive` no
servidor, o 2FA mais comum em bastions): uma falha com `partial_success` conta
como etapa vencida. O laço continua com os métodos que o servidor ainda lista
(`remaining_methods`), sem repetir o método vencido. A autenticação só termina
com `Success` ou quando nada mais pode ser tentado.

1. **`publickey`** (se `PubkeyAuthentication` não for `no`):
   - **Ordem das identidades**:
     1. as do agent (`IdentityAgent`, senão `SSH_AUTH_SOCK`; `none` desliga),
        certificados incluídos. Com `IdentitiesOnly yes`, entram só as do agent
        que correspondem a um `IdentityFile`;
     2. as `IdentityFile` (do formulário primeiro), cada uma com seu
        `CertificateFile` ou `<arquivo>-cert.pub`. Uma `IdentityFile` cuja chave
        pública já está no agent assina pelo agent, sem pedir passphrase.
   - **Chave cifrada**: pede a passphrase (§6.6), com até 3 tentativas por
     chave.
   - **Arquivos ausentes**: as `IdentityFile` padrão que não existem são
     puladas em silêncio; uma explícita que não existe vira aviso.
   - **Limite de tentativas**: o servidor costuma desconectar depois de 6
     tentativas (`Too many authentication failures`). Se isso acontecer, o erro
     sugere `IdentitiesOnly yes` ou o campo de chave do formulário.
2. **`keyboard-interactive`** (se não estiver desligado): as rodadas vão para o
   `Prompter` (§6.6).
3. **`password`**: o segredo guardado ou uma pergunta. Até
   `NumberOfPasswordPrompts` tentativas (padrão 3).

Senha e passphrase guardadas só são oferecidas ao salto ao qual pertencem
(§6.9).

Falha final: `SshError::AuthFailed { hop, tried: Vec<Method> }`, com a lista do
que foi tentado ("tentou: agent (2 chaves), ~/.ssh/id_ed25519, senha").

Depois de um sucesso, a senha ou passphrase usada vai para o keyring (modo
`keyring`), pelo mesmo mecanismo do M4 que só grava depois de funcionar.

### 6.9 Segredos

O `Secrets` do M4 passa a ser indexado por `SecretKey { conn_id, kind }`, com
`kind` = `Db | SshPassword | SshPassphrase`.

- **Entradas no keyring**: o usuário da entrada continua `conn_id` para `Db`
  (compatível com o M4), `conn_id:ssh-password` e `conn_id:ssh-passphrase`.
- **Dono do segredo**: o valor guardado é um registro
  `{ owner, secret }`, serializado só para o keyring e com `zeroize`. O `owner`
  é `user@host:port` do salto (senha) ou o caminho canônico da chave
  (passphrase). Um segredo só é oferecido quando o `owner` bate. Assim, com
  `ProxyJump a,b`, a senha de `a` nunca vai para `b`, e um `HostName` trocado no
  `~/.ssh/config` não recebe a senha do host antigo. Quando o `owner` não bate,
  o app pergunta, e o novo segredo substitui o antigo depois de funcionar.
- **Keyring**: guarda só os segredos do **último salto** (o bastion da conexão)
  e a passphrase da chave usada nele. Os saltos intermediários do `ProxyJump`
  ficam só na memória do processo, indexados pelo `owner`. Com isso, o keyring
  tem no máximo uma senha e uma passphrase por conexão, que podem ser apagadas
  sem listar o keyring (o `keyring-core` não lista).
- **Passphrase na memória**: fica na memória assim que decifra a chave (essa é
  a prova de que está certa). Vai para o keyring depois de a autenticação
  funcionar.
- **Ao editar ou apagar** a conexão: `forget_password`, `update_saved_password`
  e `forget_deleted_password` tratam as três chaves. Mudar o `ssh.host`, o
  `ssh.user` ou a `identity_file` esquece os segredos SSH.
- `secrets = "ask"`: só memória. `none`: nunca pergunta senha/passphrase (§6.6).

### 6.10 UI

**Formulário de conexão (rede).** Ganha uma linha de escolha `Túnel SSH` com as
opções `não` e `sim`. Com `sim`, aparecem mais cinco linhas. O formulário passa a
**rolar** quando os campos não cabem (marcador `▲`/`▼` na borda, o campo com foco
sempre visível). Com isso, 80×24 continua valendo e entram campos futuros sem
outro modal. Esboço com SSH ligado (o formulário rola):

```
╭ Editar conexão ─────────────────────────────────────────────▲─╮
│ Banco        Postgres  [MySQL]  MariaDB  SQLite               │
│ Host         db                     (visto a partir do SSH)   │
│ Porta        3306                                             │
│ …                                                             │
│ Túnel SSH    não  [sim]                                       │
│ SSH host     tunel-7lagoas-db                                 │
│              → srvmgf@177.128.224.191:22222 · agent           │
│ SSH usuário  (do ~/.ssh/config: srvmgf)                       │
│ SSH porta    (do ~/.ssh/config: 22222)                        │
│ SSH chave    (padrão)                                         │
│ Segredos SSH [keyring]  perguntar  nenhum                     │
╰ Enter salvar · Ctrl+T testar · Esc cancelar ────────────────▼─╯
```

- **Linha de resolução** (`→ …`): mostra o que o `ssh::config` resolve para o
  `SSH host`. É recalculada fora da thread de UI, com debounce de 300 ms. Mostra
  também os saltos (`via bastion1 → bastion2`) e os avisos. Os campos vazios
  mostram o valor do config como texto discreto.
- **Sugestão do `LocalForward`**: ao escolher um alias com `LocalForward`, se o
  Host do banco estiver vazio ou for `127.0.0.1`/`localhost`, o app preenche Host
  e Porta com o destino do primeiro `LocalForward` (`db`, `3306`). A mensagem
  "Host e porta preenchidos a partir do LocalForward do alias" mostra o que
  mudou. Nunca sobrescreve um host que o usuário digitou.
- O rótulo do Host do banco ganha a dica `(visto a partir do SSH)` quando o
  túnel está ligado.
- **Testar conexão**: abre o túnel com um `Tunnels` temporário (que não é
  compartilhado e fecha ao terminar), mostra as perguntas e depois conecta o
  banco.
  - **Segredos**: lê os segredos SSH já guardados quando a conexão está sendo
    editada. Grava num `Secrets` temporário, como o M4 faz com a senha do
    banco. Senha e passphrase digitadas durante o teste ficam no estado do
    formulário (como a senha do banco do M4) e só vão para o `Secrets` real
    quando o formulário é salvo.
  - **`known_hosts`**: confiar num host durante o teste grava no `known_hosts`
    normalmente. A chave pertence ao host, não à conexão. O resultado tem as duas etapas: `SSH ok: srvmgf@177.128.224.191:22222
  (ED25519) · MySQL 8.0.36`, ou o erro com a etapa. Os avisos de config aparecem
  abaixo.

**Modal de chave de host** (`Modal::SshHostKey`): título `Host SSH desconhecido`.
Mostra o nome (`[177.128.224.191]:22222`), o salto (`via bastion1`, quando há
saltos), o algoritmo e o fingerprint `SHA256:…`, e onde será gravado. As teclas:
`y` confia (grava e segue), `n` ou `Esc` recusa (erro `HostKeyRejected`).
**`Enter` não faz nada**, para que um `Enter` digitado por reflexo não confie
num host.

**Modal de segredo/pergunta** (`Modal::SshPrompt`) serve para passphrase, senha
e keyboard-interactive:
- uma linha de entrada por pergunta, com máscara `•` nas ocultas;
- título conforme o caso (`Passphrase de ~/.ssh/id_ed25519`, `Senha SSH de
  srvmgf@177.128.224.191`, ou o `name` do servidor);
- `instruction` acima dos campos;
- `Tab` muda de campo, `Enter` envia e `Esc` desiste (erro `Declined`, registrado
  como conexão cancelada, sem mensagem de erro).

Reaproveita o `PasswordInput` do M4 e corrige o cursor que some depois de 56
caracteres (pendência). O `Modal::Password` do banco continua.

**Aba e Output.** Enquanto conecta por SSH, o status da aba mostra
`Conectando via {alias}…`. A etapa vem de um evento novo
`SessionEvent::Connecting { stage }`, com `stage` = `Ssh { hop }` ou `Database`.
As falhas de túnel entram no Output como as falhas de conexão do M4, com o
prefixo `SSH {user}@{host}:{port}:`.

### 6.11 Erros

`DbError` ganha `Ssh(SshError)`. O `localized()` monta o texto com o salto e a
etapa. Variantes de `SshError`:

| Variante | Quando | Texto (ideia) |
|---|---|---|
| `Config { file, line, message }` | `ssh_config` inválido, `Include` em ciclo | `~/.ssh/config:12: …` |
| `Resolve { hop, message }` / `Connect { hop, message }` | DNS, TCP recusado, timeout | `não alcança o bastion …` |
| `ProxyCommand { hop, status, stderr }` | processo saiu | código e últimas linhas |
| `HostKeyChanged { hop, file, line, fingerprint, known }` | §6.7 | aviso longo do OpenSSH adaptado |
| `HostKeyRevoked`, `HostKeyUnknown` (strict `yes`), `HostKeyRejected` (usuário recusou) | §6.7 | |
| `AuthFailed { hop, tried }` | §6.8 | lista do que foi tentado |
| `Agent { message }` | agent inacessível (aviso; segue sem ele) | |
| `ForwardRefused { db_host, db_port, reason }` | canal de teste recusado (`AllowTcpForwarding no`, host errado, banco fora do ar) | `o bastion não conseguiu abrir {db_host}:{db_port}: {reason}` |
| `LocalSocket { path, message }` | diretório do socket inválido | |
| `Unsupported(&'static str)` | `ProxyUseFdpass` etc. | |
| `Lost { message }` | túnel caiu (vira `ConnectionLost`) | `Túnel SSH caiu: …` |
| `Declined { hop }` | o usuário recusou uma pergunta nesta execução (senha, passphrase, host) | cancelado, sem erro vermelho |
| `ServerGaveUp { hop }` | o servidor desligou depois de uma pergunta nossa | |

`needs_password` do M4 não muda: os erros SSH nunca abrem o modal de senha do
banco.

### 6.12 Testes

- **Unitários (tabela)**: `ssh::config` (precedência, primeiro valor vence,
  padrões e `!`, `Match`, `Include` com glob e ciclo, tokens, aspas, `=`,
  palavras-chave desconhecidas), `ssh::known_hosts` (hash, padrões, portas,
  `@revoked`, `Changed` com outro algoritmo, linha inválida pulada, gravação com
  e sem hash, permissões) e a ordem de autenticação (função pura que monta a
  lista de tentativas).
- **Servidor `russh` em processo** (`tests/ssh_tunnel.rs`, sem Docker, roda no
  job `test` em Linux e macOS). O servidor aceita `direct-tcpip` para um
  servidor TCP de eco local. Cenários:
  - chave conhecida, desconhecida (confiar e recusar), mudada e revogada;
  - agent falso, com um `ssh-agent` real quando existir no PATH (senão pula com
    aviso);
  - chave cifrada (passphrase certa, errada e guardada);
  - senha e keyboard-interactive com OTP;
  - `IdentitiesOnly`, `Too many authentication failures` e ProxyJump com dois
    servidores em processo;
  - `ProxyCommand` com um script que faz ponte para o servidor (`nc`, ou um
    binário de teste);
  - canal recusado (`ForwardRefused`), túnel compartilhado (dois leases, um
    login), fechamento por ociosidade (relógio pausado), queda do túnel →
    `ConnectionLost`;
  - cancelamento durante uma pergunta;
  - permissões do socket e do diretório.
- **Integração Docker** (`tests/net_ssh.rs`, `DBTUI_IT=1`): serviços `ssh-bastion`
  e `ssh-inner` na compose, com imagem `alpine` + `openssh` construída por um
  `Dockerfile` em `tests/docker/sshd/`. As chaves de teste (host e usuário,
  **só de teste**) ficam em `tests/fixtures/ssh/`. O `ssh-bastion` alcança
  `pg18` e `mysql84`/`mariadb114`. O `ssh-inner` só é alcançável pelo
  `ssh-bastion` (rede interna da compose) e testa o ProxyJump. O teste confere:
  - consulta, cancelamento (pela conexão auxiliar através do túnel), transação e
    `tls = require` através do túnel, em PG e MySQL;
  - senha SSH;
  - `ForwardRefused` (host do banco errado);
  - ProxyJump;
  - queda do bastion (`docker compose restart ssh-bastion`) → `ConnectionLost`
    e reconexão na próxima execução.

  O `scripts/it.sh` sobe os serviços novos junto.
- **App (fakes)**: `testing` ganha um `FakeTunnels` (registrado por host como o
  driver falso) que pede perguntas roteiras e falha sob encomenda. `app_flow`
  cobre: modal de chave de host (`y` grava, `Esc` aborta, `Enter` não faz nada);
  pergunta enfileirada atrás de outro modal; passphrase guardada depois de
  funcionar; erro SSH no Output com o prefixo; "Testar conexão" com SSH;
  sugestão do `LocalForward`; formulário com rolagem e ida e volta do bloco
  `ssh` (`edit_only_the_name_keeps_every_other_field` estendido); segredo nunca
  renderizado (snapshot).
- Os testes nunca usam o `~/.ssh` real nem o agent real do desenvolvedor: o
  `SshEnv` aponta para diretórios temporários, e `SSH_AUTH_SOCK` é ignorado
  fora do `SshEnv`.

### 6.13 Documentação

- **README e `docs/README.pt-BR.md`**: a seção "SSH tunnels" com o bloco
  `[connection.ssh]`, a precedência, o que é lido do `~/.ssh/config`, o que não
  é suportado e o exemplo com o `LocalForward`. Também saem o aviso "arrives in
  M5" e a limitação conhecida, e a linha do roteiro é atualizada.
- **`docs/ARCHITECTURE.md`**: seção "SSH tunnels (M5)", com o gerente de
  túneis, o lease, o socket privado, as perguntas ao vivo, o `SshEnv` e o porquê
  dos módulos próprios.
- **`CONTRIBUTING.md`**: os serviços SSH da compose, as chaves de teste e como
  testar um alias real à mão sem gravar no `~/.ssh`.
- **`SECURITY.md`**: o modelo do túnel (socket privado, chave mudada nunca
  aceita, onde os segredos ficam).
- **`CHANGELOG.md`**: a entrada do M5.

## 7. Pendências do M4 incluídas

Entram as que tocam o fluxo de conexão e de segredos, que o M5 reescreve, e as
que afetam o que o usuário vê nos erros de túnel:

| Pendência (`2026-12-01-m4-followups.md`) | Onde |
|---|---|
| sqlx `reset()` engole erro de FK adiado/commit depois de um break (SQLite) — "First" | task própria, antes das outras |
| Histórico de runs substituídos enquanto conecta | worker/app de conexão |
| `Esc` numa aba conectando | decisão: **só `F9`** abandona (o `Esc` no editor mantém o sentido de edição; a dica de status passa a dizer `F9 cancela`). O design do M4 §6.4 é corrigido |
| `F9` durante um dreno com run novo na fila | worker/app de conexão |
| `connect_failed` não zera `use_pending` | app de conexão |
| Variáveis libpq (`PGSERVICE`, `PGCONNECT_TIMEOUT`, `PGTARGETSESSIONATTRS`, `PGSYSCONFDIR`) | `main.rs`, conferindo no código do sqlx quais ele lê |
| Diálogo de senha: cursor depois de 56 caracteres; export reiniciado usa o resultado atual em vez do capturado | §6.10 e export |
| Seletor de database deixa o worker de metadados da home conectado; upgrade de sessão antiga perde a database do vínculo de arquivo | app |
| Keyring: gravação atrasada depois de esquecer; senha esquecida mesmo quando gravar `connections.toml` falha; `verify_then_store` guarda o marcador depois de apagar | §6.9 |
| Deduplicar os drivers de rede (`connect_error`, `end_tx`, fechamento da conexão auxiliar, `meta_err` em `net.rs`; remover `with_side_connection` sem uso) | antes de mexer nas opções de conexão |
| Título do Result enquanto roda (`Done` vazio) | UI |
| Output com erros longos espremendo o SQL | UI (erros de túnel são longos) |

Continuam no arquivo de follow-ups: as outras pendências de driver (`bytea`,
savepoint fixo, FKs herdadas, defaults de coluna, `COPY stdin`), `ServerVersion`
público, `db::testing` atrás de feature (M8), posição de erro em query paginada,
visual block, `failure_status`, altura CJK, os testes a acrescentar.

## 8. Decisões tomadas pelo arquiteto

- `russh 0.65` com o backend `ring` e `rsa`; nenhuma outra crate SSH. O
  `ssh::config` e o `ssh::known_hosts` são nossos (§5).
- Socket Unix privado em vez de porta TCP (§6.2), com o plano B descrito.
- Um túnel por conexão salva, compartilhado, voo único, fecha 60 s depois do
  último uso.
- Perguntas SSH ao vivo pelo `Prompter`; a senha do banco continua com o fluxo
  "falha, pergunta, retoma" do M4.
- `StrictHostKeyChecking no` tratado como `accept-new`; chave mudada nunca é
  aceita; o `known_hosts` gravado é o do usuário, o mesmo do OpenSSH.
- Keyboard-interactive com uma única pergunta oculta é tratado como senha;
  respostas de 2FA nunca guardadas.
- Segredos SSH guardados com o dono (salto ou chave). No keyring ficam só os do
  último salto; os saltos intermediários ficam na memória.
- Pergunta SSH passa na frente de outros modais; o servidor desistir é erro
  claro, sem reconexão automática.
- `partial_success` (vários fatores) suportado.
- `ProxyJump`, `ProxyCommand`, keyboard-interactive e certificados entram (o
  spec geral deixava `ProxyJump` fora; mudou por ser um projeto aberto, a
  pedido do usuário).
- Formulário com rolagem em vez de um sub-formulário SSH.
- Sugestão de host/porta do banco a partir do `LocalForward`.
- `Enter` não confia num host desconhecido; só `y`.
- `F9` é a única tecla que abandona uma conexão em andamento.

## 9. Deixado para o plano

Features do tokio que faltam (`net`, `process`, `io-util`), versões exatas e a
checagem no `cargo deny` (advisories do `rsa`), o caminho
exato do socket e o nome dos diretórios, os textos pt-BR/en, a imagem e o
`Dockerfile` do `sshd`, como o servidor em processo é montado, a ordem e a
divisão das tasks.

## Emendas da implementação

O que a implementação mudou em relação ao texto acima:

- **§6.7**: `HostKeyAlias` vale como está (ver acima). Uma linha que casa o nome
  mas cuja chave não dá para usar (`ssh-dss`, `sk-*`) conta como chave conhecida
  e diferente, ou seja, `Changed` (mais estrito que "ignorar").
- **§6.11**: além das variantes da tabela existem `Declined { hop }` e
  `ServerGaveUp { hop }`. O formato exato de `HostKeyChanged` (campos, `Box`) é
  detalhe de implementação; `DbError::Ssh` guarda um `Box<SshError>`.
- **§6.10**: `SessionEvent::Connecting` só é emitido para conexões SSH.
- **§6.3**: `Match final` e `Match canonical` valem como verdadeiros (só há uma
  passada, que é a final), e `GSSAPIAuthentication yes` não gera aviso.
- **Testar conexão**: o `Tunnels` descartável tem a própria confiança de host
  (sessão) e fecha assim que o teste termina.
