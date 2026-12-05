# Brand assets

The SVG files are the sources. The PNG and ICO files are generated from them by
`scripts/brand.sh` and committed, so the site and the repository can use them
directly.

| File | Use |
|---|---|
| `logo.svg` | App icon: the mark on the rounded dark tile (`#13151b`) |
| `logo-mark.svg` | The mark alone, transparent background, for dark backgrounds |
| `logo-mark-light.svg` | The mark alone, for light backgrounds (light theme colours) |
| `logo-wordmark.svg` | Mark + "DatabaseTUI", for dark backgrounds (site header, README) |
| `logo-wordmark-light.svg` | Mark + "DatabaseTUI", for light backgrounds |
| `favicon.svg` | Site favicon, drawn for 16 px (thick strokes, no glow) |
| `favicon.ico` | Fallback favicon, 16, 32 and 48 px (generated) |
| `apple-touch-icon.png` | 180×180 home-screen icon, from `logo.svg` (generated) |
| `social-preview.png` | 1280×640 GitHub social preview and Open Graph image (generated) |
| `logo.txt` | ASCII logo for terminals: a large version, a blank line, a small one (3 lines) |

## Colours

| | Dark | Light |
|---|---|---|
| Cylinder (gradient) | `#56b6c2` → `#7aa2f7` | `#0e7490` → `#0550ae` |
| Prompt `>` / "Database" | `#d0d4dc` | `#24292f` |
| Cursor `_` | `#9ece6a` | `#1a7f37` |
| "TUI" | `#56b6c2` | `#0e7490` |

The wordmark text is JetBrains Mono Bold converted to outlines, so the SVGs
contain no `<text>` and need no font. Each SVG prefixes its element ids
(`dtui-…`), so several can be inlined in the same page.

## Regenerating

After changing an SVG, run:

```bash
scripts/brand.sh
```

It needs Node with Playwright and its Chromium (`npm i -g playwright && npx
playwright install chromium`), ImageMagick (`convert`) and the Inter font
installed. The output is deterministic: a second run changes nothing.

If the wordmark text ever changes, outline it again from JetBrains Mono Bold
(for example with `fontTools`' `SVGPathPen`, or Inkscape's *Object to Path*)
and keep the same layout: mark 92 units tall, text at 76 units with its cap
height centred on the mark.
