# SDD ledger — plan: docs/superpowers/plans/2026-12-05-identidade-site-docs.md
Spec: docs/superpowers/specs/2026-12-05-identidade-site-docs-design.md
Branch: ccr-404fb1c2-u60a0h (not main; user-designated work branch)

## Pre-flight scan
| Tasks | Shared | Finding |
|---|---|---|
| T1↔T8 | scripts/brand.sh, assets/brand → site/public | T8 extends brand.sh to copy favicons; consistent |
| T2↔T3–T6 | placeholder pages ("em construção") | T2/T4 may create placeholders, later tasks overwrite; T6 step 2 removes leftovers; consistent |
| T2 | pages_are_plain_markdown | must ignore inline code (`<Enter>` style tokens) — Ruling below |
| T2↔T7 | README.md links | T2 link test runs on OLD README too; old anchors must resolve — fix in T2 if not |
| T7↔T12 | README GIF line | commented in T7, activated in T12; consistent |
| T9↔T10/T12 | demo names | fixed list in T9 Interfaces; consistent |
| T8↔T10/T11 | SiteHeader/SiteFooter, npm run check | consistent |
| T1 | step 6 user approval mid-task | Ruling below |
| T1..T13 self | each task's tests vs files | no contradictions found |

Ruling: pages_are_plain_markdown ignores inline code spans and fenced blocks — table cells hold key tokens like `<Esc>` — cost if wrong: false failures, cheap to fix.
Ruling: Task 1 implementer commits before user approval; revisions after user feedback are follow-up commits on the same task — cost if wrong: an extra commit.
Ruling: user-approval checkpoints (T1 step 6, T10 step 5) are a stop-and-ask (product decision explicitly reserved by user in spec §10).
Task 1: dispatched (base 26bf718, implementer opus)
Task 1: implemented 47d0ac1, review Approved (minors noted: touch-icon regex, Inter check, magick, small ASCII crude); awaiting user approval (step 6)
Task 1: complete (commits 26bf718..47d0ac1, review clean; user approved logo 2026-12-05)
Ruling: small ASCII logo kept as delivered — user approved the sheet as a whole without asking for changes — cost if wrong: a later tweak.
Task 2: dispatched (base 47d0ac1, implementer sonnet)
Task 2: implemented 25d6c7d; review dispatched (sonnet)
Task 2: complete (commits 47d0ac1..25d6c7d, review clean; minors: frontmatter colon-less lines, heading parity levels-only)
Task 3: dispatched (base 25d6c7d, sonnet)
Task 3: implemented 28ffe05; note: pages mention unwritten guides as plain text → Tasks 4-6 must link them (carry in dispatch)
Task 3: complete (commits 25d6c7d..28ffe05, review clean)
Carry→Task 6: snippets sentences '(f shows it under "all" entries)' and 'Descriptions of the built-ins are translated when databasetui starts…' must land in guides/autocomplete-snippets.md; completion keyword_case preserve semantics could be explained.
Task 4: dispatched (base 28ffe05, sonnet)
Task 4: implemented a733ecb (DONE_WITH_CONCERNS)
Carry→Tasks 5-6: FAQ links to guides lack #anchors — add them when writing guides (both langs).
Ruling: files-and-data Windows paths stay — plan Task 3 step 4 mandates it (where the program writes; nothing claims support) — cost if wrong: one sentence.
Task 4: review Needs fixes (Important: FAQ "every action has a key" unsupported) → fix round 1 sent to implementer
Task 4: minor (deferred): installation.md Termux "does not put that folder in PATH" claim unsupported by code — reword to "if not in PATH"
Task 4: minor (deferred): FAQ "Where are my files?" gives Linux paths only — add "on Linux"
Task 4: fix round 1/5 (1 addressed, 0 open — FAQ every-action claim; commits a733ecb..c5b8da9)
Task 4: minor (deferred): FAQ fixed paragraph is one overlong line
Task 4: complete (commits 28ffe05..c5b8da9, review clean after round 1)
Task 5: dispatched (base c5b8da9, sonnet)
Task 5: implemented 6bbc232
Task 5: complete (commits c5b8da9..6bbc232, review clean)
Task 5: minor (deferred): pt-BR connections.md summary says "painel Databases" vs body "painel Bancos"
Task 6: dispatched (base 6bbc232, sonnet)
Task 6: implemented 4b775a6 (DONE_WITH_CONCERNS: 37 limitation bullets, extra group, Neovim→vim, new short texts)
Task 6: complete (commits 6bbc232..4b775a6, review clean)
Task 6: minor (deferred): stray space before period in autocomplete-snippets.md:63 (en) / :64 (pt-BR)
Task 6: minor (deferred): limitations.md description "does not do yet" — drop "yet"
Task 7: dispatched (base 4b775a6, opus)
Task 7: implemented 8b9a43b (DONE_WITH_CONCERNS: links() skips HTML comments; ARCHITECTURE.md repointed; alias sentence in overview)
Task 7: complete (commits 4b775a6..8b9a43b, review clean)
Task 7: minor (deferred): README First steps "In the Databases panel (F2)" — F2 toggles; reword "Focus … with F2"
Task 7: minor (deferred): SECURITY.md still says "early development"
Task 8: dispatched (base 8b9a43b, opus)
Task 8: implemented 7828364 (DONE_WITH_CONCERNS)
Carry→Task 13: github-pages environment needs a deployment tag rule v* (plus Pages source = GitHub Actions) — external action, ask user
Task 8: complete (commits 8b9a43b..7828364, review clean)
Task 8: minor (deferred): rel-md-links.test.mjs comment says `node --test plugins/`; add non-ASCII hash + deep-nesting plugin test case
Task 9: dispatched (base 7828364, opus)
Session pause 2026-12-06: Task 9 in progress (implementer running; demos/ untracked at pause). Resume: check git log for a 'feat(demos)' commit; if absent, re-dispatch Task 9 from brief.
Task 9: implemented 58288dc (DONE_WITH_CONCERNS: ssh demo recorded with local Ubuntu stand-in bastion (Alpine CDN blocked); demos/keys.py pty wrapper; app quirks visible: 'existHINT' missing space, '1 rows' — report to user as app bugs, out of scope)
Task 9: complete (commits 7828364..58288dc, review clean)
Ruling: ssh-tunnel demo recorded against local stand-in bastion is accepted — script targets real compose ssh-bastion; Alpine CDN is blocked here; demos.yml can re-record on GitHub — cost if wrong: one re-recording.
Task 9: minor (deferred): demos README note on seed dropping schema shop; compose --status floor; wall-clock visible in output/mouse demos
Task 10: dispatched (base c9875cd, opus) — stops at mockup for user approval (re-dispatched after worker restart)
Task 10: implemented 4e1b8ba (DONE_WITH_CONCERNS: Node >=22.18; extras: Rust badge, tilt animation, point tiles; SiteHeader mobile change)
Task 10: review Approved; awaiting user approval of mockup (step 5)
Task 10: minor (deferred → Task 11): DemoVideo should render controls until playback starts (play() rejected/no-JS); check overview hero webm/mp4 in check-features; Task 11 must remove the ssh-tunnel-only filter so tiles link to /#id
Task 10: complete (commits c9875cd..4e1b8ba, review clean; user approved mockup as is, incl. extras)
Task 11: dispatched (base 720323f, opus)
Ruling: Task 10 deferred minors (DemoVideo controls fallback, overview video check, filter removal) are carried into Task 11 — it owns those components — cost if wrong: small extra scope.
Task 11: implemented 098804a (DONE_WITH_CONCERNS: snippet field; install topic 3x (kept — user approved mockup with install tile); playwright devDep 1.63.0 in CI)
Task 11: complete (commits 720323f..098804a, review clean)
Task 11: minor (deferred): check-landing autoplay assertion may flake in CI headless Chromium (codecs) — consider relaxing; install topic appears 3x (kept)
Task 12: dispatched (base 098804a, sonnet)
Task 12: implemented fe43d43 (note: some GIFs pass through as GIF bytes named .webp)
Task 12: complete (commits 098804a..fe43d43, review clean)
Task 12: minor (deferred): 13 GIFs shipped as GIF bytes under .webp names (consider passthrough image service for GIFs, but landing posters rely on PNG→WebP); site/README.md long line
Task 13 step 1: cargo fmt/clippy clean; cargo test 1668/0 twice (an earlier run had 1-2 timeouts in app_flow under load — flaky, untouched code); site build+check green; grep clean (SVG path hits only)
Task 13: final whole-branch review dispatched (opus, range 82e2a97..fe43d43)
Session resume 2026-12-06: final whole-branch review re-dispatched (opus, range 82e2a97..224776c) after previous session ran out of tokens
Task 13: final review Ready to merge: Yes (0 critical, 0 important). Fixed minors: site.yml skips pre-releases; no-other-tool test covers site/src/data/features.ts and site/src/i18n/landing.ts; og:locale en_US/pt_BR; demo_db comment.
Task 13: minor (deferred): action majors (setup-node v4, upload-pages-artifact v3, deploy-pages v4, upload-artifact v4); DemoVideo has no pause while autoplaying (WCAG 2.2.2); README links docs/ relative, broken inside release tarball; vhs-action install-fonts unverified; 404 canonical → EN home
Task 13: PR #9 opened (https://github.com/brabao/DatabaseTUI/pull/9); waiting for CI, then rebase merge; then external steps (ask user each)
Task 13: PR #9 merged (rebase, d09818d); site deployed from main (https://brabao.github.io/DatabaseTUI/). User set About, Pages env rule and social preview by hand (repo settings API blocked by session proxy); topics did not save.
Follow-up: minors fixed — action majors (setup-node v7, upload-pages-artifact v5, deploy-pages v5, upload-artifact v7); DemoVideo pause button + check; README docs note for release archives; F2 wording; Termux PATH; FAQ "On Linux"; pt-BR "painel Bancos"; stray spaces; limitations "yet"; SECURITY.md. vhs-action provides JetBrains Mono by default (no change). Still deferred: 404 canonical, rel-md-links test cases, demos README notes, check-landing autoplay flake, GIF bytes under .webp names.
