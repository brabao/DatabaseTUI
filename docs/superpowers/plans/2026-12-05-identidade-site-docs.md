# Identidade visual, documentação e site — Plano de implementação

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** logo refinado com derivados, documentação em `docs/en` e `docs/pt-BR`
(uma página por assunto, travada por testes), READMEs curtos, site Astro
Starlight com página inicial própria e demonstrações VHS, pronto para publicar
no GitHub Pages a cada versão lançada.

**Architecture:** os `.md` de `docs/{en,pt-BR}` são a única fonte do texto: o
GitHub, as IAs e o README leem os arquivos; o Starlight os lê com o loader
`glob` (base `../docs`). Um plugin rehype nosso converte links `.md`
relativos em URLs do site. A página inicial é uma página Astro própria,
gerada a partir de `site/src/data/features.ts`. Testes Rust em `cargo test`
garantem atalhos, links, paridade de idiomas e referência do `config.toml`.

**Tech Stack:** Rust (testes de integração existentes), Node 22, Astro 7.4,
@astrojs/starlight 0.43, @astrojs/markdown-remark, starlight-llms-txt,
@fontsource (JetBrains Mono, Inter), VHS + ttyd + ffmpeg, Playwright
(pré-instalado), ImageMagick.

**Spec:** `docs/superpowers/specs/2026-12-05-identidade-site-docs-design.md`

**Verificado em protótipo (2026-12-05, Astro 7.4.14 + Starlight 0.43.2):**
- a coleção `docs` com `glob({ base: '../docs', pattern: '{en,pt-BR}/**/*.md' })`
  e `docsSchema()` funciona; os ids saem em minúsculas, então o locale
  português é **`pt-br`** e as URLs são `/DatabaseTUI/pt-br/…` (o spec dizia
  `/pt-BR/`; a pasta continua `docs/pt-BR`);
- imagens relativas (`../media/x.png`) funcionam e são otimizadas;
- `astro-rehype-relative-markdown-links` **não** converte links com esse
  loader, e `starlight-links-validator` acusa links válidos como quebrados.
  Por isso: plugin próprio (Task 8) e verificador de links próprio sobre o
  `dist` (Task 8);
- Astro 7 exige `@astrojs/markdown-remark` instalado para aceitar
  `markdown.rehypePlugins`;
- Pagefind e `llms.txt` / `llms-full.txt` / `llms-small.txt` são gerados.

## Global Constraints

- Frase principal (exata): **"A complete SQL IDE for your terminal."** /
  **"Uma IDE SQL completa no seu terminal."**; subfrase: "PostgreSQL, MySQL,
  MariaDB and SQLite — with autocomplete, EXPLAIN plans, SSH tunnels and vim
  mode." / "PostgreSQL, MySQL, MariaDB e SQLite — com autocomplete, planos
  EXPLAIN, túneis SSH e modo vim."
- Nenhuma outra ferramenta citada ou comparada em texto público (README,
  `docs/README.pt-BR.md`, `docs/en`, `docs/pt-BR`, site, `Cargo.toml`
  `description`). Nada de "DataGrip", nem superlativos ("the most complete",
  "o mais completo", "never seen"). Comentários de código e `CHANGELOG.md`
  antigos ficam.
- Nada de Windows como plataforma suportada. Plataformas: Linux x86_64 e
  aarch64 (estático), macOS Apple silicon e Intel, Android via Termux.
- Nenhum comportamento descrito que não esteja no README atual
  (`git show 82e2a97:README.md`) ou no código. Na dúvida, fica fora.
- Sem "milestone", M1…M8, "early development" na documentação de usuário.
- Páginas de `docs/{en,pt-BR}`: Markdown puro (sem `import`, JSX, MDX,
  diretivas `:::`), frontmatter com `title` e `description`, links relativos
  `.md`, nomes de arquivo iguais nas duas árvores.
- Paleta: fundo `#0b0d12`, superfícies `#13151b`/`#16181d`, destaque
  `#56b6c2`→`#7aa2f7`, texto `#d0d4dc`, apagado `#8a8f9a`, verde `#9ece6a`,
  laranja `#ff9e64`, rosa `#e06c9f`, erro `#f7768e`; tema claro com destaque
  `#0e7490`. Fontes JetBrains Mono e Inter, servidas pelo site.
- Site: `site: "https://brabao.github.io"`, `base: "/DatabaseTUI"`, locales
  `en` (padrão) e `pt-br`; página inicial em `/` e `/pt-br/`; documentação em
  `/en/…` e `/pt-br/…`.
- Sem analytics, cookies ou scripts/fontes de terceiros no site.
- Mídia: GIF ≤ ~3 MB, vídeo ≤ ~1,5 MB por demonstração.
- Nenhum arquivo em `src/` muda além de comentários; `release.yml` e
  `install.sh` não mudam.
- Commits seguem o padrão do repositório (`docs:`, `test:`, `ci:`, `feat(site):`
  etc.) com as linhas de coautoria da sessão.

## Review Focus

1. **Conteúdo perdido na migração** — um parágrafo, nota ou exemplo do README
   antigo sem destino. Esperado: tudo tem página. Coberto pela verificação de
   trechos de código da Task 7.
2. **Português desalinhado do inglês** — uma página pt-BR com seção a menos.
   Esperado: mesmas páginas, mesma quantidade de títulos. Coberto por
   `both_languages_have_the_same_headings` (Task 2).
3. **Site quebrado sob `/DatabaseTUI/`** — funciona em `/` local, mas links e
   assets apontam para a raiz no Pages. Esperado: todo link interno começa
   com `/DatabaseTUI/` e existe. Coberto por `check-links.mjs` (Task 8).
4. **Página inicial no celular** — rolagem horizontal, vídeos grandes demais.
   Esperado: nada passa da largura em 390 px. Coberto por
   `check-landing.mjs` (Task 11).
5. **Movimento reduzido / vídeo indisponível** — Safari sem WebM, rede lenta,
   `prefers-reduced-motion`. Esperado: `<video>` com WebM + MP4 + pôster; com
   movimento reduzido nenhum vídeo toca sozinho e nada anima. Coberto por
   `check-landing.mjs` (Task 11).

---

## Mapa de arquivos

```
assets/brand/                       Task 1 (logo e derivados)
scripts/brand.sh                    Task 1 (gera PNG/ICO a partir dos SVG)
docs/en/**.md, docs/pt-BR/**.md     Tasks 2–6 (páginas)
docs/media/                         Task 9 (GIF/PNG gerados)
tests/docs_shortcuts.rs             Task 2 (era readme_shortcuts.rs)
tests/docs_shortcuts_pt.rs          Task 2 (era readme_shortcuts_pt.rs)
tests/docs_links.rs                 Task 2 (links, âncoras, paridade); Task 7 (texto público)
tests/docs_config.rs                Task 3 (referência do config.toml)
tests/common/docs.rs                Task 2 (leitura de páginas, slugs, links)
README.md, docs/README.pt-BR.md     Task 7
site/                               Tasks 8, 10, 11
demos/, scripts/demos.sh            Task 9
.github/workflows/site.yml          Task 8
.github/workflows/demos.yml         Task 9
```

Páginas (mesmos nomes em `docs/en` e `docs/pt-BR`; spec 6.2):
`overview.md`, `faq.md`, `getting-started/{installation,first-steps}.md`,
`guides/{connections,ssh-tunnels,transactions,production-safety,editor,autocomplete-snippets,results,explain,format-sql,output-history,vim-mode,mouse}.md`,
`customization/{theme,remapping-keys,language}.md`,
`reference/{shortcuts,config,files-and-data,limitations}.md`.

---

### Task 1: Logo refinado e derivados

**Files:**
- Create: `assets/brand/logo.svg`, `logo-mark.svg`, `logo-mark-light.svg`,
  `logo-wordmark.svg`, `logo-wordmark-light.svg`, `favicon.svg`,
  `favicon.ico`, `apple-touch-icon.png`, `social-preview.png`, `logo.txt`,
  `README.md` (uma tabela: arquivo → uso, e como regenerar)
- Create: `scripts/brand.sh`

**Interfaces:**
- Produces: os caminhos acima (Tasks 7, 8, 10 usam `logo-wordmark*.svg`,
  `logo-mark.svg`, `favicon.*`, `apple-touch-icon.png`, `social-preview.png`).

- [ ] **Step 1: Refinar o conceito A** (SVG de referência no spec 5.1): mesma
  ideia (cilindro em traço com gradiente `#56b6c2`→`#7aa2f7` e brilho, `>`
  claro, cursor `_` verde `#9ece6a`), proporções e espessuras ajustadas.
  `logo.svg` com fundo `#13151b` arredondado; `logo-mark*.svg` sem fundo;
  `logo-mark-light.svg` com gradiente `#0e7490`→`#0550ae`, `>` `#24292f`,
  cursor `#1a7f37`. `favicon.svg`: desenho próprio para 16 px (traço ≥ 2 px
  a 16 px, sem filtro de brilho).
- [ ] **Step 2: Wordmark**: símbolo + "Database" (`#d0d4dc`; claro `#24292f`) +
  "TUI" (`#56b6c2`; claro `#0e7490`) em JetBrains Mono Bold, **texto
  convertido em curvas** (nenhum `<text>` no SVG final; gerar com
  `fonttools`/`opentype.js` ou Inkscape, a critério).
- [ ] **Step 3: `logo.txt`**: versão ASCII grande (até 60 colunas, caracteres
  de caixa/blocos) e pequena (até 3 linhas), separadas por uma linha em
  branco.
- [ ] **Step 4: `scripts/brand.sh`** (bash, `set -euo pipefail`): rasteriza
  com o Chromium do Playwright (ou `rsvg-convert` se existir) e ImageMagick:
  `favicon.ico` (16, 32, 48), `apple-touch-icon.png` (180×180, a partir de
  `logo.svg`), `social-preview.png` (1280×640: fundo `#0b0d12` com grade
  sutil, wordmark centralizado, frase principal em inglês abaixo, em Inter).
- [ ] **Step 5: Verificar**

```bash
scripts/brand.sh && git status --porcelain assets/brand   # rodar 2x: a 2ª não muda nada
identify assets/brand/social-preview.png assets/brand/apple-touch-icon.png assets/brand/favicon.ico
grep -c '<text' assets/brand/*.svg                         # todos 0
```

Esperado: `1280x640`, `180x180`, ICO com 3 tamanhos; nenhum `<text`.

- [ ] **Step 6: Prancha e aprovação do usuário.** Renderizar uma prancha
  (no scratchpad, não versionada) com: logo em fundo escuro e claro,
  favicon em 16/32/64 px, wordmark escuro e claro, `social-preview.png` e
  `logo.txt`. Enviar ao usuário e **esperar aprovação**. Ajustar até aprovar.
- [ ] **Step 7: Commit** — `feat(brand): logo, favicon, social preview and ASCII logo`

---

### Task 2: Base de testes da documentação + atalhos

**Files:**
- Create: `tests/common/docs.rs`; Modify: `tests/common/mod.rs` (declarar
  `pub mod docs;`, renomear mensagens "README" → "docs")
- Rename: `tests/readme_shortcuts.rs` → `tests/docs_shortcuts.rs`,
  `tests/readme_shortcuts_pt.rs` → `tests/docs_shortcuts_pt.rs`
- Create: `tests/docs_links.rs`
- Create: `docs/{en,pt-BR}/reference/shortcuts.md`,
  `docs/{en,pt-BR}/customization/remapping-keys.md`

**Interfaces:**
- Produces (em `tests/common/docs.rs`):
  - `pub fn repo() -> PathBuf` (raiz, via `CARGO_MANIFEST_DIR`)
  - `pub fn pages(lang: &str) -> Vec<PathBuf>` (todos `.md` de `docs/<lang>`,
    caminhos relativos a `docs/<lang>`, ordenados)
  - `pub fn public_markdown() -> Vec<PathBuf>` (`README.md`,
    `docs/README.pt-BR.md` e todas as páginas das duas árvores, absolutos)
  - `pub fn read(p: &Path) -> String`
  - `pub fn headings(md: &str) -> Vec<(usize, String)>` (nível e texto, fora de
    blocos de código cercados)
  - `pub fn slug(heading: &str) -> String` (regra do GitHub/github-slugger:
    minúsculas; mantém letras e dígitos Unicode, `-` e `_`; espaço vira `-`;
    remove o resto; repetidos ganham `-1`, `-2` em `anchors`)
  - `pub fn anchors(md: &str) -> Vec<String>`
  - `pub fn links(md: &str) -> Vec<String>` (destinos de `[..](x)` e
    `![..](x)`, fora de blocos de código e de código inline)
  - `pub fn frontmatter(md: &str) -> Option<Vec<(String, String)>>`
- Os testes de atalhos leem: EN `docs/en/reference/shortcuts.md` e
  `docs/en/customization/remapping-keys.md` (cabeçalho `## Configurable names`);
  PT os equivalentes em `docs/pt-BR` (cabeçalho `## Nomes configuráveis`).
  `check_action_names` recebe o cabeçalho exato e para no próximo `## `.

- [ ] **Step 1: Testes de links** em `tests/docs_links.rs`:

```rust
#[test] fn both_languages_have_the_same_pages()      // pages("en") == pages("pt-BR")
#[test] fn both_languages_have_the_same_headings()   // por página: mesmos níveis, na mesma ordem
#[test] fn pages_have_title_and_description()        // frontmatter com ambas as chaves, não vazias
#[test] fn relative_links_resolve()                  // em public_markdown(): todo link sem esquema
    // (nem http:, https:, mailto:) aponta para arquivo existente; `x.md#a` exige
    // `a` em anchors(x); `#a` exige `a` no próprio arquivo
#[test] fn pages_are_plain_markdown()                // nenhuma linha começa com `import `, `export `,
    // `:::` ou `<` + letra maiúscula (componente), fora de blocos de código
```

Mensagens de falha dizem arquivo e link/título.

- [ ] **Step 2: Rodar** `cargo test --test docs_links` — Esperado: FAIL (não
  há `docs/en`).
- [ ] **Step 3: Mover os testes de atalhos** para `docs_shortcuts*.rs`
  apontando para os novos arquivos (via `include_str!`, como hoje). Rodar
  `cargo test --test docs_shortcuts --test docs_shortcuts_pt` — Esperado:
  FAIL (arquivos não existem).
- [ ] **Step 4: Escrever as quatro páginas.** `reference/shortcuts.md`:
  todas as tabelas de "Keyboard shortcuts" do README antigo (inclusive vim,
  lista de sugestões e mouse/teclas de painel que estão lá), com o texto ao
  redor; `customization/remapping-keys.md`: toda a seção "Remapping keys",
  com a tabela de nomes sob `## Configurable names` / `## Nomes
  configuráveis`. Links para seções que ainda não existem ficam apontando
  para a página de destino prevista no mapa (ex.: `../guides/vim-mode.md`);
  se o teste de links acusar destino inexistente, criar a página destino
  com frontmatter e um parágrafo "em construção" nos dois idiomas — ela é
  completada na sua task.
- [ ] **Step 5: Rodar**

```bash
cargo test --test docs_links --test docs_shortcuts --test docs_shortcuts_pt
```

Esperado: PASS.
- [ ] **Step 6: Commit** — `test(docs): shortcut, link and parity checks over docs/; shortcuts and remapping pages`

---

### Task 3: Referência de configuração, tema, idioma, arquivos

**Files:**
- Create: `tests/docs_config.rs`
- Create: `docs/{en,pt-BR}/reference/config.md`,
  `docs/{en,pt-BR}/reference/files-and-data.md`,
  `docs/{en,pt-BR}/customization/theme.md`,
  `docs/{en,pt-BR}/customization/language.md`

**Interfaces:**
- Consumes: `common::docs::{read, headings, repo}` (Task 2);
  `databasetui::config::settings::Settings` (`Default`, `Debug`,
  `Deserialize`), `databasetui::ui::theme::{Theme, ColorMode}`
  (`Theme::resolve(Option<&toml::Value>, ColorMode) -> (Theme, Vec<String>)`).
- Produces: formato de `reference/config.md`: uma seção `##` por tabela do
  arquivo (`## Top level` / `## Nível superior`, ``## `[editor]` ``,
  ``## `[completion]` ``, ``## `[format]` ``, ``## `[theme]` ``,
  ``## `[keys]` ``), cada uma com tabela `| Key | Type | Default | Values | Meaning |`
  (PT: `| Chave | Tipo | Padrão | Valores | Significado |`) cuja 1ª célula
  é a chave entre crases; e uma seção `## Complete example` /
  `## Exemplo completo` com **um** bloco ```` ```toml ```` que define todas
  as chaves (cores do tema podem ser um subconjunto; `[keys]` com uma
  entrada). Depois: `snippets.toml` e `connections.toml` (formato e
  exemplos que já estão no README).

- [ ] **Step 1: Testes** em `tests/docs_config.rs`:

```rust
/// Chaves esperadas, derivadas do código para pegar campos novos:
/// os nomes de campo de `format!("{:#?}", Settings::default())` (por seção,
/// pela indentação), com `connect_timeout`→`connect_timeout_secs`,
/// `auto_open_delay`→`auto_open_delay_ms`, sem `color_mode`, `theme`, `keys`;
/// mais `[theme]`: `name`, `colors` e os campos de
/// `format!("{:#?}", Theme::resolve(None, ColorMode::TrueColor).0)`.
fn expected_keys() -> Vec<(String /* section, "" = top */, String /* key */)>;

#[test] fn every_setting_is_documented()        // en e pt-BR: cada (seção, chave) tem uma linha de
                                                 // tabela sob o `##` da seção com `` `chave` `` na 1ª célula
#[test] fn no_unknown_setting_is_documented()   // o inverso (exceto a seção `[keys]`)
#[test] fn complete_example_is_valid()          // en e pt-BR: o bloco toml do exemplo completo passa em
    // toml::from_str::<Settings>, difere de Settings::default(), e
    // Theme::resolve(settings.theme.as_ref(), ColorMode::TrueColor).1 está vazio
```

- [ ] **Step 2: Rodar** `cargo test --test docs_config` — Esperado: FAIL.
- [ ] **Step 3: Escrever `reference/config.md`** a partir de
  `src/config/settings.rs`, `src/ui/theme.rs`, `src/clipboard.rs`,
  `src/config/keys.rs` e das seções "Configuration", "Theme" (overrides) e
  "Remapping keys" do README antigo: tipo, padrão, valores e faixas exatos
  do código (ex.: `connect_timeout_secs` 1–120, padrão 10;
  `auto_open_delay_ms` 0–1000, padrão 60; `lines_between_statements` 0–2;
  `max_line_length` 40–1000, padrão 120). `.editorconfig` também aqui.
- [ ] **Step 4: Escrever** `customization/theme.md` (seção Theme inteira),
  `customization/language.md` (seção Language), `reference/files-and-data.md`
  (seção Files and data inteira, com macOS/Windows/`DATABASETUI_HOME` como
  está — os caminhos do Windows ficam, é onde o programa grava; nada diz que
  Windows é suportado).
- [ ] **Step 5: Rodar** `cargo test --test docs_config --test docs_links` — PASS.
- [ ] **Step 6: Commit** — `docs: config reference, theme, language and files pages; test(docs): config keys`

---

### Task 4: Começando, visão geral e FAQ

**Files:**
- Create: `docs/{en,pt-BR}/overview.md`, `faq.md`,
  `getting-started/installation.md`, `getting-started/first-steps.md`

**Interfaces:**
- Consumes: páginas das Tasks 2–3 (links). Links para guias das Tasks 5–6:
  mesma regra de "em construção" da Task 2, Step 4.

- [ ] **Step 1: `installation.md`**: seção Install inteira (instalador,
  opções, proveniência com `gh attestation verify`, nomes dos pacotes, a
  partir do código, desinstalar) + **Android (Termux)**: `pkg install curl`,
  o mesmo comando de uma linha (o instalador escolhe
  `aarch64-unknown-linux-musl`), acrescentar `~/.local/bin` ao `PATH` em
  `~/.bashrc`, "testado num Galaxy Tab S7". Só entra o que for verificável
  no código: ler `src/secrets.rs` (sem chaveiro → o que acontece) e
  `src/clipboard.rs` (`auto` sem área de transferência do sistema) e
  descrever exatamente isso; nada sobre teclas do Termux além de "um teclado
  físico ou a barra de teclas extras do Termux dá acesso a F1–F12 e Ctrl".
- [ ] **Step 2: `first-steps.md`**: seção Run, banco de demonstração
  (`scripts/demo-db.sh`), primeira consulta (`F6`, `F5`), servidores do
  `compose.yaml` como está no README.
- [ ] **Step 3: `overview.md`**: frase e subfrase (Global Constraints), um
  parágrafo do que é, lista de funcionalidades (uma linha cada, link para a
  página), plataformas, links "Comece aqui".
- [ ] **Step 4: `faq.md`**: as perguntas do spec 6.5, cada resposta em 1–3
  frases + link para a seção completa (com âncora).
- [ ] **Step 5: Rodar** `cargo test --test docs_links` — PASS.
- [ ] **Step 6: Commit** — `docs: overview, installation (with Termux), first steps and FAQ`

---

### Task 5: Guias — conexões e segurança

**Files:**
- Create: `docs/{en,pt-BR}/guides/{connections,ssh-tunnels,transactions,production-safety,output-history}.md`

- [ ] **Step 1: Escrever** a partir das seções do README antigo, sem perder
  nada: "Connecting to PostgreSQL, MySQL and MariaDB" → `connections.md`;
  "SSH tunnels" → `ssh-tunnels.md`; "Transactions" → `transactions.md`;
  "Production connections" + "Errors and positions" →
  `production-safety.md`; "Output" → `output-history.md`. Cada página abre
  com um parágrafo-resumo; links internos do README antigo (`#ssh-tunnels`
  etc.) viram links relativos para a página certa. As limitações citadas
  dentro das seções ficam onde estão; a lista geral vai na Task 6.
- [ ] **Step 2: Rodar** `cargo test --test docs_links` — PASS.
- [ ] **Step 3: Commit** — `docs: connection, SSH, transaction, production and output guides`

---

### Task 6: Guias — editor, resultados e limitações

**Files:**
- Create: `docs/{en,pt-BR}/guides/{editor,autocomplete-snippets,results,explain,format-sql,vim-mode,mouse}.md`,
  `docs/{en,pt-BR}/reference/limitations.md`

- [ ] **Step 1: Escrever** a partir do README antigo: "Find and replace",
  "Command palette", "Session and drafts", abas/consoles e `.editorconfig`
  (resumo + link para `reference/config.md`) → `editor.md`;
  "Autocomplete and snippets" → `autocomplete-snippets.md` (inclusive a
  tabela de snippets embutidos); "Result tabs", "Copy and export",
  "Filtering the trees and searching the grid" → `results.md`; "EXPLAIN" →
  `explain.md`; "Format SQL" → `format-sql.md`; "Vim mode" →
  `vim-mode.md` (a tabela de teclas vim fica em `reference/shortcuts.md`;
  aqui, link para ela); "Mouse" + "Mouse in the editor" → `mouse.md`;
  "Known limitations" → `limitations.md`, agrupada por `##` (Editor, SQL e
  execução, PostgreSQL, MySQL e MariaDB, Autocomplete, Formatter e planos,
  Vim, Terminal e área de transferência, Exportação), sem perder itens.
- [ ] **Step 2: Remover** todo parágrafo "em construção" que ainda exista:
  `grep -rn 'em construção\|under construction' docs/en docs/pt-BR` — vazio.
- [ ] **Step 3: Rodar** `cargo test --test docs_links` — PASS.
- [ ] **Step 4: Commit** — `docs: editor, autocomplete, results, EXPLAIN, format, vim and mouse guides; limitations`

---

### Task 7: READMEs curtos, texto público e migração completa

**Files:**
- Modify: `README.md`, `docs/README.pt-BR.md` (reescritos, spec 6.6)
- Modify: `tests/docs_links.rs` (teste novo)
- Modify: `Cargo.toml` (`description`), `CONTRIBUTING.md` (caminhos dos
  atalhos e snippets: `docs/{en,pt-BR}/reference/shortcuts.md`,
  `customization/remapping-keys.md`, `guides/autocomplete-snippets.md`),
  comentários em `src/app/keys.rs` e `src/app/nav.rs` que dizem "README" →
  "the shortcuts reference (docs/*/reference/shortcuts.md)",
  `SECURITY.md` (links para o README que mudarem), `CHANGELOG.md`
  (`[Unreleased]` → `### Documentation`: site, docs por página, READMEs
  curtos, logo)

- [ ] **Step 1: Teste** em `tests/docs_links.rs`:

```rust
#[test] fn public_texts_name_no_other_tool()
// em public_markdown() e Cargo.toml: nenhuma ocorrência (sem diferenciar
// maiúsculas) de "datagrip", "most complete", "mais completo", "never seen",
// "nunca visto"
```

- [ ] **Step 2: Rodar** `cargo test --test docs_links public_texts` — FAIL (README).
- [ ] **Step 3: Reescrever os READMEs** (ordem do spec 6.6, até ~130
  linhas): `assets/brand/logo-wordmark.svg` em `<picture>` com a variante
  clara para `prefers-color-scheme: light`; frase e subfrase; selos (CI
  `actions/workflows/ci.yml/badge.svg`, release, licença); GIF
  `docs/media/overview.gif` (o arquivo vem da Task 9 — até lá a linha fica
  comentada em HTML `<!-- -->` e a Task 12 a ativa); "What's inside" 8–12
  linhas com links; instalação (a linha do `curl` em bloco `sh` + link);
  primeiros passos; índice de todas as páginas; link
  `https://brabao.github.io/DatabaseTUI/` (PT: `/pt-br/`); contribuir
  (`CONTRIBUTING.md`); licença. `Cargo.toml`: `description = "A complete SQL IDE for your terminal"`.
- [ ] **Step 4: Verificação de migração** (não versionada): todo trecho de
  código inline do README antigo existe em alguma página do mesmo idioma.

```bash
for pair in "README.md:docs/en" "docs/README.pt-BR.md:docs/pt-BR"; do
  old=${pair%%:*}; dir=${pair#*:}
  git show 82e2a97:$old | grep -o '`[^`]\+`' | sort -u | while read -r t; do
    grep -rqF -- "$t" $dir || echo "MISSING $dir $t"; done; done
```

Esperado: nenhuma linha `MISSING`, exceto tokens de marcos/roadmap
(`M1`…`M8`) e os de "Build and test" que já estão em `CONTRIBUTING.md`
(listar as exceções no relatório da task).
- [ ] **Step 5: Rodar tudo**

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Esperado: tudo verde.
- [ ] **Step 6: Commit** — `docs: short READMEs pointing to docs/; no other tool named in public texts`

---

### Task 8: Site — estrutura, documentação, tema e workflow

**Files:**
- Create: `site/package.json`, `site/package-lock.json`,
  `site/astro.config.mjs`, `site/src/content.config.ts`,
  `site/plugins/rel-md-links.mjs`, `site/plugins/rel-md-links.test.mjs`,
  `site/scripts/check-links.mjs`, `site/src/styles/theme.css`,
  `site/public/` (favicon e afins copiados de `assets/brand` por
  `scripts/brand.sh` — estender o script), `site/.gitignore`
  (`node_modules`, `dist`, `.astro`), `site/README.md` (como rodar)
- Create: `.github/workflows/site.yml`
- Modify: `docs/RELEASING.md` (passo "Site")

**Interfaces:**
- Produces:
  - `npm run build` (astro build), `npm run check` (`node --test plugins/ &&
    node scripts/check-links.mjs dist`), `npm run dev`;
  - `relMdLinks({ base: '/DatabaseTUI', docsDir: <abs path de docs> })`:
    plugin rehype; em `<a href>` relativo terminando em `.md` (com `#` opcional),
    resolve contra `file.path`, torna relativo a `docsDir`, tira `.md`, põe em
    minúsculas → `${base}/${rel}/#hash`. Links fora de `docsDir` (ex.
    `../../../CONTRIBUTING.md`) viram `https://github.com/brabao/DatabaseTUI/blob/main/<caminho>`.
  - layout/cabeçalho que a Task 10 reaproveita: `site/src/components/SiteHeader.astro`
    e `SiteFooter.astro` (logo, Docs, GitHub, troca de idioma).

- [ ] **Step 1: Teste do plugin** (`node:test`) em `rel-md-links.test.mjs`:

```js
// docsDir=/r/docs, file=/r/docs/en/overview.md
'guides/ssh-tunnels.md#setup' -> '/DatabaseTUI/en/guides/ssh-tunnels/#setup'
// file=/r/docs/pt-BR/guides/ssh-tunnels.md
'../overview.md'              -> '/DatabaseTUI/pt-br/overview/'
'../../media/x.png'           -> inalterado (não é .md)
'https://x.dev/a.md'          -> inalterado
'#local'                      -> inalterado
'../../../CONTRIBUTING.md'    -> 'https://github.com/brabao/DatabaseTUI/blob/main/CONTRIBUTING.md'
```

- [ ] **Step 2: Rodar** `cd site && node --test plugins/` — FAIL.
- [ ] **Step 3: Projeto**: `npm i astro@^7.4 @astrojs/starlight@^0.43
  @astrojs/markdown-remark starlight-llms-txt @fontsource/jetbrains-mono
  @fontsource/inter unist-util-visit` (lockfile versionado; `engines.node`
  `>=22`). `content.config.ts` com o loader glob verificado; Starlight:
  `title: 'DatabaseTUI'`, `logo` (`logo-mark.svg` + wordmark),
  `defaultLocale: 'en'`, `locales: { en: { label: 'English' }, 'pt-br': { label: 'Português', lang: 'pt-BR' } }`,
  `social` GitHub, `customCss: ['./src/styles/theme.css']`, `head` com
  `og:image` (`social-preview.png`, URL absoluta) e favicons,
  `plugins: [starlightLlmsTxt()]`, `sidebar` com grupos Getting started /
  Guides / Customization / Reference (+ Overview, FAQ) e rótulos
  traduzidos (`translations: { 'pt-BR': … }`). Implementar o plugin.
  `theme.css`: variáveis `--sl-color-*` e `--sl-font*` com a paleta e as
  fontes dos Global Constraints (escuro e claro).
- [ ] **Step 4: `check-links.mjs <dist>`**: para cada `.html`, todo `href`/`src`
  que começa com `/` precisa começar com `/DatabaseTUI/` e existir em `dist`
  (`x/` → `x/index.html`); todo `#id` precisa existir como `id` no destino.
  Sai com código 1 e lista os problemas.
- [ ] **Step 5: Rodar**

```bash
cd site && npm ci && npm run build && npm run check
ls dist/llms.txt dist/pagefind dist/en/overview/index.html dist/pt-br/overview/index.html
```

Esperado: PASS, arquivos existem. Página provisória em `src/pages/index.astro`
e `src/pages/pt-br/index.astro` (link para a visão geral) até a Task 10.
- [ ] **Step 6: Workflow `site.yml`**: `pull_request` com `paths` (`docs/**`,
  `site/**`, `assets/**`, `README.md`, `.github/workflows/site.yml`) → job
  `build` (checkout, `actions/setup-node@v4` Node 22 com cache npm,
  `npm ci`, `npm run build`, `npm run check`); `release: types: [published]`
  e `workflow_dispatch` → `build` (checkout em `github.event.release.tag_name`
  quando houver) + `actions/upload-pages-artifact@v3` (`site/dist`) e job
  `deploy` (`actions/deploy-pages@v4`, `environment: github-pages`,
  `permissions: pages: write, id-token: write`). `permissions` do topo:
  `contents: read`. `concurrency: pages`. `timeout-minutes` como no `ci.yml`.
- [ ] **Step 7: `docs/RELEASING.md`**: depois de publicar a versão, conferir o
  run "Site" e a URL; o botão manual só a partir de um `main` sem
  funcionalidade nova em `[Unreleased]`.
- [ ] **Step 8: Commit** — `feat(site): Astro Starlight docs from docs/, theme, link checks; ci: site workflow`

---

### Task 9: Demonstrações com VHS

**Files:**
- Create: `demos/README.md`, `demos/home/config/config.toml`,
  `demos/home/config/connections.toml`, `demos/home/data/workspace/*.sql`,
  `demos/seed/postgres.sql`, `demos/*.tape`, `scripts/demos.sh`
- Create: `.github/workflows/demos.yml`
- Create (gerados): `docs/media/<name>.gif`, `docs/media/<name>.png`,
  `site/public/media/<name>.webm`, `site/public/media/<name>.mp4`

**Interfaces:**
- Produces: nomes das demonstrações (= ids usados em `features.ts`, Task 10):
  `overview`, `editor`, `results`, `export`, `connections`, `ssh-tunnel`,
  `autocomplete`, `snippets`, `explain`, `format`, `transactions`,
  `production`, `find-replace`, `palette`, `vim`, `mouse`, `themes`,
  `session`, `output`.
- `scripts/demos.sh [name…]` (sem nomes = todas).

- [ ] **Step 1: Ferramentas**: VHS (`go install github.com/charmbracelet/vhs@latest`),
  `ttyd` (binário estático do release de `tsl0922/ttyd`), `ffmpeg` (já
  existe). Anotar as versões em `demos/README.md`.
- [ ] **Step 2: Ambiente** `scripts/demos.sh` (bash, `set -euo pipefail`):
  `cargo build --release`; copia `demos/home` para um diretório temporário
  e exporta `DATABASETUI_HOME` (nunca toca o home real); gera o SQLite com
  `scripts/demo-db.sh` dentro dele; se a tape tiver `# needs: pg18` ou
  `# needs: ssh`, sobe `docker compose up -d --wait pg18 ssh-bastion` e
  aplica `demos/seed/postgres.sql` via `docker compose exec -T pg18 psql -U dbtui dbtui`
  (o seed cria `ROLE demo LOGIN PASSWORD 'demo'` e um esquema `shop` com
  dados — a senha feia do `compose.yaml` não aparece em vídeo); roda
  `vhs demos/<name>.tape`; no fim, `docker compose down` do que subiu. O
  túnel usa o `ssh-bastion` com a chave de `tests/fixtures/ssh` (ver o README
  de lá); a confirmação da chave do host aparece na demonstração.
- [ ] **Step 3: Tapes** (uma por nome): cabeçalho comum (`Set Shell bash`,
  `Set FontFamily "JetBrains Mono"`, `Set FontSize 16`, `Set Width 1280`,
  `Set Height 720`, `Set TypingSpeed 40ms`, `Set Theme` com as cores do tema
  escuro do app, `Env COLORTERM truecolor`), saídas `Output docs/media/<name>.gif`,
  `Output site/public/media/<name>.webm`, `Output site/public/media/<name>.mp4`
  e `Screenshot docs/media/<name>.png` no quadro mais representativo.
  `overview` (20–30 s) passa por editor, resultado, autocomplete e EXPLAIN;
  as demais, 8–20 s cada, mostram o que o título promete.
- [ ] **Step 4: Gerar e medir**

```bash
scripts/demos.sh
du -h docs/media/*.gif site/public/media/*.webm | sort -h | tail
```

Esperado: todos os nomes têm `.gif`, `.png`, `.webm`, `.mp4`; GIF ≤ ~3 MB,
WebM/MP4 ≤ ~1,5 MB (senão encurtar a tape ou reduzir quadros/cores).
Abrir 3 GIFs (overview, ssh-tunnel, vim) e conferir a olho: texto legível,
cores do tema, nada do ambiente real visível.
- [ ] **Step 5: `demos.yml`**: `workflow_dispatch` com input `names`
  (opcional); instala Rust, VHS/ttyd (`charmbracelet/vhs-action`), roda o
  script e sobe `docs/media` e `site/public/media` como artefato.
- [ ] **Step 6: Commit** — `feat(demos): reproducible VHS demos and media`

---

### Task 10: Página inicial — dados e maquete aprovada

**Files:**
- Create: `site/src/data/features.ts`, `site/scripts/check-features.mjs`,
  `site/src/pages/index.astro`, `site/src/pages/pt-br/index.astro`,
  `site/src/components/landing/{Landing.astro,Hero.astro,FeatureWall.astro,FeatureSection.astro,DemoVideo.astro,CopyCommand.astro}`,
  `site/src/i18n/landing.ts` (textos fixos da página nos dois idiomas)

**Interfaces:**
- Consumes: nomes de demonstração (Task 9), `SiteHeader`/`SiteFooter` (Task 8).
- Produces:

```ts
export type Lang = 'en' | 'pt-br';
export interface Feature {
  id: string;                       // âncora da seção: /#<id>
  demo?: string;                    // nome da Task 9
  docs: string;                     // página sem .md, relativa a docs/<lang>/, ex. 'guides/ssh-tunnels'
  title: Record<Lang, string>;
  tagline: Record<Lang, string>;    // uma linha (mural)
  body: Record<Lang, string>;       // 1–3 frases (seção)
  points: Record<Lang, string[]>;   // 3–5 itens, mesma quantidade nos dois idiomas
}
export const features: Feature[];   // a ordem é a ordem na página
```

- `check-features.mjs` (roda em `prebuild`): ids únicos; `demo` com
  `public/media/<demo>.webm`, `.mp4` e `docs/media/<demo>.png`; `docs`
  existe em `docs/en` e `docs/pt-BR`; textos não vazios nos dois idiomas;
  `points` com mesma quantidade. Falha com lista de problemas.

- [ ] **Step 1: Teste do verificador** (`node:test`, dados de exemplo em
  memória): uma entrada sem pt-br, uma com demo inexistente e uma com docs
  inexistente geram as três mensagens; a lista real passa.
- [ ] **Step 2: Rodar** — FAIL; **implementar**; rodar — PASS.
- [ ] **Step 3: `features.ts`** com todas as funcionalidades do spec 7.3
  (cada uma com fatos do README/código; números conferidos: 4 bancos,
  8 formatos de cópia etc.). Funcionalidade sem vídeo próprio (atalhos
  remapeáveis, instalação) fica sem `demo`.
- [ ] **Step 4: Maquete**: `Hero` (logo com brilho, frase e subfrase,
  `CopyCommand` com o `curl`, botões Docs/GitHub, `DemoVideo` do `overview`
  em moldura de terminal), `FeatureWall` (grade com todas as entradas) e
  **uma** `FeatureSection` (`ssh-tunnel`). Visual: fundo `#0b0d12` com
  grade sutil, gradiente teal→azul, títulos em JetBrains Mono, entrada
  animada discreta; CSS próprio, sem bibliotecas de UI. `DemoVideo`:
  `<video muted loop playsinline preload="none" poster>` com `<source>` WebM
  e MP4, toca ao entrar na tela (`IntersectionObserver`), não toca com
  `prefers-reduced-motion: reduce`.
- [ ] **Step 5: Screenshots** (Playwright, `deviceScaleFactor: 2`): 1440×900
  e 390×844, de `/` servido por `npm run preview`. **Enviar ao usuário e
  esperar aprovação do visual.** Ajustar até aprovar.
- [ ] **Step 6: Commit** — `feat(site): landing page data, checks and approved mockup`

---

### Task 11: Página inicial completa

**Files:**
- Modify: componentes da Task 10; Create:
  `site/src/components/landing/{Platforms.astro,Install.astro}`,
  `site/scripts/check-landing.mjs`
- Modify: `site/package.json` (`check` inclui `check-landing`)

- [ ] **Step 1: `check-landing.mjs`** (Playwright sobre `npm run preview`),
  para `/DatabaseTUI/` e `/DatabaseTUI/pt-br/`:
  - a 390×844: `document.documentElement.scrollWidth <= 390`;
  - todo `<video>` tem `poster` e `<source>` WebM e MP4;
  - com `reducedMotion: 'reduce'`: após rolar a página inteira, todo
    `video.paused === true`;
  - existe uma seção `#<id>` para cada `features[i].id`, e o mural tem um
    link para cada uma;
  - a página pt-br tem `lang="pt-BR"` e nenhuma das frases em inglês da
    `landing.ts`.
- [ ] **Step 2: Rodar** — FAIL (seções faltando).
- [ ] **Step 3: Completar**: uma `FeatureSection` por entrada (alternando
  lado do vídeo, link "Read the docs"/"Ver na documentação" para
  `/DatabaseTUI/<lang>/<docs>/`), `Platforms` (spec 7.2 item 4), `Install`
  (curl, Termux, a partir do código, link para a página), rodapé; contraste
  AA (texto `#d0d4dc`/`#8a8f9a` sobre `#0b0d12`); foco visível no teclado.
- [ ] **Step 4: Rodar** `npm run build && npm run check` — PASS. Screenshots
  1440 e 390 da página inteira em en e pt-br para a revisão.
- [ ] **Step 5: Commit** — `feat(site): complete landing page in English and Portuguese`

---

### Task 12: Mídia nas páginas e no README

**Files:**
- Modify: `README.md`, `docs/README.pt-BR.md` (ativar o GIF `overview`),
  guias em `docs/{en,pt-BR}/guides/*.md` e `customization/theme.md`

- [ ] **Step 1:** em cada guia com demonstração correspondente, logo abaixo
  do primeiro parágrafo: `![<descrição curta no idioma>](../../media/<name>.gif)`
  (mapa: connections→`connections`, ssh-tunnels→`ssh-tunnel`,
  transactions→`transactions`, production-safety→`production`,
  output-history→`output`, editor→`editor`, autocomplete-snippets→`autocomplete`
  e `snippets`, results→`results` e `export`, explain→`explain`,
  format-sql→`format`, vim-mode→`vim`, mouse→`mouse`, theme→`themes`).
  `find-replace`, `palette` e `session` entram em `editor.md` nas suas seções.
- [ ] **Step 2: Rodar**

```bash
cargo test --test docs_links && (cd site && npm run build && npm run check)
```

Esperado: PASS (o teste de links confere que cada GIF existe).
- [ ] **Step 3: Commit** — `docs: demos in the guides and README`

---

### Task 13: Verificação final, revisão e PR

- [ ] **Step 1: Tudo verde**

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
(cd site && npm ci && npm run build && npm run check)
grep -rniE 'datagrip|milestone|early development|\bM[1-8]\b' README.md docs/README.pt-BR.md docs/en docs/pt-BR site/src
```

Esperado: tudo passa; o `grep` não acha nada.
- [ ] **Step 2: Revisão do branch inteiro** (superpowers:requesting-code-review).
- [ ] **Step 3: PR para `main`** com o template (`## Summary`,
  `## How was it tested?`, `## Checklist` marcado com o que rodou),
  screenshots da página inicial no corpo.
- [ ] **Step 4: CI verde → merge com rebase** (autorizado pelo usuário).
- [ ] **Step 5: Ações externas — perguntar ao usuário antes de cada uma:**
  ativar o Pages com origem GitHub Actions
  (`gh api -X POST repos/brabao/DatabaseTUI/pages -f build_type=workflow`);
  rodar a primeira publicação manual do `main`
  (`gh api -X POST repos/brabao/DatabaseTUI/actions/workflows/site.yml/dispatches -f ref=main`);
  "About" e "Website" do repositório
  (`gh api -X PATCH repos/brabao/DatabaseTUI -f description=… -f homepage=…`);
  instruções passo a passo para o usuário enviar `social-preview.png` em
  Settings → General → Social preview.
