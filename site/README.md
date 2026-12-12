# DatabaseTUI site

The website and documentation at <https://brabao.github.io/DatabaseTUI/>, built with
[Astro](https://astro.build) and [Starlight](https://starlight.astro.build). The
documentation pages are **not** in this folder: they are the Markdown files in
[`../docs/en`](../docs/en) and [`../docs/pt-BR`](../docs/pt-BR), read in place, so they work
the same on GitHub and on the site. Edit them there.

## Running

Needs Node 22.18 or newer (it loads `src/data/features.ts` as it is).

```bash
cd site
npm ci
npm run dev        # http://localhost:4321/DatabaseTUI/, reloads on changes
npm run build      # the static site in dist/ (checks src/data/features.ts first)
npm run check      # unit tests, every internal link of dist/, the landing pages in a browser (after build)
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
| `plugins/heading-copy-links.mjs`, `src/scripts/copy-link.js` | The # link and the "copy link" button beside every heading of the docs (below) |
| `scripts/check-links.mjs` | Fails if a link or `#anchor` inside the built site points nowhere |
| `src/styles/theme.css` | Starlight colours and fonts: the app's palette, dark and light |
| `src/styles/fonts.css` | Inter and JetBrains Mono, served by the site (`@fontsource`) |
| `src/route-data.ts` | The docs logo leads to the landing page of the page's language |
| `src/pages/index.astro`, `src/pages/pt-br/index.astro` | Landing pages (dark only) |
| `src/data/features.ts` | The features of the landing page, in page order, in both languages (below) |
| `src/components/landing/` | The landing page (`Landing`): `Hero`, one `FeatureSection` per feature, `Platforms`, `Install`; with `DemoVideo`, `Snippet`, `Terminal` (the window frame) and `CopyCommand` |
| `scripts/check-features.mjs` | Runs before `npm run build`: fails if an entry of `features.ts` is incomplete or the hero demo is missing |
| `scripts/check-landing.mjs` | Part of `npm run check`: opens the built landing pages in Chromium (below) |
| `src/layouts/Landing.astro`, `src/components/SiteHeader.astro`, `SiteFooter.astro` | Layout, header and footer of the pages outside the docs |
| `src/i18n.ts`, `src/i18n/landing.ts` | Strings and links of those pages in both languages |
| `src/content/i18n/pt-BR.json` | Adjustments to Starlight's Portuguese interface strings |
| `public/` | Favicons and `social-preview.png`, copies of `../assets/brand`; `media/`, the demo videos |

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
handled by Astro, which keeps them animated: it re-encodes a GIF as an animated WebP, or, when
that would be larger, ships the original GIF bytes under a `.webp` name (browsers sniff the
format, so both play). No extra configuration is needed. After the build, `npm run check` resolves every internal `href` and `src`
against `dist/`, including `#anchors`, so a broken link fails the CI.

### Section links

Every heading of a docs page (`##`, `###`...) can be shared: hovering it shows a # link to the
section and a button that copies its full URL, for example
`https://brabao.github.io/DatabaseTUI/pt-br/guides/connections/#senhas`; on a touch screen
both are always shown. The anchor (`#senhas`) is the heading's id, made from its text by
Astro with the same rules as GitHub, so the same `#anchor` also works on the `.md` file on
GitHub and in links between pages.

`plugins/heading-copy-links.mjs` writes the markup at build time, after `rehypeHeadingIds`
in `astro.config.mjs`: the heading, the # link and the button in a `sl-heading-wrapper`, the
markup of Starlight's own heading links, so Starlight's CSS lays them out (the button's style
is at the end of `src/styles/theme.css`). Starlight's plugin is not used because it only
handles pages under `src/content/docs` and picks the language from that path; ours labels the
pages of `docs/pt-BR` in Portuguese for screen readers. `src/scripts/copy-link.js`, inlined
in the `<head>` of every docs page, copies the URL when the button is clicked and shows a
tick for a moment.

Nothing has to be done for a new heading: it gets its link and button on its own. Renaming a
heading changes its anchor, though, and a link someone already shared then lands at the top
of the page: keep headings stable, and when one must change, update the links to it (`npm run
check` finds the broken ones inside the site, not those shared elsewhere).

Astro keeps the rendered pages between builds, in `.astro/` and `node_modules/.astro/`, and
does not notice a change to a Markdown plugin: after editing one, run `rm -rf .astro
node_modules/.astro dist` before `npm run build`.

### Landing page features

The feature sections of the landing page are generated from `src/data/features.ts`, one
entry per feature, in page order (the first, today the AI agent, comes right after the
opening; the sections are numbered `-- 1 / 21`): its anchor (`id`), the demo
of [`../demos`](../demos) that shows it (optional), its docs page (`docs`, relative to
`docs/<lang>/`, without `.md`), and its title, short text and 3–5 points
in English and Portuguese (text between backticks is shown as code). To add a feature, add
an entry and, if it has one, record its demo (`scripts/demos.sh <name>`). Before every build,
`scripts/check-features.mjs` fails if an id repeats, a demo lacks
`public/media/<demo>.webm`, `.mp4` or its poster `../docs/media/<demo>.png` (served as WebP),
a docs page is missing in one language, or a text is. The facts come from the docs pages.
An entry without a demo can have a `snippet` (a short `config.toml` or shell excerpt from its
docs page, in both languages), shown in a terminal frame beside its text. The demo of the
opening is `heroDemo` in `src/i18n/landing.ts`; the other fixed texts of the page (platforms,
numbers, install) are there too, and the numbers must match the docs.

`scripts/check-landing.mjs` serves `dist/` with `astro preview` and opens `/DatabaseTUI/` and
`/DatabaseTUI/pt-br/` with Playwright's Chromium. It fails if the page is wider than a
390 px phone; if a `<video>` lacks its poster, its WebM or MP4 source or its `controls` (the
markup keeps them, so a demo can be played without JavaScript or when autoplay is refused); if
a demo on screen does not play, or with reduced motion one does; if the feature sections are
not those of `features.ts` in its order, the first right after the opening, or an id
repeats; or if a page has the wrong `lang` or a text of
the other language. Playwright is a pinned devDependency; the first time, install its browser
with `npx playwright install chromium` (the CI runs `npx playwright install --with-deps
chromium`).

### Brand files

The logos in the header and footer are imported from `../assets/brand` directly. The files
served as they are (`favicon.svg`, `favicon.ico`, `apple-touch-icon.png`,
`social-preview.png`) are copied to `public/` by `scripts/brand.sh`; a test in
`npm run check` fails if a copy differs from its source.

## Publishing

`.github/workflows/site.yml` builds and checks the site on pull requests, and deploys it to
GitHub Pages when a release is published (or by hand). See "Site" in
[`docs/RELEASING.md`](../docs/RELEASING.md).
