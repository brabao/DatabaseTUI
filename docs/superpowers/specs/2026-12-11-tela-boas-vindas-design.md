# Tela de boas-vindas (primeiro acesso) — design

Status: aprovado pelo usuário em 2026-12-11 (conversa); o resto ficou a cargo do Claude
("daqui para frente é com você").

## Intenção

A primeira impressão do databasetui é visual. Hoje, sem `config.toml`, o app abre com os
padrões (`icons = "emoji"`, tema escuro, teclado normal), mesmo quando o terminal do usuário
tem uma Nerd Font, que fica bem mais bonita. Um programa no terminal não consegue perguntar
ao terminal qual fonte ele usa, e ter a fonte instalada no sistema não garante que o terminal
a use (e via SSH as fontes que importam nem estão na máquina). Por isso quem decide é o
próprio usuário, vendo os ícones desenhados.

## Decisões do usuário

- A tela aparece **somente** quando o `config.toml` não existe.
- Ela dá as boas-vindas e pede quatro escolhas: **idioma** (English/Português), **tema**
  (escuro/claro), **teclado** (normal/Vim) e **ícones** (Nerd Font/Emoji/Nenhum), com os três
  estilos de ícone desenhados lado a lado. Sem Nerd Font, essa opção aparece com quadradinhos
  e o usuário simplesmente não a escolhe.
- **Não há Esc**: a única saída é confirmar. Ao confirmar, o `config.toml` é criado com as
  escolhas.
- Se o arquivo existe e falta alguma chave, vale o padrão daquela chave (comportamento atual).
- Abordagem A: tela própria **antes** de o app ser montado; ao confirmar, grava o arquivo,
  relê as configurações e monta o app pelo caminho de sempre.

## Abordagens consideradas

- **A. Tela própria antes do app (escolhida).** Idioma, ícones, teclado e tema entram pelo
  caminho de inicialização já testado; nada precisa mudar com o app rodando. Custo: um laço
  próprio, pequeno, de desenho, teclado e clique.
- **B. Modal dentro do app.** Reaproveita a infraestrutura de modais, mas exigiria trocar
  idioma, ícones, modo Vim e tema com o app rodando (hoje lidos uma vez só).
- **C. Gravar e reiniciar o processo.** Mais frágil, sem ganho sobre A.

## Design

- `src/config/first_run.rs`: quando a tela é necessária (`config.toml` ausente), as escolhas
  iniciais a partir do ambiente (função pura) e a gravação do arquivo.
- `src/ui/welcome.rs`: estado, desenho e tratamento de teclas/cliques da tela (sem E/S).
- `src/main.rs`: se a tela for necessária, prepara o terminal, roda o laço da tela, grava,
  relê as configurações e segue para o app no mesmo terminal.

### Escolhas iniciais (calls do Claude)

- Idioma: do ambiente (`LC_ALL`/`LANG`), como hoje.
- Tema: escuro; claro quando `COLORFGBG` indica fundo claro (último campo 7 ou 15).
- Teclado: normal.
- Ícones: Nerd Font quando o terminal já traz os símbolos Nerd Font embutidos (WezTerm,
  Kitty, Ghostty — `TERM_PROGRAM`, `KITTY_WINDOW_ID`, `TERM=xterm-kitty`/`xterm-ghostty`);
  Emoji nos demais.

### Tela

- Cabe em 80×24; abaixo disso mostra o aviso de terminal pequeno, como o app.
- Prévia ao vivo: o texto da tela muda de idioma e a tela muda de cores ao trocar a opção.
- Cada estilo de ícone mostra uma conexão PostgreSQL, um banco, um schema e uma fileira de
  botões, com os glifos reais de `ui::icons::glyph`.
- Teclas: `↑`/`↓` (e `Tab`/`Shift+Tab`, `k`/`j`) movem entre os grupos e o botão;
  `←`/`→` (e `h`/`l`) trocam a escolha do grupo; `Enter` avança para o próximo grupo e, no
  botão, confirma. Clique numa opção a escolhe; clique no botão confirma.
- `Ctrl+C`/`Ctrl+Q` encerram o programa sem gravar nada (como fechar o terminal); a tela volta
  no próximo início. Não aparece na dica. `Esc` não faz nada.

### O arquivo gravado

Só as chaves escolhidas, com um comentário no idioma escolhido apontando para a referência
do site:

```toml
# Configurações do databasetui, criadas na primeira execução.
# Todas as opções: https://brabao.github.io/DatabaseTUI/pt-br/reference/config/
language = "pt-BR"
keymap = "vim"
icons = "nerd"

[theme]
name = "light"
```

- Criado com `create_new`: nunca sobrescreve um arquivo que apareceu nesse meio-tempo (outra
  instância); nesse caso o app lê o arquivo que existe.
- Se a gravação falhar, o app abre com as escolhas em memória e mostra um aviso na barra de
  status; a tela volta no próximo início.

### Fora do escopo

- Modo CLI, servidor MCP, `update`, `--help`, `--version`: nunca mostram a tela.
- Não há detecção de fonte instalada no sistema nem consulta ao terminal.

## Documentação

- `reference/config.md` (en/pt-BR): o arquivo deixa de ser "apenas lido, nunca escrito".
- `getting-started/first-steps.md` e `customization/icons.md` (en/pt-BR): a tela de
  boas-vindas.
- `CHANGELOG.md` e uma versão nova (0.12.0).
