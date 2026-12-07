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
| `scripts/check-links.mjs` | Fails if a link or `#anchor` inside the built site points nowhere |
| `src/styles/theme.css` | Starlight colours and fonts: the app's palette, dark and light |
| `src/styles/fonts.css` | Inter and JetBrains Mono, served by the site (`@fontsource`) |
| `src/route-data.ts` | The docs logo leads to the landing page of the page's language |
| `src/pages/index.astro`, `src/pages/pt-br/index.astro` | Landing pages (dark only) |
| `src/data/features.ts` | The features of the landing page, in page order, in both languages (below) |
| `src/components/landing/` | The landing page (`Landing`): `Hero`, `AiSpotlight` (the AI agent), `FeatureWall`, one `FeatureSection` per other feature, `Platforms`, `Install`; with `DemoVideo`, `Snippet`, `Terminal` (the window frame) and `CopyCommand` |
| `scripts/check-features.mjs` | Runs before `npm run build`: fails if an entry of `features.ts` is incomplete, there is not exactly one spotlight with a demo, or the hero demo is missing |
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

### Landing page features

The wall and the feature sections of the landing page are generated from
`src/data/features.ts`, one entry per feature, in page order: its anchor (`id`), the demo
of [`../demos`](../demos) that shows it (optional), its docs page (`docs`, relative to
`docs/<lang>/`, without `.md`), and its title, one-line tagline, short text and 3–5 points
in English and Portuguese (text between backticks is shown as code). To add a feature, add
an entry and, if it has one, record its demo (`scripts/demos.sh <name>`). Before every build,
`scripts/check-features.mjs` fails if an id repeats, a demo lacks
`public/media/<demo>.webm`, `.mp4` or its poster `../docs/media/<demo>.png` (served as WebP),
a docs page is missing in one language, or a text is. The facts come from the docs pages.
An entry without a demo can have a `snippet` (a short `config.toml` or shell excerpt from its
docs page, in both languages), shown in a terminal frame beside its text. The demo of the
opening is `heroDemo` in `src/i18n/landing.ts`; the other fixed texts of the page (platforms,
numbers, install) are there too, and the numbers must match the docs.

Exactly one entry has `spotlight: true` (today the AI agent, with the `ai` demo; the check
fails with none, with two, or without a demo). It gets no ordinary section: `AiSpotlight`
renders it right after the opening, with its demo large, three cards and a strip of safety
facts whose texts are `spotlight` in `src/i18n/landing.ts`, and keeps its anchor, so its wall
tile leads there. The other sections are numbered among themselves (`-- 1 / 21`).

`scripts/check-landing.mjs` serves `dist/` with `astro preview` and opens `/DatabaseTUI/` and
`/DatabaseTUI/pt-br/` with Playwright's Chromium. It fails if the page is wider than a
390 px phone; if a `<video>` lacks its poster, its WebM or MP4 source or its `controls` (the
markup keeps them, so a demo can be played without JavaScript or when autoplay is refused); if
a demo on screen does not play, or with reduced motion one does; if a feature has no section
`#<id>` or no wall link to it, or an id repeats; if the spotlight's section is not right after
the opening or has no video; or if a page has the wrong `lang` or a text of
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
