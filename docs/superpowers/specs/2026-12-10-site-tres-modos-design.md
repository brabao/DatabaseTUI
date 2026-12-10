# Site: TUI, CLI e MCP na página inicial — design

Data: 2026-12-10
Status: implementado (aprovado: "pode seguir, faz tudo e me entrega pronto")

## 1. Intenção

O `databasetui` deixou de ser só uma IDE SQL no terminal: a 0.7.0 trouxe a linha de comando
(`databasetui query`, `tables`, `describe`…) e a 0.8.0 o servidor MCP (`databasetui mcp`). A
documentação já cobre os dois, mas a página inicial do site (`site/`, Astro) não fala de
nenhum: abre com "Uma IDE SQL completa no seu terminal." e segue com 21 seções, todas da TUI.

O usuário quer que o site mostre que o mesmo programa se usa de três jeitos — TUI, CLI e MCP —
e que explore bastante a CLI e o MCP, sem perder a frase atual, de que ele gosta ("chama
atenção").

## 2. Decidido com o usuário

- **Opção 1, reposicionar:** a abertura apresenta os três modos, com um seletor TUI | CLI |
  MCP que troca a demo da moldura (mockup aprovado).
- **A frase é redigitada a cada modo**, como num terminal (protótipo em vídeo aprovado:
  "ficou perfeito"). A frase atual abre a página; depois ela é apagada e redigitada para a CLI
  e para o MCP, e volta:

  | Modo | Frase (parte em destaque) | Linha de baixo |
  |---|---|---|
  | TUI | Uma **IDE SQL** completa no seu terminal. | a atual: "PostgreSQL, MySQL, MariaDB e SQLite — com agente de IA, autocomplete, planos EXPLAIN, túneis SSH e modo vim." |
  | CLI | Uma **CLI** pronta para os seus scripts. | "connections, tables, describe e query — só leitura por padrão, com saída em JSON, Markdown ou CSV para o shell, o CI e os agentes." |
  | MCP | Um **servidor MCP** para a sua IA. | "Claude, Codex, ChatGPT e Grok consultam as suas conexões salvas — escrita só se você permitir, aprovada uma a uma." |

  Em inglês (decisão minha, no mesmo molde): "A complete **SQL IDE** for your terminal." (a
  atual) / "A **CLI** ready for your scripts." / "An **MCP server** for your AI.", com as
  linhas de baixo traduzidas.
- **Comportamento aprovado:** frase, botão e demo trocam juntos; cada modo fica uns 5 s, com
  uma barrinha no botão marcando o tempo; um clique num modo para a rotação; com animações
  desligadas no sistema a frase da IDE fica parada e os botões funcionam; buscadores e
  leitores de tela leem sempre a frase da IDE.
- **Resto da página (proposto e não contestado):** logo depois da abertura, um capítulo da
  CLI e um do MCP; depois as seções da TUI, agrupadas sob um título; plataformas e instalação
  no fim.

## 3. Objetivos, não objetivos, antiobjetivos

Objetivos:
- Quem chega entende em segundos que são três modos num só binário.
- A CLI e o MCP têm o mesmo peso visual das seções da TUI: demo gravada, textos, pontos e
  link para o guia.
- Tudo o que o site afirma vem da documentação (`docs/en`, `docs/pt-BR`), como hoje.

Não objetivos:
- Mudar a documentação (o usuário a considera perfeita), o README ou o produto.
- Páginas novas fora da inicial (`/cli`, `/mcp`): os guias já existem.

Antiobjetivos (seria um fracasso mesmo funcionando):
- A identidade de "IDE no terminal" sumir: a frase atual continua sendo a primeira e a que
  os buscadores leem.
- Movimento que atrapalha: texto pulando de altura, página que mexe enquanto a pessoa lê a
  demo, animação ignorando `prefers-reduced-motion`.
- Imitar a interface de um produto de terceiros (por exemplo, a do Claude Code) na demo do
  MCP: o cliente mostrado é genérico.

## 4. Restrições

- Astro + Starlight, como hoje; sem dependências novas no site.
- As verificações existentes continuam valendo e são estendidas, não afrouxadas:
  `scripts/check-features.mjs` (antes do build), `npm test`, `npm run check`
  (`check-links.mjs`, `check-landing.mjs`: nada mais largo que 390 px, vídeos com poster,
  WebM e MP4, demos que tocam sozinhas e pausam, `prefers-reduced-motion`, ordem das seções,
  nenhuma frase do outro idioma).
- Demos gravadas com VHS por `scripts/demos.sh` (e pelo workflow **Demos**), no mesmo padrão
  das 22 atuais: `demos/<nome>.tape` gera `docs/media/<nome>.gif`/`.png` e
  `site/public/media/<nome>.webm`/`.mp4`.
- Funciona sem JavaScript: a página continua legível e navegável.

## 5. Abordagens consideradas

1. **Reposicionar a abertura com seletor de modos** — escolhida pelo usuário: deixa claro de
   cara que são três produtos em um.
2. Manter a abertura e acrescentar um capítulo "Para scripts e agentes" logo depois: menos
   mudança, mas a CLI e o MCP só aparecem depois da rolagem.
3. Páginas próprias `/cli` e `/mcp` com uma faixa na inicial: mais espaço, mas tira o
   destaque da página que as pessoas veem.

Para a frase, a variação escolhida foi a do usuário: a frase atual redigitada por modo, em
vez de uma frase nova única ("Seu banco no terminal, no script e na sua IA."), que ele achou
menos forte que a atual.

## 6. Abertura (Hero)

### 6.1 Marcação

- `<h1>` contém a frase da TUI completa (como hoje: `strings[locale].tagline`, conferida
  contra `landing[locale].title`). O texto animado é um elemento à parte com
  `aria-hidden="true"`; o `<h1>` animado fica visualmente escondido só quando o JavaScript da
  rotação está ativo. Assim o HTML, os buscadores e os leitores de tela têm sempre a frase da
  IDE.
- A linha de baixo (`.sub`) começa com a da TUI.
- **Seletor de modos**: três botões logo abaixo de "Ler a documentação"/"GitHub", cada um com
  o nome (TUI, CLI, MCP) e uma descrição curta ("IDE SQL no terminal", "scripts e agentes no
  shell", "Claude, Codex, ChatGPT, Grok"). Sem JavaScript, são links para os capítulos
  (`#tui`, `#cli`, `#mcp`); com JavaScript, viram abas (`role="tab"`, `aria-selected`,
  setas do teclado) que trocam a moldura.
- **Moldura**: um painel por modo (`role="tabpanel"`), cada um com a sua `DemoVideo`: TUI =
  `overview` (a de hoje), CLI = `cli` (nova), MCP = `mcp` (nova). Só o painel ativo aparece
  e toca; os outros ficam pausados e com `preload="none"`. Sem JavaScript, só o da TUI
  aparece.

### 6.2 Rotação

- Ordem TUI → CLI → MCP → TUI…, começando pela TUI já escrita.
- Cada modo fica **5 s** depois de escrito (o protótipo usou 4,5 s; decisão minha: 5 s, para a
  demo mostrar um pouco mais). Apagar: ~18 ms por caractere; digitar: ~48 ms por caractere,
  como no protótipo. A linha de baixo some ao apagar e aparece com a frase nova
  (transição de opacidade de ~0,35 s).
- A barrinha do botão ativo enche durante os 5 s.
- **Para de vez** quando a pessoa clica ou usa o teclado num modo (o modo escolhido fica, já
  escrito, sem redigitar).
- **Pausa** enquanto a aba do navegador está escondida (`visibilitychange`) e enquanto a
  abertura está fora da tela (IntersectionObserver); retoma de onde parou.
- **Altura fixa** da frase e da linha de baixo (a maior das três em cada largura de tela),
  para nada abaixo pular.
- `prefers-reduced-motion: reduce`: sem rotação nem digitação; a frase da TUI fica; os botões
  trocam frase, linha e moldura na hora, sem animação.
- Os textos dos três modos vêm de `src/i18n/landing.ts` (`modes`), nos dois idiomas, e o
  script os lê de um `data-` no HTML (nada de texto duplicado no JavaScript).

### 6.3 O resto da abertura

Selo, logo, comando de instalação e botões não mudam. A `<meta name="description">` da
página inicial passa a citar os três modos (decisão minha): "A complete SQL IDE for your
terminal, a CLI for your scripts and an MCP server for your AI — PostgreSQL, MySQL, MariaDB
and SQLite." / "Uma IDE SQL completa no seu terminal, uma CLI para os seus scripts e um
servidor MCP para a sua IA — PostgreSQL, MySQL, MariaDB e SQLite."

## 7. Capítulos

A página passa a ter três capítulos, nesta ordem: **CLI**, **MCP**, **TUI**. Cada um abre
com um cabeçalho (âncora `#cli`, `#mcp`, `#tui`): rótulo no estilo dos atuais (`-- cli`), um
título, uma frase e o link para o guia. As seções de cada capítulo usam o `FeatureSection`
de hoje, numeradas dentro do capítulo (`-- 1 / 3`).

Em `src/data/features.ts`, cada entrada ganha `mode: 'tui' | 'cli' | 'mcp'`; os cabeçalhos
dos capítulos ficam em `src/i18n/landing.ts` (`chapters`). A ordem das seções dentro de um
capítulo é a ordem da lista.

### 7.1 Capítulo CLI (3 seções, com trechos de terminal, sem vídeo)

O vídeo da CLI está na abertura; as seções usam o quadro de trecho (`snippet`) que já existe,
para não repetir vídeos (decisão minha). Textos a partir de `docs/*/guides/cli.md`:

1. **Comandos para explorar e consultar** — `connections`, `schemas`, `tables`, `describe`
   e `query` sobre as conexões salvas na TUI, ou uma `--url`. Trecho: `databasetui describe
   -c sales public.orders` e um `query` com `--limit`.
2. **Só leitura por padrão** — `--write`, `--write --allow-production`, destrutivas sempre
   recusadas em produção, uma instrução por chamada, cada chamada na sua transação, erros em
   JSON e códigos de saída (0, 1, 2, 3, 4, 130). Trecho: a recusa de um `delete` em JSON.
3. **Em scripts, no CI e nos agentes** — oito formatos (`table`, `json`, `jsonl`, `csv`,
   `tsv`, `markdown`, `sql`, `html`), JSON automático quando um pipe ou agente lê, senha por
   `DATABASETUI_PASSWORD_<NOME>` ou `--password-stdin`, execuções no Output marcadas `[CLI]`.
   Trecho: o exemplo de GitHub Actions do guia.

### 7.2 Capítulo MCP (3 seções, com trechos)

A partir de `docs/*/guides/mcp.md`:

1. **Registre uma vez no seu app** — Claude Code, Claude Desktop, Codex e o app do ChatGPT,
   Grok CLI e outros clientes MCP; roda local, pela entrada e saída padrão. Trecho: os
   comandos `claude mcp add`, `codex mcp add`, `grok mcp add`.
2. **Permissões que o agente não amplia** — a tabela de permissões em pontos; `execute` é uma
   ferramenta separada que o app pede para aprovar; `--connections`, `--max-rows`,
   `--timeout`. Trecho: a lista das seis ferramentas.
3. **Senhas e sessões** — keyring ou `env` do cliente, nunca na conversa; conexões e túneis
   SSH abertos entre chamadas; Output com `[MCP]`; dica do usuário só com `SELECT`. Trecho:
   o `mcpServers` em JSON com `env`.

### 7.3 Capítulo TUI

As 21 seções de hoje, na mesma ordem, sob o cabeçalho da TUI (título: "A IDE SQL no seu
terminal" / "The SQL IDE in your terminal": na implementação, preferi não repetir palavra por
palavra o `<h1>`, que está uma tela acima).

### 7.4 Números

A faixa "Em números" ganha `3 — modos: TUI, CLI e MCP` e `6 — ferramentas no servidor MCP`
(decisão minha; os números são conferidos contra a documentação). Na implementação, eles
entram no lugar de "13 snippets" e "21 cores de tema", para a faixa continuar com seis itens
(a grade é de 6, 3 ou 2 colunas).

## 8. Demos novas

Gravadas por `scripts/demos.sh` no ambiente de demo de sempre (`/tmp/demo`, com o banco
SQLite `shop.db` e as conexões de `demos/home/`), em inglês, como as gravações atuais (as
mesmas mídias servem às duas línguas do site).

- **`demos/cli.tape`** — num shell, digita e roda de verdade: `databasetui connections`, um
  `databasetui query -c <conexão> "…" --format markdown` com um resumo da loja, e um
  `delete` que é recusado com o erro em JSON e o código de saída 3. Poster: o momento da
  tabela em Markdown.
- **`demos/mcp.tape`** + **`demos/mcp_agent.py`** — um cliente MCP de demonstração, genérico
  (título "agent", sem marca de terceiros), que mostra uma conversa roteirizada e chama o
  **`databasetui mcp` de verdade** pela entrada e saída padrão: `list_tables`, `query` e, num
  servidor iniciado com `--write`, um `execute` que o cliente mostra pedindo aprovação ("Allow
  execute? [y/N]"), que a tape responde. Como no `ai_replay.py`, só as falas do usuário e do
  agente são roteirizadas; os números das respostas vêm dos resultados reais (o roteiro tem
  marcadores preenchidos a partir do JSON devolvido), e o script falha se o resultado não
  bater com o roteiro. Testes do script com `python3 -m unittest`, como os do `ai_replay`.
  Poster: o pedido de aprovação do `execute`.

As mídias geradas (`docs/media/{cli,mcp}.{gif,png}`, `site/public/media/{cli,mcp}.{webm,mp4}`)
são commitadas, como as demais. `demos/README.md` ganha as duas.

## 9. Verificações

- `check-features.mjs`: `mode` obrigatório e válido; todo capítulo tem ao menos uma seção.
- `check-landing.mjs`, estendido:
  - a ordem é abertura → capítulo CLI → MCP → TUI, cada capítulo com as suas seções na ordem
    da lista;
  - a abertura tem três abas e três painéis, cada vídeo com poster, WebM e MP4;
  - com JavaScript, em ~6 s a frase visível muda de TUI para CLI e a aba ativa também; um
    clique em MCP para a rotação (depois de mais ~6 s continua MCP);
  - com `prefers-reduced-motion: reduce`, a frase não muda sozinha e o clique troca na hora;
  - o `<h1>` tem sempre a frase da TUI;
  - a 390 px nada fica mais largo que a tela (os três botões quebram em linhas ou encolhem);
  - nenhuma frase do outro idioma (já coberto, passa a incluir `modes` e `chapters`).
- `npm run build`, `npm test`, `npm run check`; os testes Rust de documentação
  (`docs_links`, etc.) continuam passando.

## 10. Entrega

Como nas entregas anteriores: branch, PR com CI verde, merge por rebase. Não precisa de nova
versão do programa (só o site muda); o workflow **Site** publica ao entrar na `main`.
Decisão minha: sem release novo; o CHANGELOG ganha uma linha em `[Unreleased]` só se algo
do produto mudar (não deve).

## 11. Deixado para quem implementa

- Detalhes visuais finos (espaçamentos, tamanho dos botões em cada largura), dentro do estilo
  do mockup aprovado.
- Nome e organização internos dos componentes (`ModeTabs.astro`, `Chapter.astro`, script da
  rotação).
- Textos finais das seções dos capítulos, desde que tirados dos guias.

## 12. Decisões minhas (para o usuário conferir)

1. Frases e linhas em inglês no mesmo molde das aprovadas em português.
2. 5 s por modo (protótipo: 4,5 s).
3. Ordem dos capítulos CLI → MCP → TUI.
4. Seções da CLI e do MCP com trechos de terminal; vídeo só na abertura.
5. Demo do MCP com cliente genérico próprio, chamando o servidor de verdade.
6. Meta description citando os três modos.
7. Dois números novos na faixa "Em números".
8. Sem versão nova do programa.
