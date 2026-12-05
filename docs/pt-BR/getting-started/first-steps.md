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
docker compose up -d --wait pg18   # também: pg13, mysql80, mysql84, mariadb106, mariadb114
```

Veja [Conexões](../guides/connections.md) para o formulário de conexão e o guia do
[Editor](../guides/editor.md) para trabalhar com arquivos SQL.
