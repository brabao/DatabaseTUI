---
title: Instalação
description: Instale o databasetui com o instalador de uma linha, verifique um release, compile do código-fonte, use no Android com Termux ou desinstale.
---

Esta página cobre todas as formas de colocar o `databasetui` numa máquina: o instalador, as
atualizações, conferir de onde veio um release, compilar do código-fonte, Android (Termux) e desinstalar.

## Instalar

Há binários prontos para Linux (x86_64 e aarch64, estáticos, para qualquer distribuição) e
macOS (Apple silicon e Intel) na [página de releases](https://github.com/brabao/DatabaseTUI/releases).
O instalador escolhe o da sua máquina, confere o SHA-256 e copia o `databasetui` para
`~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
# um release específico, outra pasta:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.11.0 --to ~/bin
```

- `--to PASTA` (ou `DATABASETUI_INSTALL_DIR=PASTA`) instala em outro lugar; a pasta é
  criada se faltar. `--version vX.Y.Z` escolhe o release; `--help` mostra tudo.
- Ele precisa do `curl` e só baixa por HTTPS (um redirecionamento para HTTP simples é
  recusado), nunca usa `sudo` e não escreve nada fora dessa pasta. Se a pasta não estiver
  no `PATH`, ele mostra a linha para adicionar.
- Para ler o script antes: baixe o `install.sh`, leia e rode `sh install.sh`.

## Atualizações

A TUI se mantém atualizada sozinha. Alguns segundos depois de abrir, e a cada seis horas
enquanto fica aberta, ela pergunta ao GitHub qual é o último release (no máximo uma vez por
hora, somando todas as cópias que você abre). Quando há um mais novo, ela baixa em segundo
plano, confere como o instalador faz (SHA-256 contra o `SHA256SUMS` do release, só os
arquivos esperados no pacote, e o binário novo precisa rodar e informar a versão nova) e o
coloca no lugar do binário em uso, na mesma pasta. A barra de status então diz
`databasetui X.Y.Z instalado — reinicie para usar a nova versão`, e `↑ X.Y.Z · reinicie`
fica no lado direito: a cópia aberta continua funcionando, e a próxima abertura já é a versão
nova. Uma verificação ou download que falha não mostra nada; a próxima verificação tenta de
novo.

Para atualizar na hora, ou de um script:

```sh
databasetui update          # instala o último release por cima desta cópia
databasetui update --check  # só diz se há um mais novo
```

- `updates = "notify"` no [config.toml](../reference/config.md) só avisa que há versão
  nova; `updates = "off"` nunca verifica. O `databasetui update` funciona nos dois casos.
- Uma cópia instalada com `cargo install` nunca é substituída (quem cuida dela é o cargo): a barra
  de status mostra a linha do `cargo install` para rodar.
- Se a pasta do binário não permite escrita (por exemplo `/usr/local/bin` instalado pelo
  root), nada é baixado: a barra de status avisa, e o `databasetui update` rodado pelo dono
  da pasta instala o release novo.
- Os comandos da CLI e o servidor MCP nunca verificam, então a saída deles continua a mesma
  para scripts e agentes.

## Verificar um release

O checksum pega um download corrompido; ele não prova de onde o arquivo veio. Cada arquivo
tem um atestado de procedência assinado que o liga ao workflow de release deste
repositório e à tag do release. Para conferir, baixe o arquivo e verifique com o
[GitHub CLI](https://cli.github.com), indicando o release (aqui `v0.11.0`):

```sh
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \
  --source-ref refs/tags/v0.11.0 \
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml
```

Os arquivos se chamam `databasetui-<alvo>.tar.gz`, com `<alvo>` entre
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` e
`x86_64-apple-darwin`; cada um traz o binário, as licenças, o README e o changelog. Veja o
[SECURITY.md](../../../SECURITY.md#verifying-a-release-binary) (em inglês) para conferir um
binário à mão.

## Do código-fonte

Do código-fonte, com Rust 1.94 ou mais novo (o binário vai para `~/.cargo/bin`):

```sh
cargo install --locked --git https://github.com/brabao/DatabaseTUI
```

## Android (Termux)

O databasetui roda no [Termux](https://termux.dev), no Android; foi instalado e usado num
Galaxy Tab S7. Instale o `curl` e rode o mesmo instalador de uma linha; ele escolhe a build
`aarch64-unknown-linux-musl`:

```sh
pkg install curl
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
```

O binário vai para `~/.local/bin`. Se `databasetui --version` disser que o comando não existe,
essa pasta não está no `PATH`: acrescente-a ao `~/.bashrc` e recarregue o arquivo:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
databasetui --version
```

Algumas coisas se comportam de forma diferente sem um desktop por perto:

- **Teclas.** O editor e os painéis usam `F1` a `F12` e combinações com `Ctrl` (veja os
  [atalhos](../reference/shortcuts.md)). Um teclado físico ou a barra de teclas extras do
  Termux dá acesso a elas.
- **Senhas.** Sem um keyring utilizável, o databasetui avisa uma vez por execução e guarda
  as senhas só na memória: elas são pedidas de novo na próxima vez que você o abrir. Veja
  [Conexões](../guides/connections.md#senhas).
- **Área de transferência.** Com `clipboard = "auto"`, uma cópia sempre preenche o clipboard
  interno do databasetui e envia uma sequência OSC 52 ao terminal; ela só preenche também o
  clipboard do sistema quando há um clipboard de desktop local. Veja a
  [referência de configuração](../reference/config.md).

## Desinstalar

Para desinstalar, apague o binário (`rm ~/.local/bin/databasetui`, ou
`cargo uninstall databasetui`). Suas configurações, conexões e arquivos SQL ficam nas
pastas que o `databasetui --help` lista (veja [Arquivos e dados](../reference/files-and-data.md));
apague-as também para remover tudo.

Em seguida: [Primeiros passos](first-steps.md).
