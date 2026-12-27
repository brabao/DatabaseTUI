---
title: Primeiros passos
description: Abra o databasetui, experimente um banco SQLite de demonstração, rode a primeira consulta e suba um banco de rede com Docker.
---

Esta página leva você do binário instalado até a sua primeira consulta.

## Rodar

```sh
databasetui
# de um clone: cargo run --release
# ou: cargo build --release && ./target/release/databasetui
```

`databasetui --version` e `databasetui --help` (uso e as pastas que ele usa) são as
únicas opções.

## A tela de boas-vindas

Na primeira vez que o databasetui abre, antes de existir o `config.toml`, ele mostra uma tela de
boas-vindas com quatro escolhas:

- **Idioma:** English ou Português (começa no idioma do seu sistema).
- **Tema:** escuro ou claro; escolha o que combina com o fundo do seu terminal.
- **Teclado:** teclas normais ou [modo Vim](../guides/vim-mode.md).
- **Ícones:** Nerd Font, Emoji ou Nenhum, cada um desenhado com os ícones reais, para você
  escolher o que aparece certo no seu terminal. Quadrados na coluna Nerd Font significam que o
  terminal não tem uma [Nerd Font](../customization/icons.md); no WezTerm, no kitty e no
  Ghostty, que já trazem os símbolos da Nerd Font, essa opção já vem marcada.

`↑`/`↓` mudam de linha, `←`/`→` escolhem, `Enter` vai para a próxima linha e, em **Começar**,
confirma; o clique também funciona. Não dá para pular: Começar cria o `config.toml` com as suas
escolhas e abre o app. Para mudá-las depois, edite o arquivo (veja a
[referência de configuração](../reference/config.md)), ou apague-o para ver a tela de
boas-vindas de novo. `Ctrl+C` sai sem gravar nada.

## Experimentar com dados de exemplo

Para experimentar com dados de exemplo, crie um banco SQLite de demonstração (50 clientes,
1200 pedidos) e adicione-o no painel Bancos com `a` (o caminho pode começar com `~`;
caminhos relativos são resolvidos a partir do diretório atual):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # usa o sqlite3, ou `cargo run --example demo_db` se não houver
```

## Sua primeira consulta

Pressione `F6` para escolher essa conexão na aba atual, digite
`select * from orders;` e pressione `F5`. As linhas aparecem no painel Resultado; veja
[Resultados](../guides/results.md) para o que dá para fazer com elas e
[Atalhos](../reference/shortcuts.md) para todas as teclas.

## Experimentar um banco de rede

Para experimentar um banco de rede, suba um dos servidores do `compose.yaml` (Docker com o
plugin Compose) e adicione uma conexão `postgres` para o host `127.0.0.1`, porta `54318`,
usuário e database `dbtui`, com a senha escrita no `compose.yaml`:

```sh
docker compose up -d --wait pg18   # também: pg13, mysql80, mysql84, mariadb106, mariadb114, mongo60, mongo80, mongo80-rs
```

Para o MongoDB, suba o `mongo80-rs` (ele tem transações) e adicione uma conexão `mongodb`
para a porta `27081`, sem usuário e sem senha; veja o guia do [MongoDB](../guides/mongodb.md).

Veja [Conexões](../guides/connections.md) para o formulário de conexão e o guia do
[Editor](../guides/editor.md) para trabalhar com arquivos SQL.
