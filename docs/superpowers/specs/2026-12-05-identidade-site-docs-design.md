# Identidade visual, documentação e site — Design

Data: 2026-12-05
Status: aprovado (2026-12-05).
Base: v0.1.0 publicada; README.md (1553 linhas) e docs/README.pt-BR.md (1578 linhas).

## 1. Intenção

Com a v0.1.0 publicada, o DatabaseTUI precisa de cara de projeto: um logo
próprio, um site em `https://brabao.github.io/DatabaseTUI/` e uma documentação
organizada por assunto. Hoje tudo está em um README enorme, que ninguém lê
inteiro: nem pessoas nem IAs.

**Público:** desenvolvedores. **Mensagem:** uma IDE SQL completa no terminal.
Frase principal: **"A complete SQL IDE for your terminal."** (em português:
"Uma IDE SQL completa no seu terminal."), seguida de "PostgreSQL, MySQL,
MariaDB and SQLite — with autocomplete, EXPLAIN plans, SSH tunnels and vim
mode." O site deve mostrar, com um visual extremamente moderno e futurista, cada
funcionalidade em detalhe, com muitos prints, vídeos e GIFs.

**README para IAs:** o README fica enxuto e aponta, por links relativos, para
outros arquivos Markdown do repositório, um assunto por arquivo. Uma IA lê o
README e segue os links que precisa.

**Crescimento:** o programa vai ganhar muitas funcionalidades. A página inicial
deve crescer junto sem redesenho: acrescentar uma funcionalidade é acrescentar
uma entrada em uma lista e gravar uma demonstração.

## 2. Objetivos, não-objetivos, anti-objetivos

Objetivos:

- Logo (conceito A, "cilindro + prompt") refinado, com favicon, imagem social
  do GitHub e versão ASCII.
- Documentação completa em inglês e português, em Markdown puro dentro do
  repositório, uma página por assunto, sem perder nada do README atual.
- README.md e docs/README.pt-BR.md curtos: logo, frase, GIF, instalação,
  funcionalidades em uma linha cada, índice de links para a documentação.
- Site (Astro Starlight): página inicial sob medida + documentação, nos dois
  idiomas, com busca.
- Demonstrações (GIF, vídeo, screenshot) reproduzíveis com VHS a partir de
  roteiros no repositório.
- Publicação no GitHub Pages padrão, por workflow.

Não-objetivos:

- Mudar o comportamento do programa. Só mudam testes, comentários e
  documentação ao redor.
- Domínio próprio, wiki, versões antigas da documentação, blog.
- Novos canais de distribuição (crates.io, Homebrew etc.).

Anti-objetivos (falha mesmo que funcione):

- **Comparação com outras ferramentas.** Nenhuma outra ferramenta é citada ou
  comparada em texto público (decisão do usuário), nem por superlativos que
  não se provam ("o mais completo que existe"). O DataGrip foi a inspiração
  inicial, não é concorrente: "DataGrip-like" e afins saem do site, dos
  READMEs, da documentação e da `description` do `Cargo.toml` (a mensagem do
  commit da v0.1.0 e o `CHANGELOG.md` ficam como estão). Comentários internos
  do código que citam o DataGrip como referência de design ficam.
- **Prometer o que o programa não faz.** Toda afirmação do site e da
  documentação vem do README atual ou do código. Nada de Windows como
  plataforma suportada (não há binário; SSH não existe lá). O que não foi
  verificado não é afirmado.
- **Duas versões do mesmo texto que divergem.** Cada assunto tem um único
  arquivo por idioma.
- **Documentação que só o site entende.** As páginas de `docs/` não usam
  componentes, `import` nem sintaxe MDX: precisam ser lidas no GitHub e por
  IAs como estão.
- Rastreamento: sem analytics, cookies ou scripts de terceiros no site.

## 3. Restrições

- O usuário não programa em Rust; a manutenção é feita por agentes. Por isso a
  documentação precisa de verificações automáticas que falhem quando ela
  diverge do código.
- `tests/readme_shortcuts.rs` e `tests/readme_shortcuts_pt.rs` hoje comparam as
  tabelas de atalhos e a tabela de nomes remapeáveis do README com o código
  (`tests/common/mod.rs`: `check` e `check_action_names`). Essas garantias
  continuam valendo sobre os novos arquivos.
- O pacote de cada release (`release.yml`) inclui `README.md`, e `install.sh`
  valida o conteúdo do pacote. Nenhum dos dois muda.
- GitHub Pages padrão: o site vive em `/DatabaseTUI/` (base path).
- Node 22 (disponível no ambiente e no `ubuntu-latest`). Fontes livres (OFL),
  servidas pelo próprio site.
- Ativar o Pages, alterar configurações do repositório e publicar são ações
  externas: o usuário aprova antes.
- Processo do projeto: spec, plano, execução por tarefas com revisão, PR para
  `main` seguindo `.github/pull_request_template.md` (inclui `CHANGELOG.md` em
  `[Unreleased]`), merge com rebase quando o CI ficar verde.

## 4. Abordagens

1. **Uma fonte só (escolhida).** As páginas são `.md` puros em `docs/en/` e
   `docs/pt-BR/`. O GitHub, as IAs e o README leem esses arquivos; o Starlight
   os lê como sua coleção de documentação. A página inicial é uma página Astro
   própria, livre para todo o visual. Custo: as páginas de documentação não
   usam componentes de site (abas, cartões); o peso visual fica na página
   inicial.
2. **Site independente + Markdown para IAs.** Documentação do site com
   componentes MDX e uma segunda cópia em `docs/*.md` para o README. Custo:
   quatro cópias (2 formatos × 2 idiomas) que divergem sem aviso. Descartada.
3. **Só o site.** O README aponta para URLs do site. Custo: IAs leem URLs com
   menos confiança que arquivos do repositório. Descartada.

O usuário aceitou a recomendação (1), depois de ter dito que tanto fazia ter
site e README independentes. A 1 é a única em que os testes de atalhos cobrem
a documentação que o site mostra.

Ferramenta: **Astro Starlight**, como o usuário sugeriu. mdBook (o padrão do
mundo Rust) foi considerado e descartado: pouco suporte a vários idiomas e sem
página de apresentação.

## 5. Identidade visual

### 5.1 Logo

Conceito escolhido: **A, cilindro + prompt**: um cilindro de banco de dados em
traço com gradiente e brilho, e dentro dele o prompt `>` com o cursor `_`
verde. Referência do conceito: o SVG `a.svg` mostrado ao usuário em
2026-12-05, reproduzido aqui:

```svg
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="256" y2="256" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#56b6c2"/><stop offset="1" stop-color="#7aa2f7"/>
    </linearGradient>
    <filter id="glow" x="-50%" y="-50%" width="200%" height="200%">
      <feGaussianBlur stdDeviation="5" result="b"/>
      <feMerge><feMergeNode in="b"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>
  <rect width="256" height="256" rx="56" fill="#13151b"/>
  <g fill="none" stroke="url(#g)" stroke-width="12" stroke-linecap="round"
     stroke-linejoin="round" filter="url(#glow)">
    <ellipse cx="128" cy="66" rx="76" ry="24"/>
    <path d="M52 66 V190 A76 24 0 0 0 204 190 V66"/>
  </g>
  <path d="M86 116 L114 140 L86 164" fill="none" stroke="#d0d4dc" stroke-width="13"
        stroke-linecap="round" stroke-linejoin="round"/>
  <rect x="126" y="154" width="44" height="14" rx="4" fill="#9ece6a" filter="url(#glow)"/>
</svg>
```

O refinamento ajusta proporções, espessuras e brilho sem mudar a ideia. O
usuário vê o resultado renderizado e aprova antes de os derivados serem
gerados.

Arquivos, em `assets/brand/` (SVG é a fonte; PNG e ICO são gerados por
`scripts/brand.sh` e versionados):

| Arquivo | Uso |
|---|---|
| `logo.svg` | ícone com fundo (quadrado arredondado escuro) |
| `logo-mark.svg` | só o símbolo, fundo transparente, para fundos escuros |
| `logo-mark-light.svg` | só o símbolo, para fundos claros (cores do tema claro) |
| `logo-wordmark.svg` / `logo-wordmark-light.svg` | símbolo + "Database**TUI**", texto convertido em curvas |
| `favicon.svg`, `favicon.ico` (16/32/48), `apple-touch-icon.png` (180) | site |
| `social-preview.png` (1280×640) | imagem social do GitHub e Open Graph do site |
| `logo.txt` | versão ASCII (caracteres de caixa e blocos), com variante pequena |

O favicon é desenhado para 16 px (traço mais grosso, sem brilho), não apenas
reduzido.

### 5.2 Paleta e tipografia

As cores vêm do tema escuro do app (`src/ui/theme.rs`), para o site parecer o
programa:

| Papel | Cor |
|---|---|
| fundo | `#0b0d12` (página), `#13151b` / `#16181d` (superfícies) |
| destaque | `#56b6c2` (teal) → `#7aa2f7` (azul), em gradiente |
| texto / apagado | `#d0d4dc` / `#8a8f9a` |
| sucesso / cursor | `#9ece6a` |
| apoio | `#ff9e64` (números), `#e06c9f` (null), `#f7768e` (erro) |

O tema claro da documentação usa a paleta clara do app (destaque `#0e7490`).

Tipografia: **JetBrains Mono** (marca, títulos com cara de terminal, código) e
**Inter** (texto), ambas OFL, servidas pelo próprio site.

## 6. Arquitetura do conteúdo

### 6.1 Onde fica cada coisa

```
README.md                    curto, inglês
docs/README.pt-BR.md         curto, português (mesmo lugar de hoje)
docs/en/**.md                documentação em inglês
docs/pt-BR/**.md             documentação em português (mesma árvore, mesmos nomes de arquivo)
docs/media/                  GIFs e PNGs usados pelas páginas e pelo README
docs/ARCHITECTURE.md, docs/RELEASING.md, docs/superpowers/   ficam como estão (fora do site)
assets/brand/                identidade visual
demos/                       roteiros VHS e o ambiente de demonstração
site/                        projeto Astro + Starlight
```

### 6.2 Páginas

Os nomes de arquivo são em inglês nas duas árvores (para o site trocar de
idioma pela mesma página). O título de cada página fica no idioma dela.

| Arquivo | Conteúdo (seção do README atual) |
|---|---|
| `overview.md` | visão geral: o que é, lista de funcionalidades com links (não `index.md`: `/` e `/pt-BR/` são da página inicial) |
| `getting-started/installation.md` | Install; Android/Termux (6.4); verificação da proveniência; desinstalar |
| `getting-started/first-steps.md` | Run; banco de demonstração; primeira consulta; servidores do `compose.yaml` |
| `guides/connections.md` | Connecting to PostgreSQL, MySQL and MariaDB (TLS, keyring, Test connection) |
| `guides/ssh-tunnels.md` | SSH tunnels |
| `guides/transactions.md` | Transactions |
| `guides/production-safety.md` | Production connections; Errors and positions |
| `guides/editor.md` | abas e consoles; Find and replace; Command palette; Session and drafts; `.editorconfig` |
| `guides/autocomplete-snippets.md` | Autocomplete and snippets |
| `guides/results.md` | Result tabs; Copy and export; Filtering the trees and searching the grid; visualizador de valor |
| `guides/explain.md` | EXPLAIN |
| `guides/format-sql.md` | Format SQL |
| `guides/output-history.md` | Output |
| `guides/vim-mode.md` | Vim mode |
| `guides/mouse.md` | Mouse; Mouse in the editor |
| `customization/theme.md` | Theme |
| `customization/remapping-keys.md` | Remapping keys (com a tabela de nomes remapeáveis) |
| `customization/language.md` | Language |
| `reference/shortcuts.md` | Keyboard shortcuts: todas as tabelas de atalhos, incluindo vim e lista de sugestões |
| `reference/config.md` | Configuration: referência completa do `config.toml`, chave por chave (tipo, padrão, valores aceitos, exemplo), mais `snippets.toml` e `connections.toml` |
| `reference/files-and-data.md` | Files and data |
| `reference/limitations.md` | Known limitations, agrupadas por assunto |
| `faq.md` | perguntas frequentes (6.5) |

Regras:

- **Nada se perde.** Todo parágrafo, tabela e exemplo do README atual vai para
  uma página. O plano traz um mapa seção → página e uma checagem final de que
  cada seção tem destino.
- **Sem "milestone".** As menções a M1…M8 e o aviso "early development" saem
  da documentação de quem usa o programa; o histórico fica no `CHANGELOG.md` e
  em `docs/superpowers/`. A seção Roadmap sai do README (o roteiro continua em
  `docs/superpowers/plans/`).
- **Cada página se sustenta sozinha:** frontmatter com `title` e
  `description`; primeiro parágrafo diz o que a página cobre; links relativos
  para as outras páginas (`../reference/shortcuts.md#…`), que funcionam no
  GitHub.
- **Uma demonstração no topo** de cada guia que tiver uma (imagem Markdown
  `![…](../../media/x.gif)`).
- A referência do `config.toml` é escrita a partir do código
  (`src/config/settings.rs` e afins), não só do README, e cobre toda chave que
  o programa aceita.
- Português e inglês têm o mesmo conjunto de páginas e o mesmo conteúdo.

### 6.3 Testes que seguram a documentação

- `readme_shortcuts*.rs` passam a ser `docs_shortcuts*.rs`: `check` roda sobre
  `docs/<idioma>/reference/shortcuts.md` e `check_action_names` sobre
  `docs/<idioma>/customization/remapping-keys.md` (o cabeçalho procurado muda
  para o da página). Os auxiliares de `tests/common/mod.rs` só mudam nomes e
  mensagens.
- Novo teste (Rust, em `cargo test`): as árvores `docs/en` e `docs/pt-BR` têm
  exatamente os mesmos arquivos, e todo link relativo `.md` em `README.md`,
  `docs/README.pt-BR.md` e `docs/{en,pt-BR}/**` aponta para um arquivo que
  existe.
- Novo teste: as chaves documentadas em `reference/config.md` (as duas
  línguas) cobrem todas as chaves aceitas pelo `config.toml`. Como a lista de
  chaves aceitas sai do código é decisão do construtor; se não houver forma
  limpa sem tocar código do programa, vira uma lista no teste conferida contra
  um `config.toml` de exemplo completo que o parser aceita sem avisos.
- `CONTRIBUTING.md` e comentários do código que dizem "README" passam a
  apontar para os novos arquivos.

### 6.4 Android / Termux

O usuário instalou e usou num Galaxy Tab S7. A página de instalação ganha uma
seção Termux: o instalador de uma linha funciona (escolhe o binário estático
`aarch64-unknown-linux-musl`); pré-requisito `pkg install curl`; adicionar
`~/.local/bin` ao `PATH`. Comportamentos esperados (sem chaveiro do sistema, a
senha é pedida; área de transferência por OSC 52; teclas de função pela barra
extra do Termux ou teclado físico) só entram se forem verificados no código ou
pelo usuário; o que não for verificado fica fora.

### 6.5 FAQ

Perguntas tiradas das dúvidas reais que o README já responde em lugares
espalhados (onde ficam as senhas, por que as cores estão erradas no tmux/SSH,
por que `Ctrl+Alt+L` não formata no KDE, como usar só o teclado/só o mouse,
como desinstalar, como mudar o idioma, onde ficam meus arquivos). Cada resposta
é curta e aponta para a página completa.

### 6.6 README curto

Ordem: logo (wordmark) · frase · selos (CI, release, licença) · GIF principal ·
"o que tem" (8–12 linhas, uma por funcionalidade, cada uma com link para a
página) · instalação (a linha do `curl` e link para a página) · primeiros
passos (3–5 linhas) · índice da documentação (todas as páginas, link relativo)
· link para o site · contribuir (aponta para `CONTRIBUTING.md`, que já tem
"Build and test") · licença. Alvo: até ~130 linhas. O
`docs/README.pt-BR.md` é o espelho em português, com links para `docs/pt-BR/`.
Imagens e links do README são relativos (GitHub e IAs); o link do site é
absoluto.

## 7. Site

### 7.1 Estrutura

- `site/` é um projeto Astro + Starlight independente (`package.json` e
  lockfile próprios), `site: "https://brabao.github.io"`, `base: "/DatabaseTUI"`.
- **Coleção de documentação** lida de `../docs` com o loader `glob` do Astro e
  o `docsSchema()` do Starlight, padrão `{en,pt-BR}/**/*.md`. Se o Starlight
  não aceitar um loader fora de `src/content/docs`, o plano de reserva é um
  passo antes do build que copia `docs/{en,pt-BR}` para
  `site/src/content/docs/` (ignorado pelo git). Os arquivos de `docs/` são
  sempre a fonte.
- **Idiomas:** inglês padrão, português em `/pt-BR/`; o seletor de idioma
  troca para a mesma página no outro idioma.
- **Links:** um plugin (por exemplo `astro-rehype-relative-markdown-links`)
  converte os links `.md` relativos em URLs do site;
  `starlight-links-validator` faz o build falhar com link quebrado. Imagens
  relativas para `docs/media/` funcionam no GitHub e no site.
- **Busca:** a do Starlight (Pagefind), nos dois idiomas.
- **IAs:** `starlight-llms-txt` publica `llms.txt` e `llms-full.txt`.
- **Tema:** CSS do Starlight sobrescrito com a paleta e as fontes de 5.2; logo
  no cabeçalho; favicon e imagem Open Graph de 5.1; documentação com tema
  claro e escuro; página inicial só escura.

### 7.2 Página inicial

Página Astro própria em `/` e `/pt-BR/`, fora do layout de documentação, com o
cabeçalho e o rodapé no mesmo estilo.

Seções, de cima para baixo:

1. **Abertura:** logo com brilho, frase principal, subfrase, comando de
   instalação com botão de copiar, botões "Documentação" e "GitHub", e um
   vídeo do programa em uso (a demonstração geral) dentro de uma moldura de
   terminal.
2. **Mural de funcionalidades:** grade com todas as funcionalidades, cada uma
   com título, uma linha e link para a seção dela mais abaixo.
3. **Uma seção por funcionalidade**, alternando vídeo e texto: título, texto
   curto, 3–5 pontos concretos, vídeo em loop (mudo, toca quando aparece na
   tela) e link "ver na documentação".
4. **Plataformas:** Linux (x86_64, aarch64), macOS (Apple silicon, Intel),
   Android via Termux; números concretos (4 bancos, 8 formatos de cópia etc.,
   todos conferidos no README/código).
5. **Instalação** de novo, com o caminho para "a partir do código".
6. **Rodapé:** licença, links, idioma.

**Dirigida por dados:** as funcionalidades ficam em `site/src/data/features.ts`
(ou YAML), uma entrada por funcionalidade com os textos nos dois idiomas, o
nome da demonstração e a página da documentação. As seções 2 e 3 são geradas
dessa lista. O build falha se uma entrada apontar para uma demonstração ou
página que não existe, ou se faltar o texto em um idioma. A ordem da lista é
a ordem na página.

**Visual:** escuro, futurista: brilho e gradiente teal→azul do logo, fundo com
grade sutil de terminal, tipografia monoespaçada nos títulos, animações de
entrada discretas. Sem bibliotecas pesadas; respeita
`prefers-reduced-motion` (sem animação e vídeos parados com o pôster);
contraste AA; funciona no celular.

**Ponto de aprovação:** antes de construir a página inteira, o construtor
renderiza uma maquete (abertura + mural + uma seção de funcionalidade) e o
usuário aprova o visual.

### 7.3 Lista inicial de funcionalidades

A lista sai do README atual e cobre tudo o que existe hoje: editor e abas;
execução da instrução sob o cursor; grade de resultados paginada; PostgreSQL,
MySQL, MariaDB e SQLite; túneis SSH (inclusive em cadeia); autocomplete
(inclusive `JOIN … ON` por chave estrangeira) e snippets; EXPLAIN em árvore e
EXPLAIN ANALYZE desfeito; formatar SQL; transações; proteção de produção;
cópia em 8 formatos e exportação; buscar e substituir; paleta de comandos;
modo vim; mouse; temas e cores; atalhos remapeáveis; sessão e rascunhos que
sobrevivem a falhas; histórico (Output); instalação de uma linha. O construtor
pode agrupar itens pequenos, sem deixar nenhum de fora.

## 8. Demonstrações (VHS)

- **Roteiros** em `demos/*.tape`, um por funcionalidade, mais o geral
  (`overview.tape`, 20–30 s). Tamanho de terminal fixo, JetBrains Mono, tema
  escuro em truecolor, ritmo legível (digitação visível, pausas nos momentos
  importantes).
- **Ambiente isolado:** `scripts/demos.sh` compila o binário de release, monta
  um diretório com `DATABASETUI_HOME` (config, conexões, arquivos SQL de
  exemplo e o banco de `scripts/demo-db.sh`), sobe os serviços do
  `compose.yaml` que os roteiros pedem (PostgreSQL; `ssh-bastion` para o
  túnel) e roda o VHS. Nada do usuário real é lido ou escrito.
- **Saídas:** `docs/media/<nome>.gif` (README e documentação),
  `site/public/media/<nome>.webm` e `.mp4` (página inicial) e
  `docs/media/<nome>.png` (pôster e screenshots, pelo `Screenshot` do VHS). Os
  arquivos gerados são versionados.
- **Orçamento:** GIF de até ~3 MB e vídeo de até ~1,5 MB por demonstração;
  passou disso, encurta o roteiro ou reduz o tamanho.
- **Reprodutível** significa que rodar o script de novo gera as mesmas cenas,
  não arquivos idênticos byte a byte.
- Um workflow manual (`workflow_dispatch`) roda o script no GitHub e deixa as
  mídias como artefato, para regravar sem máquina local.
- Os números do `compose.yaml` (portas, senha) aparecem nas demonstrações:
  são credenciais de teste já públicas no repositório. Nenhuma credencial real
  aparece.

## 9. Integração contínua e publicação

- **O site acompanha as versões lançadas, não o `main`** (decisão do
  usuário): o comando de instalação baixa sempre a última versão lançada, e o
  site descreve só o que dá para instalar.
- Novo workflow `.github/workflows/site.yml`:
  - em PRs que tocam `docs/**`, `site/**`, `assets/**`, `README.md` ou o
    próprio workflow: build do site (com validação de links), sem publicar;
  - quando uma versão é publicada (`release: published`): build a partir da
    tag da versão e publicação no Pages (`actions/upload-pages-artifact` +
    `actions/deploy-pages`), com `pages: write` e `id-token: write` só no job
    de publicação;
  - manual (`workflow_dispatch`): publica a referência escolhida na tela do
    GitHub, para corrigir texto entre versões. `docs/RELEASING.md` explica
    quando usar: só a partir de um `main` cujo `[Unreleased]` do
    `CHANGELOG.md` não tenha funcionalidade nova (senão, esperar a próxima
    versão).
- A primeira publicação é manual, a partir do `main` logo após o merge deste
  trabalho (o `main` então é a v0.1.0 + documentação, sem funcionalidade
  nova).
- `docs/RELEASING.md` ganha o passo "conferir a publicação do site" depois de
  publicar a versão.
- O `ci.yml` do Rust não muda; os novos testes de documentação rodam no
  `cargo test` que ele já executa.
- `CHANGELOG.md`: entrada em `[Unreleased]` (seção de documentação).

**Ações externas (o usuário aprova cada uma antes):**

1. Ativar o GitHub Pages com origem "GitHub Actions" (pela API ou nas
   configurações) e rodar a primeira publicação manual depois do merge.
2. Preencher o campo "Website" do repositório com a URL do site, trocar o
   "About" pela frase principal (sem DataGrip) e, se o usuário quiser,
   tópicos.
3. Enviar `social-preview.png` em Settings → General → Social preview. Não há
   API para isso: o usuário faz pelo navegador, com instruções passo a passo.
4. Merge do PR com rebase quando o CI estiver verde (já autorizado pelo
   usuário).

## 10. Ordem de execução

Logo → arquitetura do conteúdo (páginas + testes + READMEs curtos) → site
(maquete aprovada → página inicial + documentação) → demonstrações → ligar as
mídias nas páginas e no README → publicação. Cada etapa termina com revisão.
Os pontos de aprovação do usuário são: logo refinado, maquete da página
inicial e cada ação externa.

## 11. Decisões do construtor

Ficam a critério de quem executa, dentro das regras acima:

- proporções finas do logo refinado e o desenho exato da versão ASCII;
- o texto das páginas (reorganizado do README, mais claro, sem inventar
  comportamento), os títulos de seção e as âncoras;
- a ferramenta de rasterização em `scripts/brand.sh`;
- os componentes Astro da página inicial e as animações;
- o formato do arquivo de funcionalidades (TS ou YAML);
- o tamanho do terminal e o ritmo dos roteiros VHS;
- versões exatas das dependências (as atuais estáveis, com lockfile).
