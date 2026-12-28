---
title: Túneis SSH
description: Alcançar um banco por um bastion com o cliente SSH embutido.
---

Ligue um túnel SSH no formulário da conexão para alcançar um banco que só um bastion enxerga. Esta página cobre o suporte ao `~/.ssh/config`, a autenticação, as chaves de host, os segredos e o que não é suportado.

![Abrindo um túnel SSH por um bastion](../../media/ssh-tunnel.gif)

Ligue **Túnel SSH** no formulário da conexão (PostgreSQL, MySQL, MariaDB e MongoDB; SQLite
é um arquivo local) para alcançar um banco que só um bastion enxerga. O databasetui abre a conexão
SSH sozinho, em segundo plano (não precisa do binário `ssh`, exceto para um
`ProxyCommand`), e o driver do banco fala com um socket Unix privado que o túnel encaminha
para o host e a porta do banco do formulário. No MongoDB é uma porta do `127.0.0.1` no lugar
do socket, com usuário e senha aleatórios só dela. O túnel é compartilhado por todas as abas e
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

## Precedência

Precedência, como em `ssh -l usuario -p porta -i chave alias`: um campo preenchido no
formulário, depois o `~/.ssh/config`, depois o `/etc/ssh/ssh_config`, depois os padrões do
OpenSSH (porta 22, o seu usuário local, `~/.ssh/id_{rsa,ecdsa,ecdsa_sk,ed25519,ed25519_sk}`).
Uma chave dada no formulário é tentada antes das linhas `IdentityFile`. O formulário mostra,
enquanto você digita, o que o `~/.ssh/config` dá para cada campo vazio e os saltos. O config
é relido a cada túnel novo, então editá-lo não pede reinício.

## LocalForward

Se o alias tem um `LocalForward 33306 db.interno:3306`, o formulário
oferece o destino como Host e Porta do banco (uma vez, até você mudá-los), porque esse é o
endereço que o bastion enxerga. O encaminhamento em si nunca é aberto.

## O que é lido do `~/.ssh/config`

Padrões de `Host` (`*`, `?`, `!`), `Match` com `all`,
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

## Autenticação

Os métodos são tentados na ordem do OpenSSH, respeitando
`PreferredAuthentications`: o seu **ssh-agent** (`SSH_AUTH_SOCK`, ou `IdentityAgent`),
depois **arquivos de chave** (ed25519, ECDSA e RSA; formatos OpenSSH e PKCS#8; com
certificados), depois **senha**, depois **keyboard-interactive**. Uma chave com passphrase
que não está no agent pede a passphrase num diálogo; uma senha, uma passphrase ou uma
pergunta keyboard-interactive (um código de uso único, por exemplo) é pedida do mesmo jeito,
com o texto do próprio servidor, e uma resposta errada pergunta de novo (`A resposta
anterior foi recusada`). Vários fatores em sequência (chave e depois um código) funcionam.

## Chaves de host

O databasetui lê os mesmos arquivos `known_hosts` do OpenSSH
(`UserKnownHostsFile` e `GlobalKnownHostsFile`; nomes com hash e `@revoked` são entendidos;
linhas `@cert-authority` não). Um host desconhecido abre um diálogo com o host, o algoritmo,
o fingerprint e o arquivo onde a chave seria gravada: `y` confia na chave e a grava no
primeiro `UserKnownHostsFile`, `n` ou `Esc` recusa; `Enter` não faz nada, de propósito. Com
`StrictHostKeyChecking yes` um host desconhecido é erro, e com `accept-new` ou `no` ele é
gravado sem perguntar. **Uma chave de host que mudou é sempre erro** (com o aviso no estilo
do OpenSSH e o arquivo e a linha a corrigir), em qualquer modo e sem pergunta. Se a chave não
puder ser gravada, ela vale só para esta execução, e a mensagem diz por quê.

## Segredos

Como as senhas do banco, senhas SSH e passphrases de chave seguem a opção
**Segredos SSH**: `keyring` guarda o que você digitou depois que funcionou (no keyring do
sistema, sob o serviço `databasetui`, só para o último salto da cadeia), `ask` mantém na
memória até você sair e `none` nunca guarda. Respostas keyboard-interactive (códigos de uso
único) nunca são guardadas. Nada é gravado no `connections.toml`.

## Testar conexão

Testar conexão (`Ctrl+T`) abre um túnel separado, confere que o bastion consegue abrir o
host e a porta do banco, conecta ao banco e mostra
`SSH ok: <host> (<algoritmo>) · <produto> <versão>`, então uma falha diz em que etapa
ocorreu. Se o túnel cair com a conexão aberta, a aba diz `Túnel SSH caiu` e a próxima
execução o reconecta.

## Não suportado

Windows; Kerberos/GSSAPI; `@cert-authority` no `known_hosts`; chaves FIDO
(`sk-*`) fora do agent e chaves DSA; reaproveitar o `ControlMaster` do OpenSSH; agent
forwarding, `RemoteForward`, `DynamicForward`; `Match exec`, `localnetwork` e `tagged`, e a
canonização de nomes de host; colar um comando `ssh …` ou uma URL `ssh://`.
