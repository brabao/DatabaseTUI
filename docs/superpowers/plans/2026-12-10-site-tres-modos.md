# Site: TUI, CLI e MCP na página inicial — plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a página inicial do site apresenta os três modos (TUI, CLI, MCP): abertura com a
frase redigitada por modo e um seletor que troca a demo, e capítulos CLI → MCP → TUI.

**Architecture:** os textos ficam em `site/src/i18n/landing.ts` (modos, capítulos) e
`site/src/data/features.ts` (seções, agora com `mode`); `Landing.astro` agrupa as seções por
capítulo; a abertura ganha abas e painéis, e um script pequeno faz a rotação. Duas demos
novas (`cli`, `mcp`) gravadas com VHS; a do MCP usa um cliente de demonstração em Python que
fala com o `databasetui mcp` de verdade.

**Tech Stack:** Astro 7 + Starlight, TypeScript, Playwright (verificações), VHS, Python 3
(biblioteca padrão).

**Spec:** `docs/superpowers/specs/2026-12-10-site-tres-modos-design.md`

## Global Constraints

- Sem dependências novas no site; Python só com a biblioteca padrão.
- Tudo o que o site afirma vem de `docs/en` e `docs/pt-BR`.
- `<h1>` sempre com a frase da TUI (`strings[locale].tagline`).
- Frases (pt-br): "Uma **IDE SQL** completa no seu terminal." / "Uma **CLI** pronta para os
  seus scripts." / "Um **servidor MCP** para a sua IA."; (en): "A complete **SQL IDE** for
  your terminal." / "A **CLI** ready for your scripts." / "An **MCP server** for your AI.".
- Linhas de baixo: TUI = `strings[locale].subtagline`; CLI (pt) "connections, tables,
  describe e query — só leitura por padrão, com saída em JSON, Markdown ou CSV para o shell,
  o CI e os agentes." (en) "connections, tables, describe and query — read-only by default,
  with JSON, Markdown or CSV output for the shell, CI and agents."; MCP (pt) "Claude, Codex,
  ChatGPT e Grok consultam as suas conexões salvas — escrita só se você permitir, aprovada
  uma a uma." (en) "Claude, Codex, ChatGPT and Grok query your saved connections — writes
  only if you allow them, approved one by one."
- Rotação: 5000 ms por modo; apagar 18 ms/caractere; digitar 48 ms/caractere; transição da
  linha de baixo 350 ms.
- Ordem dos capítulos: CLI, MCP, TUI; âncoras `#cli`, `#mcp`, `#tui`.
- `prefers-reduced-motion: reduce`: nada se move sozinho.
- Nada mais largo que 390 px.
- O cliente da demo do MCP é genérico: título "agent", nenhuma marca ou símbolo de produto
  de terceiros.
- Demos em inglês, gravadas por `scripts/demos.sh`.

## Review Focus

1. **Celular (390 px):** as três abas e a frase mais longa cabem sem rolagem lateral, e a
   altura reservada não deixa nada pular durante a digitação (Task 4, teste a 390 px durante
   a rotação).
2. **Vídeos dos painéis escondidos:** não tocam nem baixam antes de serem mostrados (Task 4:
   no carregamento, os vídeos de CLI e MCP estão pausados e com `preload="none"`).
3. **Teclado:** setas trocam de aba, e trocar pelo teclado também para a rotação (Task 4).
4. **Sem JavaScript:** só o painel da TUI aparece e as abas são links para os capítulos
   (Task 4, contexto com `javaScriptEnabled: false`).
5. **Abertura fora da tela:** a rotação pausa e não muda a frase enquanto ninguém a vê
   (Task 4: rolar até o fim, esperar 7 s, voltar: frase ainda a da TUI).

---

### Task 1: Demos `cli` e `mcp`

**Files:**
- Create: `demos/mcp_agent.py`, `demos/mcp_agent_test.py`, `demos/mcp/orders.json`,
  `demos/cli.tape`, `demos/mcp.tape`
- Modify: `demos/README.md`, `scripts/demos.sh` (só se precisar pôr o cliente no PATH)
- Media (gerada e commitada): `docs/media/{cli,mcp}.{gif,png}`,
  `site/public/media/{cli,mcp}.{webm,mp4}`

**Interfaces:**
- Produces: as demos `cli` e `mcp` (os arquivos acima), usadas pelas Tasks 2 e 4.
- `demos/mcp_agent.py <scenario.json> -- <server command…>`: inicia o servidor, faz o
  `initialize` (revisão `2025-06-18`) e roda o roteiro; sai com 1 e uma mensagem em stderr se
  o roteiro não bater (resultado com `isError`, captura ausente, entrada digitada diferente
  da esperada).
- Roteiro: lista de passos, cada um um de:
  `{"user": "<texto que a tape digita>"}`,
  `{"call": "<tool>", "args": {…}, "capture": {"<nome>": "<caminho>"}, "approve": true?}`,
  `{"say": "<texto com {{nome}}>"}`.
  Um caminho é `chave.índice.…` dentro do `structuredContent` (ex.: `rows.0.0`).
- Funções testáveis: `pick(value, path: str)`, `fill(text: str, captures: dict) -> str`
  (`{{nome}}` sem captura → `KeyError`), `summary(tool: str, result: dict) -> str` (a linha
  "└ …": `N rows`, `N row(s) affected`, nomes de tabelas).

- [ ] **Step 1: Testes do cliente** — `demos/mcp_agent_test.py` (unittest):
  `test_pick_walks_keys_and_indexes` (`pick({"rows": [[1, "a"]]}, "rows.0.1") == "a"`),
  `test_fill_replaces_captures` e `test_fill_without_capture_fails` (`KeyError`),
  `test_summary_of_query_counts_rows` (`summary("query", {"rows": [[1], [2]]}) == "2 rows"`),
  `test_summary_of_execute_counts_affected`
  (`summary("execute", {"rows_affected": 1}) == "1 row affected"`),
  `test_runs_scenario_against_the_server`: com o binário de `target/debug/databasetui` (pula
  se não existe), um `DATABASETUI_HOME` temporário com uma conexão SQLite e o roteiro de
  `demos/mcp/orders.json`, a entrada simulada responde as perguntas e "y"; a saída contém o
  nome do cliente que mais gastou, lido do banco de teste.
- [ ] **Step 2:** `python3 -m unittest discover -s demos -p '*_test.py'` → FAIL (módulo não
  existe).
- [ ] **Step 3:** escrever `demos/mcp_agent.py` (JSON-RPC por linhas, biblioteca padrão; cores
  ANSI do tema das demos; o pedido de aprovação "Allow execute? [y/N]" lê uma linha da
  entrada) e o roteiro `demos/mcp/orders.json` sobre `shop.db` de `scripts/demo-db.sh`
  (conexão `local`): pergunta quem mais gastou → `list_tables` → `query` com soma por cliente
  (captura nome e total) → resposta com `{{…}}` → pedido para anotar um pedido →
  `execute` (`update orders set note = … where id = …`) com aprovação.
- [ ] **Step 4:** os testes do Step 1 passam.
- [ ] **Step 5: Tapes** — `demos/cli.tape` (cabeçalho e tema como `demos/output.tape`;
  `databasetui connections`, `databasetui tables -c local`, um `query … --format markdown`
  com total por cliente, e `databasetui query -c local "delete from orders"; echo "exit $?"`;
  `Screenshot docs/media/cli.png` na tabela em Markdown). `demos/mcp.tape` roda
  `python3 <demos>/mcp_agent.py demos/mcp/orders.json -- databasetui mcp --write`, digita as
  perguntas e o "y"; `Screenshot docs/media/mcp.png` no pedido de aprovação.
- [ ] **Step 6: Gravar** — `scripts/demos.sh cli mcp` (instalar VHS v0.12.2, ttyd e a fonte
  se faltarem); se não der localmente, rodar o workflow **Demos** na branch com
  `names=cli mcp` e baixar o artefato. Conferir um quadro de cada vídeo.
- [ ] **Step 7:** `demos/README.md`: as duas demos e o cliente do MCP (o que é roteirizado, o
  que é real). Commit: `feat(demos): CLI and MCP recordings`.

### Task 2: Dados — modos, capítulos e as seções da CLI e do MCP

**Files:**
- Modify: `site/src/data/features.ts`, `site/src/i18n/landing.ts`,
  `site/scripts/check-features.mjs`, `site/scripts/check-features.test.mjs`

**Interfaces:**
- Produces (`features.ts`): `export type Mode = 'tui' | 'cli' | 'mcp'`;
  `export const chapters: Mode[] = ['cli', 'mcp', 'tui']`; `Feature.mode: Mode` (obrigatório);
  as 22 entradas atuais com `mode: 'tui'`; seis novas antes delas, com `snippet` e sem `demo`:
  `cli-commands`, `cli-read-only`, `cli-scripts` (docs `guides/cli`) e `mcp-register`,
  `mcp-permissions`, `mcp-passwords` (docs `guides/mcp`), conteúdo do §7.1/§7.2 da spec.
- Produces (`landing.ts`): `export const modeDemos: Record<Mode, string> = { tui: 'overview',
  cli: 'cli', mcp: 'mcp' }` (substitui `heroDemo`); `export const chapterDocs: Record<Mode,
  string> = { cli: 'guides/cli', mcp: 'guides/mcp', tui: 'overview' }`; em
  `landing[locale]`: `modes: Record<Mode, { name: string; tab: string; title: [string,
  string, string]; sub: string }>` (o `title` da TUI substitui o `title` de hoje e continua
  conferido contra `strings[locale].tagline`; o `sub` da TUI é igual a
  `strings[locale].subtagline`), `chapters: Record<Mode, { eyebrow: string; title: string;
  lead: string }>`, `modesLabel: string` (rótulo do grupo de abas), `description: string`
  (meta, texto da spec §6.3), e dois itens novos em `numbers`: `['3', …modos]`, `['6',
  …ferramentas MCP]`.
- Produces (`check-features.mjs`): `checkModes(features, chapters) -> string[]` e
  `checkHeroDemos(modeDemos) -> string[]` (substitui `checkHeroDemo`).

- [ ] **Step 1: Testes** em `check-features.test.mjs`: `a feature without a valid mode is
  reported` (`checkModes([{...valid(), mode: 'gui'}], ['tui'])` contém `"ssh-tunnel: mode must
  be one of tui, cli, mcp"`), `a chapter without features is reported` (`checkModes([valid()
  com mode 'tui'], ['cli','tui'])` contém `"chapter cli has no features"`), `every mode demo
  needs its videos and poster` (`checkHeroDemos({ tui: 'overview', cli: 'no-such' })` aponta os
  três arquivos de `no-such`), e o teste da lista real passa a chamar os três checks.
- [ ] **Step 2:** `cd site && npm test` → FAIL.
- [ ] **Step 3:** implementar os dados e os checks; `prebuild` chama `checkModes` e
  `checkHeroDemos`.
- [ ] **Step 4:** `npm test` → PASS; `node scripts/check-features.mjs` sem problemas.
- [ ] **Step 5:** Commit `feat(site): modes, chapters and the CLI and MCP sections`.

### Task 3: Capítulos na página

**Files:**
- Create: `site/src/components/landing/Chapter.astro`
- Modify: `site/src/components/landing/Landing.astro`, `site/src/layouts/Landing.astro`
  (só a descrição, se preciso), `site/src/pages/index.astro`, `site/src/pages/pt-br/index.astro`,
  `site/scripts/check-landing.mjs`

**Interfaces:**
- Consumes: `features`, `chapters`, `Mode` (Task 2), `landing[locale].chapters`,
  `chapterDocs`, `landing[locale].description`.
- Produces: `<section class="chapter" id="<mode>">` com o cabeçalho, seguido das
  `section.feature` daquele modo, numeradas `-- i / n` dentro do capítulo; ordem CLI, MCP,
  TUI logo depois de `.hero`.

- [ ] **Step 1: Check** em `check-landing.mjs`: a sequência dos elementos depois de `.hero` é
  `#cli`, as seções `cli-*`, `#mcp`, as `mcp-*`, `#tui`, as 22 da TUI; a
  `<meta name="description">` é `landing[locale].description`.
- [ ] **Step 2:** `npm run build && node scripts/check-landing.mjs` → FAIL (sem capítulos).
- [ ] **Step 3:** `Chapter.astro` (rótulo `-- cli`, título, frase, link "Ler o guia"/"Read the
  guide" para `chapterDocs[mode]`, no estilo dos cabeçalhos de Plataformas/Instalação) e o
  agrupamento em `Landing.astro` (`flip` alterna dentro de cada capítulo).
- [ ] **Step 4:** build + `npm run check` → PASS.
- [ ] **Step 5:** Commit `feat(site): CLI, MCP and TUI chapters`.

### Task 4: Abertura com os três modos

**Files:**
- Create: `site/src/components/landing/HeroModes.astro` (abas + painéis + script)
- Modify: `site/src/components/landing/Hero.astro`, `site/scripts/check-landing.mjs`

**Interfaces:**
- Consumes: `landing[locale].modes`, `modeDemos`, `DemoVideo` (sem mudanças: painel escondido
  com `hidden` não é visível para o IntersectionObserver, então não toca).
- Produces: na `.hero`, `<h1>` com a frase da TUI (visualmente escondido só com
  `.modes-live` no `<html>`), `.hero-phrase[aria-hidden=true]` (frase animada), `.sub`,
  `[role=tablist] a[role=tab][href="#<mode>"]` ×3 e `[role=tabpanel][data-mode]` ×3; só
  `tui` sem `hidden` no HTML. Os vídeos dos painéis CLI e MCP com `preload="none"`.

- [ ] **Step 1: Checks** em `check-landing.mjs` (página en e pt-br):
  - estrutura: 3 abas, 3 painéis, `<h1>` = tagline;
  - rotação: depois de 6,5 s a frase visível é a da CLI e a aba CLI tem `aria-selected=true`;
    o `<h1>` não mudou;
  - clique na aba MCP: frase e painel MCP; 7 s depois continua MCP;
  - teclado: foco na aba TUI, `ArrowRight` → CLI selecionada e rotação parada;
  - painéis escondidos: no carregamento, vídeos de CLI e MCP `paused` e `preload="none"`;
  - fora da tela: rolar ao fim, esperar 7 s, voltar ao topo: frase ainda a da TUI;
  - reduced motion: depois de 7 s a frase é a da TUI; clique em CLI troca na hora;
  - sem JavaScript: só o painel TUI visível; as abas apontam para `#tui`, `#cli`, `#mcp`;
  - 390 px: `scrollWidth <= 390` durante a rotação (medir em 3 momentos), e a altura de
    `.hero-phrase` não muda entre eles.
- [ ] **Step 2:** build + `node scripts/check-landing.mjs` → FAIL.
- [ ] **Step 3:** implementar `HeroModes.astro` e a nova `Hero.astro`, no visual do mockup e
  do protótipo aprovados; textos dos modos em `data-` (JSON) no HTML; o script segue os
  números das Global Constraints, para de vez no clique/teclado, pausa com
  `visibilitychange` e com a abertura fora da tela, reserva a altura da maior frase/linha.
- [ ] **Step 4:** build + `npm run check` → PASS; `npm test` → PASS.
- [ ] **Step 5:** Commit `feat(site): the opening cycles through TUI, CLI and MCP`.

### Task 5: Verificação final e imagens

- [ ] `cd site && npm test && npm run build && npm run check`;
  `cargo test --test docs_links --test docs_config --test docs_shortcuts`;
  `python3 -m unittest discover -s demos -p '*_test.py'`.
- [ ] Capturas (pt-br, 1440 px e 390 px) e um vídeo curto da abertura para mostrar ao
  usuário; spec com status "implementado". Commit `docs: three-modes site implemented`.
