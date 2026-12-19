# Console novo a partir do painel Databases — design curto

Data: 2026-12-17. Status: aprovado pelo usuário ("Pode fazer").

## Intenção

Hoje um console novo (`Ctrl+T`) nasce sem conexão e pede o seletor (`F6`: conexão, depois
banco). O usuário quer, como no DataGrip, navegar até a conexão (ou o banco) no painel
Databases e abrir dali um console já ligado a ela, para começar a escrever a query.

## Objetivos

- No painel Databases, `n` abre um console novo (`console-N`) ligado à linha selecionada e
  leva o foco ao editor.
- Linha de conexão: o banco que o seletor sugeriria (o banco configurado na conexão, senão o
  padrão do motor). Linha de banco, schema, tabela, coluna etc.: o banco daquela linha.
- Linha de grupo ou árvore vazia: nada acontece.
- A conexão abre só na primeira execução, como depois do `F6`.
- A aba em que se estava não muda (transação aberta nela continua intocada).
- Botão `+`-console no topo do painel Databases (com tooltip), entrada na paleta e na ajuda,
  tecla remapeável em `[keys.databases]` como `new_console`.

## Não-objetivos

- Pré-preencher `SELECT * FROM tabela` com uma tabela selecionada (ideia para depois).
- Escolher o schema (`search_path`) da aba: a aba conhece só conexão e banco.

## Abordagens

1. **Ação própria do painel (`DbNewConsole`) que abre o console e chama o mesmo caminho do
   `F6` (`use_connection`) na aba nova.** Escolhida: reaproveita a regra de banco padrão,
   o tratamento por motor (SQLite sem banco) e o carregamento de completion.
2. Abrir o console e o seletor `F6` já posicionado na conexão. Descartada: mantém um passo
   a mais, que é justamente o que incomoda.
3. Duplo clique na conexão abrir o console. Descartada como única via: `Enter`/clique já
   expandem a árvore; pode ser somado depois.

## Decisões de construção (do Claude)

- Banco de uma linha de conexão: o mesmo cálculo de `preferred_database` sem lista
  (banco configurado, senão `default_database`); para SQLite, `None`.
- O botão tem ícone próprio (`Icon::ConsoleHere`: `❯`, Nerd md-console), para não ficar
  igual ao `+` de nova conexão ao lado; fica habilitado quando a seleção tem conexão e é o
  primeiro a sair, depois do filtro, quando a borda é estreita.
- Nome na configuração: `new_console` em `[keys.databases]`.
