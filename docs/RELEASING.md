# Releasing DatabaseTUI

Releases are GitHub Releases built by `.github/workflows/release.yml`. A release is cut by
merging a pull request that bumps the version in `Cargo.toml`: on that push to `main`,
`.github/workflows/tag-release.yml` tags the merged commit `v<version>` and starts the
release workflow on the tag, which builds every target, attests the files, **publishes**
the release and deploys the site. No step after the merge is manual. The first release is
`v0.1.0`.

Pushing a version tag by hand still works and builds the same files, but creates a
**draft** release for a maintainer to review and publish (see
[A release by hand](#a-release-by-hand)).

## What a release contains

| Target | Runner | Notes |
|---|---|---|
| `x86_64-unknown-linux-musl` | `ubuntu-latest` | static, built with `musl-tools` |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | static, native |
| `aarch64-apple-darwin` | `macos-15-intel` | cross-compiled by Xcode's toolchain |
| `x86_64-apple-darwin` | `macos-15-intel` | native |

The Apple builds run on GitHub's Intel macOS pool: the Apple silicon pool (`macos-latest`)
often leaves a job waiting 15 minutes for a runner and then cancels it, while the Intel
pool starts at once. The Intel runners are slower, so the two Apple targets build in two
jobs side by side (about 10 minutes each). When GitHub retires its Intel macOS images, move
them back to `macos-latest` (the smoke test works on either).

- `databasetui-<target>.tar.gz` for each target, holding `databasetui-<target>/` with the
  binary, `LICENSE-MIT`, `LICENSE-APACHE`, `README.md` and `CHANGELOG.md`. The names carry
  no version, so `releases/latest/download/<file>` always points at the newest release
  (`install.sh` relies on this).
- `SHA256SUMS`: the SHA-256 of every archive and of `install.sh`.
- `install.sh`: the installer, a copy of the one in the repository at the tag.
- A signed build provenance attestation (`actions/attest-build-provenance`) for every
  archive, `SHA256SUMS` and `install.sh`, checked with
  `gh attestation verify <file> --repo brabao/DatabaseTUI --source-ref refs/tags/vX.Y.Z --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml`
  (see [SECURITY.md](../SECURITY.md#verifying-a-release-binary)).

Before packaging, each build runs `databasetui --version` and compares it with the
`Cargo.toml` version. An Apple binary for the other architecture than the runner's runs
under Rosetta when it can (x86_64 on Apple silicon); otherwise, as for the aarch64 binary
built on the Intel runner, `file` checks its architecture. The Apple silicon binary's code
runs in CI's `test (macos-arm64)`. The Linux builds must have no program
interpreter and no shared libraries (`readelf`). A last job installs from the four
archives with `install.sh` itself, so the archive names and the installer cannot drift
apart.

### The workflows' jobs

`tag-release.yml` runs on every push to `main` that touches `Cargo.toml`. Its one job,
`tag`, reads the version; if the tag `v<version>` already exists it stops there, so a
change to `Cargo.toml` without a new version releases nothing. Otherwise it checks that
`CHANGELOG.md` has the version's section, creates the tag on the pushed commit through the
API and starts "Release" on that tag (`workflow_dispatch` with `publish: true`). A tag or
release made with the workflow's `GITHUB_TOKEN` starts no other workflow on its own; a
`workflow_dispatch` does, which is why the release and the site are started that way.

`release.yml`:

1. `check-version`: reads the version from `Cargo.toml`; on a tag (a push, or a manual
   run on a tag) the tag must be `v<version>`. It also extracts the release notes (below)
   and, in a pull request, decides whether the dry run builds.
2. `build`: one job per target (`build (linux-x86_64)`, `build (linux-aarch64)`,
   `build (macos-aarch64)`, `build (macos-x86_64)`): `cargo build --release --locked`, the
   smoke test, the static check on Linux and the archive. Skipped in a pull request's dry
   run when the version is all that changed (see [Dry run](#dry-run)).
3. `checksums`: collects the archives, adds `install.sh`, writes `SHA256SUMS` and runs
   the installer against them.
4. `attest`: the provenance attestations; only when the ref is a version tag
   (`refs/tags/v*`), so pull requests and runs on a branch attest nothing.
5. `release`: only on a version tag, started with `publish` (published at once) or by a
   tag push (a draft). Creates the release with the files and the notes; a version with a
   pre-release part (`1.2.0-rc.1`) is marked as a pre-release.
6. `site`: after a release published with `publish`, unless it is a pre-release, starts
   the "Site" workflow on the tag, since a release published by `GITHUB_TOKEN` does not
   start it through its `release` event.

Every job has read-only access to the repository except these: `attest` (`id-token: write`
and `attestations: write`, to sign through Sigstore), `release` (`contents: write`, to
create the release), `site` (`actions: write`, to start the Site workflow) and, in
`tag-release.yml`, `tag` (`contents: write` and `actions: write`, to create the tag and
start the release). `retry-unacquired.yml` has `actions: write`, to re-run jobs. Values
from the event, such as the tag name, reach scripts only through environment variables.
Release builds use no cache.

### Builds that never get a runner

GitHub's macOS runners are scarce. A job that GitHub never hands a runner is cancelled
after about 15 minutes with no step ("The job was not acquired by Runner of type hosted"),
and the whole run fails at once. "Retry unacquired jobs" (`retry-unacquired.yml`) then
waits for the run to end and re-runs its failed and cancelled jobs, at most twice, unless
a job failed for real, and watches each new attempt. It starts when a CI or Release run
fails (`workflow_run`). For the release itself, `tag-release.yml` also starts it with the
Release run's id, since a run started with `GITHUB_TOKEN` may not raise `workflow_run`. A
release whose macOS build never got a runner then finishes by itself; after two misses,
re-run its failed jobs by hand.

### Release notes

`scripts/release-notes.sh <version>` prints the body of the `## [<version>]` section of
`CHANGELOG.md` and fails if the section is missing or empty. On a tag push the section of
that version is required. `tag-release.yml` checks the section before it tags, so a missing section stops the release
before anything is created. In a dry run it falls back to `## [Unreleased]`, so the step is
exercised before the first real release:

```sh
scripts/release-notes.sh Unreleased | head
```

## Steps

1. **Version.** Set `version` in `Cargo.toml` and run `cargo check` so `Cargo.lock`
   follows.
2. **Changelog.** In `CHANGELOG.md`, rename `## [Unreleased]` to `## [x.y.z] - YYYY-MM-DD`
   and add a new, empty `## [Unreleased]` above it. Check the notes:
   `scripts/release-notes.sh x.y.z`. Update the version in the docs that name it
   (`docs/*/getting-started/installation.md`).
3. **Pull request.** Open a PR with these changes. It runs the release workflow as a dry
   run (it touches `Cargo.toml`); wait for CI and the dry run to be green, then merge. A
   release PR that changes only the version skips the dry run's builds: they could not
   produce anything different, and the release builds minutes later. An urgent fix can
   carry the version bump and the changelog section in its own PR, so one PR and one CI
   run ship it.
4. **Release.** The merge does the rest: "Tag release" creates `vX.Y.Z`, "Release" builds,
   attests and publishes it, then "Site" deploys the site from the tag. From then on
   `releases/latest/download/install.sh` serves this version.
5. **Check.** In the Actions tab, the three runs are green; the Releases page has four
   archives, `SHA256SUMS` and `install.sh`, and the notes; <https://brabao.github.io/DatabaseTUI/>
   shows the new version in both languages. Optionally download one archive and run
   `gh attestation verify <file> --repo brabao/DatabaseTUI --source-ref refs/tags/vX.Y.Z --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml`.

If a run fails after the tag was created, fix the cause on `main` and start "Release" by
hand on the tag ("Run workflow", the tag as the ref, `publish` checked), as long as no
release was created yet; a wrong tag with no release can be deleted
(`git push origin :refs/tags/vX.Y.Z`) and the fix merged with the same version, which tags
again.

### A release by hand

To review the files before anyone can install them, first disable "Tag release" (Actions
→ "Tag release" → "Disable workflow"), merge the version bump, then push the tag yourself
on the merged commit of `main`, and enable the workflow again afterwards.

```sh
git switch main && git pull
git tag vX.Y.Z
git push origin vX.Y.Z
```

The tag must match `Cargo.toml` exactly, or `check-version` fails and nothing is created.
A tag pushed by hand runs the same build but creates a **draft** release: open it in the
Releases page, check the files and the notes (and the installer against them, below), then
press "Publish release". Publishing it starts the "Site" workflow through its `release`
event.

## Site

The website and its documentation live in `site/` (Astro + Starlight; how to run it is in
`site/README.md`) and render the pages of `docs/en` and `docs/pt-BR`. The site describes
what can be installed, so it follows released versions, not `main`:

- every pull request that touches `docs/`, `site/`, `assets/`, `README.md` or the workflow
  builds the site and checks its links, without deploying;
- a release deploys the site from the release's tag: "Release" starts it after publishing,
  and a release published by hand starts it through its `release` event;
- "Site" → "Run workflow" (`workflow_dispatch`) deploys the chosen ref, to fix the text
  between versions. Run it only from a `main` whose `## [Unreleased]` section in
  `CHANGELOG.md` has no new functionality; otherwise wait for the next release, or the site
  would describe something the installer does not install yet.

GitHub Pages must be set to "GitHub Actions" as its source (Settings → Pages). The
`github-pages` environment (Settings → Environments) must allow `main` and the version tags
(`v*`) to deploy, or the deployment of a release is refused by its protection rules.

## Dry run

The same workflow runs without creating a release:

- on every pull request that changes `.github/workflows/release.yml`, `install.sh`,
  `scripts/test-install.sh`, `scripts/release-notes.sh`, `Cargo.toml` or `Cargo.lock`;
- by hand, from the Actions tab: "Release" → "Run workflow" on a branch, `publish`
  unchecked (`workflow_dispatch`). A run on a branch creates no attestations: only a version tag
  is attested (a tag push, or a manual run on the tag, which must match `Cargo.toml`), so
  every attestation names a `refs/tags/v*` ref that `--source-ref` can check.

In a pull request, the builds run only when something they use changed: a dependency
(`Cargo.toml` or `Cargo.lock` beyond the package's own `version` line), one of the
workflows or the installer scripts. A release PR that changes only the version checks the
version and the notes and skips the builds.

The result is in the run's summary as workflow artifacts: one `databasetui-<name>` per
build (`linux-x86_64`, `linux-aarch64`, `macos-aarch64`, `macos-x86_64`), `release` (the four archives, `SHA256SUMS` and `install.sh`) and
`release-notes`.

## Testing the installer

Locally, without network, on Linux or macOS:

```sh
shellcheck install.sh scripts/*.sh
scripts/test-install.sh            # SH=dash or SH=bash to pick the shell
```

It builds a fake release (one archive per target, packaged like the real ones, whose
"binary" prints `databasetui 9.9.9 <target>`) and checks the install, every platform and
unknown ones, a wrong, missing or duplicated checksum, binary-mode (`*`) lines and similar
file names in `SHA256SUMS`, archives with unexpected members (extra files, links, `..`),
the missing-`curl` error, a truncated copy of the script (runs nothing), paths with spaces,
a directory that cannot be written, bad options, and that a fake `sudo` is never called. The CI runs it on Ubuntu (`install-script` job, with shellcheck) and on macOS (in the `test (macos-…)` jobs).

Against real files, such as a dry run's `release` artifact or a draft's assets downloaded
into one directory:

```sh
DATABASETUI_INSTALL_BASE_URL="file://$PWD/release" sh install.sh --to /tmp/databasetui-test
/tmp/databasetui-test/databasetui --version
```

`DATABASETUI_INSTALL_BASE_URL` accepts `https://` (a mirror) and, for tests, `file:///`
absolute paths; every URL the installer builds itself is `https://`.

## Allocator on Linux

The musl builds use [mimalloc](https://github.com/microsoft/mimalloc) as the global
allocator (`src/main.rs`, only for `target_env = "musl"`), because musl's allocator is
slow under the formatter's and the editor's allocation patterns. Measured on the
`x86_64-unknown-linux-musl` target, release profile, three runs each (medians):

| Bench | musl allocator | mimalloc |
|---|---|---|
| `format_bench`, 10,000 lines, width 120 | 77–83 ms | 38–45 ms |
| `format_bench`, width 40 | 75–82 ms | 41–44 ms |
| `format_bench`, no limit | 70–75 ms | 38–39 ms |
| `editor_bench`, per key | 42–49 µs | 39–40 µs |
| `editor_bench`, first sync of the file | 12–14 ms | 6.1–6.2 ms |

For reference, the glibc build on the same machine: 41–48 ms (width 120) and 42–49 µs
per key, so mimalloc brings the static build back to the glibc numbers.

To measure again, add the same `#[global_allocator]` lines to `tests/format_bench.rs` and
`tests/editor_bench.rs` (the benches do not link `main.rs`) and run, with and without:

```sh
rustup target add x86_64-unknown-linux-musl      # and musl-tools (apt) for the C code
cargo test --release --target x86_64-unknown-linux-musl \
  --test format_bench --test editor_bench -- --ignored --nocapture
```

## Future channels

Only GitHub Releases and `install.sh` exist today; `cargo install --locked --git
https://github.com/brabao/DatabaseTUI` builds from source. Pending, in no particular
order:

- **crates.io**: `cargo publish` of the `databasetui` crate, so `cargo install databasetui`
  and `cargo binstall` work.
- **Homebrew**: a tap (`brabao/homebrew-tap`) with a formula pointing at the macOS and
  Linux archives, updated per release.
- **AUR**: a `databasetui-bin` package built from the Linux archives.
- **`.deb` and `.rpm`** packages attached to the release (for example with `cargo-deb`
  and `cargo-generate-rpm`).
- **Package repositories**: an apt repository and a Fedora COPR, after the packages exist.

The macOS binaries are not signed or notarized by Apple. Files downloaded with `curl` are
not quarantined, so they open without a prompt; a file downloaded with a browser needs
`xattr -d com.apple.quarantine databasetui` first.
