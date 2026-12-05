# DatabaseTUI site

The website and documentation at <https://brabao.github.io/DatabaseTUI/>, built with
[Astro](https://astro.build) and [Starlight](https://starlight.astro.build). The
documentation pages are **not** in this folder: they are the Markdown files in
[`../docs/en`](../docs/en) and [`../docs/pt-BR`](../docs/pt-BR), read in place, so they work
the same on GitHub and on the site. Edit them there.

## Running

Needs Node 22 or newer.

```bash
cd site
npm ci
npm run dev        # http://localhost:4321/DatabaseTUI/, reloads on changes
npm run build      # the static site in dist/
npm run check      # unit tests, then every internal link of dist/ (run after build)
npm run preview    # serves dist/ as GitHub Pages would
```

`npx astro telemetry disable` (or `ASTRO_TELEMETRY_DISABLED=1`) turns off Astro's
anonymous telemetry; the CI sets the variable.

## How it fits together

| Path | What |
|---|---|
| `astro.config.mjs` | Site URL and base (`/DatabaseTUI`), languages, sidebar, logo, favicons, Open Graph image |
| `src/content.config.ts` | The docs collection: `../docs/{en,pt-BR}/**/*.md` with Astro's `glob` loader |
| `plugins/rel-md-links.mjs` | Rehype plugin: relative `.md` links become site URLs (below) |
| `scripts/check-links.mjs` | Fails if a link or `#anchor` inside the built site points nowhere |
| `src/styles/theme.css` | Starlight colours and fonts: the app's palette, dark and light |
| `src/styles/fonts.css` | Inter and JetBrains Mono, served by the site (`@fontsource`) |
| `src/route-data.ts` | The docs logo leads to the landing page of the page's language |
| `src/pages/index.astro`, `src/pages/pt-br/index.astro` | Landing pages (dark only) |
| `src/layouts/Landing.astro`, `src/components/SiteHeader.astro`, `SiteFooter.astro` | Layout, header and footer of the pages outside the docs |
| `src/i18n.ts` | Strings and links of those pages in both languages |
| `src/content/i18n/pt-BR.json` | Adjustments to Starlight's Portuguese interface strings |
| `public/` | Favicons and `social-preview.png`, copies of `../assets/brand` |

### Languages and URLs

English is the default. The Portuguese pages come from `docs/pt-BR`, but the loader
lowercases ids, so their URLs and the locale key are `pt-br`:
`/DatabaseTUI/en/guides/ssh-tunnels/` and `/DatabaseTUI/pt-br/guides/ssh-tunnels/`. The
landing pages are `/DatabaseTUI/` and `/DatabaseTUI/pt-br/`. Page labels in the sidebar are
the pages' `title`s; group labels are translated in `astro.config.mjs`. A new page in
`docs/` needs an entry in the sidebar there; the build fails until it has one.

### Links between pages

Pages link to each other with relative `.md` paths, as GitHub expects
(`../reference/shortcuts.md#global`). `plugins/rel-md-links.mjs` rewrites them at build
time to `/DatabaseTUI/en/reference/shortcuts/#global`; a `.md` outside `docs/` (such as
`../../../SECURITY.md`) becomes its GitHub URL. Images such as `../../media/x.gif` are
handled by Astro. After the build, `npm run check` resolves every internal `href` and `src`
against `dist/`, including `#anchors`, so a broken link fails the CI.

### Brand files

The logos in the header and footer are imported from `../assets/brand` directly. The files
served as they are (`favicon.svg`, `favicon.ico`, `apple-touch-icon.png`,
`social-preview.png`) are copied to `public/` by `scripts/brand.sh`; a test in
`npm run check` fails if a copy differs from its source.

## Publishing

`.github/workflows/site.yml` builds and checks the site on pull requests, and deploys it to
GitHub Pages when a release is published (or by hand). See "Site" in
[`docs/RELEASING.md`](../docs/RELEASING.md).
