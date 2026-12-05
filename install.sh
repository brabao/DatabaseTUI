#!/bin/sh
# Installs the databasetui binary from a GitHub release.
#
#   curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.1.0 --to ~/bin
#
# It downloads databasetui-<target>.tar.gz and SHA256SUMS over HTTPS with curl,
# checks the archive's SHA-256, and copies the binary into one directory
# (~/.local/bin by default). It never uses sudo and writes nothing outside that
# directory and a temporary one it removes on exit. Run it with --help for the
# options.
#
# Everything runs from `main`, called on the last line: a download cut short
# defines some functions and runs nothing.

set -eu

REPO_URL="https://github.com/brabao/DatabaseTUI"
BIN="databasetui"
SECURITY_URL="$REPO_URL/blob/main/SECURITY.md#verifying-a-release-binary"

usage() {
    cat <<'EOF'
Install databasetui from a GitHub release.

Usage: install.sh [--version vX.Y.Z] [--to DIR]
       curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- [OPTIONS]

Options:
  --version vX.Y.Z  Install this release instead of the latest one
  --to DIR          Install into DIR (created if missing)
  -h, --help        Print this help

Environment:
  DATABASETUI_INSTALL_DIR       Install directory when --to is not given
                                (default: ~/.local/bin)
  DATABASETUI_INSTALL_BASE_URL  Download from this URL instead of the GitHub
                                release (a mirror; must be https://). It must hold
                                databasetui-<target>.tar.gz and SHA256SUMS.

Supported platforms: Linux x86_64 and aarch64 (static musl builds), macOS
arm64 and x86_64. Needs curl (HTTPS only, no redirects to plain HTTP),
sha256sum or shasum, tar and mktemp.

The archive's SHA-256 is checked against SHA256SUMS from the same release.
That catches a corrupted or truncated download; it does not prove who built
the file. To check that, verify the archive's build provenance with the GitHub
CLI (vX.Y.Z is the release you installed):

  gh attestation verify databasetui-<target>.tar.gz --repo brabao/DatabaseTUI \
    --source-ref refs/tags/vX.Y.Z \
    --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml

This script never uses sudo. If the directory is not writable, choose another
one with --to.

Uninstall: delete the binary (rm ~/.local/bin/databasetui, or the one in the
directory you chose). Your settings, connections and SQL files stay in the
folders listed by `databasetui --help`; delete them too to remove everything.
EOF
}

say() {
    printf 'databasetui install: %s\n' "$*" >&2
}

die() {
    say "error: $*"
    exit 1
}

need_value() {
    # $1 option, $2 number of arguments left (including the option), $3 the
    # value when there is one. An empty value counts as a missing one.
    if [ "$2" -lt 2 ] || [ -z "${3:-}" ]; then
        die "$1 needs a value (see --help)"
    fi
}

# Set by main; cleanup removes whatever exists when the script exits.
tmp=""
staged=""
cleanup() {
    if [ -n "$staged" ]; then
        rm -f -- "$staged"
    fi
    if [ -n "$tmp" ]; then
        rm -rf -- "$tmp"
    fi
}

fetch() {
    # $1 file name in the release, $2 destination path.
    url="$base/$1"
    case "$fetcher" in
        file)
            local_path=${url#file://}
            [ -f "$local_path" ] || die "not found: $url"
            cp -- "$local_path" "$2"
            ;;
        curl)
            # --proto '=https' also refuses a redirect to anything but https://.
            curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$url" ||
                die "download failed: $url"
            ;;
    esac
}

sha256_of() {
    case "$hasher" in
        sha256sum) sha256sum -- "$1" ;;
        shasum) shasum -a 256 -- "$1" ;;
    esac
}

# check_archive_members ARCHIVE PREFIX: the archive must hold exactly the
# files of a release package under PREFIX/ (each at most once, the binary
# included) and nothing else: no absolute paths, no `..`, no extra entries.
check_archive_members() {
    tar -tzf "$1" >"$tmp/members" 2>/dev/null || die "cannot read $archive"
    awk -v prefix="$2" -v bin="$BIN" '
        BEGIN {
            ok[prefix] = 1
            ok[prefix "/"] = 1
            ok[prefix "/" bin] = 1
            ok[prefix "/LICENSE-MIT"] = 1
            ok[prefix "/LICENSE-APACHE"] = 1
            ok[prefix "/README.md"] = 1
            ok[prefix "/CHANGELOG.md"] = 1
        }
        !($0 in ok) { bad = 1; exit }
        seen[$0]++ { bad = 1; exit }
        END { exit (bad || !((prefix "/" bin) in seen)) }
    ' "$tmp/members" ||
        die "$archive does not hold exactly the expected files under $2/; nothing was installed"
    # Only regular files and directories: the long listing (GNU tar and bsdtar
    # alike) starts each line with the mode, `l` for a symlink, `h` for a hard
    # link.
    tar -tvzf "$1" >"$tmp/types" 2>/dev/null || die "cannot read $archive"
    awk '!/^[-d]/ { bad = 1 } END { exit bad }' "$tmp/types" ||
        die "$archive does not hold exactly the expected files under $2/ (links are refused); nothing was installed"
}

main() {
    version=""
    dir=""
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version)
                need_value "$1" "$#" "${2:-}"
                version=$2
                shift 2
                ;;
            --version=*)
                version=${1#--version=}
                need_value --version 2 "$version"
                shift
                ;;
            --to)
                need_value "$1" "$#" "${2:-}"
                dir=$2
                shift 2
                ;;
            --to=*)
                dir=${1#--to=}
                need_value --to 2 "$dir"
                shift
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *)
                die "unknown option: $1 (see --help)"
                ;;
        esac
    done

    # --- Version -------------------------------------------------------------

    if [ -n "$version" ]; then
        case "$version" in
            [0-9]*) version="v$version" ;;
        esac
        # A release tag only: it becomes part of the download URL.
        case "$version" in
            *[!A-Za-z0-9.+-]*) die "invalid version: $version (expected something like v0.1.0)" ;;
            v[0-9]*.[0-9]*.[0-9]*) ;;
            *) die "invalid version: $version (expected something like v0.1.0)" ;;
        esac
    fi

    # --- Platform ------------------------------------------------------------

    os=$(uname -s)
    arch=$(uname -m)
    target=""
    case "$os" in
        Linux)
            case "$arch" in
                x86_64) target="x86_64-unknown-linux-musl" ;;
                aarch64 | arm64) target="aarch64-unknown-linux-musl" ;;
            esac
            ;;
        Darwin)
            case "$arch" in
                arm64) target="aarch64-apple-darwin" ;;
                x86_64)
                    # A shell running under Rosetta on Apple silicon reports
                    # x86_64; the native build is the better choice there.
                    if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = "1" ]; then
                        target="aarch64-apple-darwin"
                    else
                        target="x86_64-apple-darwin"
                    fi
                    ;;
            esac
            ;;
    esac
    if [ -z "$target" ]; then
        die "unsupported platform: $os $arch. Prebuilt binaries exist for Linux x86_64/aarch64 and macOS arm64/x86_64; elsewhere, build from source: cargo install --locked --git $REPO_URL"
    fi

    archive="$BIN-$target.tar.gz"

    # --- Download source -----------------------------------------------------

    # file:// is accepted only from DATABASETUI_INSTALL_BASE_URL (the
    # installer's own tests use it); every URL this script builds is https://.
    if [ -n "${DATABASETUI_INSTALL_BASE_URL:-}" ]; then
        base=${DATABASETUI_INSTALL_BASE_URL%/}
        case "$base" in
            https://* | file:///*) ;;
            *) die "DATABASETUI_INSTALL_BASE_URL must start with https:// (or file:/// for tests): $base" ;;
        esac
        if [ -n "$version" ]; then
            say "note: --version is ignored when DATABASETUI_INSTALL_BASE_URL is set"
        fi
    elif [ -n "$version" ]; then
        base="$REPO_URL/releases/download/$version"
    else
        base="$REPO_URL/releases/latest/download"
    fi

    # --- Tools (checked before anything is downloaded) -----------------------

    case "$base" in
        file://*) fetcher="file" ;;
        *)
            # Only curl: it can refuse a redirect from HTTPS to plain HTTP,
            # which wget cannot be told to do for a single download.
            command -v curl >/dev/null 2>&1 ||
                die "curl is needed to download databasetui; nothing was installed. Install curl, or download $archive and SHA256SUMS from $REPO_URL/releases by hand and check them as described in $SECURITY_URL"
            fetcher="curl"
            ;;
    esac

    if command -v sha256sum >/dev/null 2>&1; then
        hasher="sha256sum"
    elif command -v shasum >/dev/null 2>&1; then
        hasher="shasum"
    else
        die "sha256sum or shasum is needed to verify the download; nothing was installed"
    fi

    for tool in tar mktemp; do
        command -v "$tool" >/dev/null 2>&1 || die "$tool is needed to install databasetui"
    done

    # --- Install directory ---------------------------------------------------

    if [ -z "$dir" ]; then
        dir=${DATABASETUI_INSTALL_DIR:-}
    fi
    if [ -z "$dir" ]; then
        [ -n "${HOME:-}" ] || die "HOME is not set; choose a directory with --to DIR"
        dir="$HOME/.local/bin"
    fi
    # `--to=~/bin` reaches the script with the tilde unexpanded.
    case "$dir" in
        \~) dir=${HOME:?HOME is not set} ;;
        \~/*) dir="${HOME:?HOME is not set}/${dir#\~/}" ;;
    esac
    case "$dir" in
        /*) ;;
        *) dir="$(pwd)/$dir" ;;
    esac
    dir=${dir%/}
    [ -n "$dir" ] || dir="/"
    dest="$dir/$BIN"

    if ! mkdir -p -- "$dir" 2>/dev/null || [ ! -d "$dir" ]; then
        die "cannot create $dir. Choose a directory you own with --to DIR (this script never uses sudo)"
    fi
    if [ ! -w "$dir" ]; then
        die "$dir is not writable. Choose a directory you own with --to DIR (this script never uses sudo)"
    fi
    if [ -d "$dest" ]; then
        die "$dest is a directory; remove it or choose another directory with --to DIR"
    fi

    # --- Work in a temporary directory ---------------------------------------

    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP

    tmp=$(mktemp -d "${TMPDIR:-/tmp}/databasetui-install.XXXXXX") ||
        die "cannot create a temporary directory"

    say "downloading $archive from $base"
    fetch "$archive" "$tmp/$archive"
    fetch "SHA256SUMS" "$tmp/SHA256SUMS"

    # The one line for exactly this file name: "<hash>  <name>" (text mode) or
    # "<hash> *<name>" (binary mode). Similar names do not count, and two
    # lines for the name are refused.
    expected=$(awk -v name="$archive" '
        { file = $2; sub(/^\*/, "", file) }
        NF == 2 && file == name { n++; hash = tolower($1) }
        END { if (n == 1) print hash }
    ' "$tmp/SHA256SUMS")
    case "$expected" in
        "" | *[!0-9a-f]*) die "SHA256SUMS has no valid line for $archive; nothing was installed" ;;
    esac
    if [ "${#expected}" -ne 64 ]; then
        die "SHA256SUMS has no valid line for $archive; nothing was installed"
    fi
    actual=$(sha256_of "$tmp/$archive" | awk '{ print tolower($1) }')
    if [ "$actual" != "$expected" ]; then
        die "checksum mismatch for $archive (expected $expected, got $actual); nothing was installed"
    fi
    say "checksum OK"

    # Defence in depth (the checksum already vouches for the file): list the
    # archive first, then extract only the binary and refuse symlinks.
    check_archive_members "$tmp/$archive" "$BIN-$target"
    mkdir "$tmp/x"
    tar -xzf "$tmp/$archive" -C "$tmp/x" "$BIN-$target/$BIN" ||
        die "cannot extract $archive"
    src="$tmp/x/$BIN-$target/$BIN"
    if [ -L "$tmp/x/$BIN-$target" ] || [ ! -d "$tmp/x/$BIN-$target" ] ||
        [ -L "$src" ] || [ ! -f "$src" ]; then
        die "$archive does not contain the file $BIN-$target/$BIN"
    fi

    # Copy next to the destination under a temporary name, then rename it: the
    # destination is never a half-written file, and a running copy keeps
    # working. mktemp picks an unpredictable name; cleanup removes it on failure.
    staged=$(mktemp "$dir/.$BIN.XXXXXX") || die "cannot write to $dir"
    cp -P -- "$src" "$staged" || die "cannot write to $dir"
    chmod 755 "$staged" || die "cannot set the permissions of $staged"
    mv -f -- "$staged" "$dest" || die "cannot write $dest"
    staged=""

    if installed=$("$dest" --version 2>/dev/null); then
        say "installed $installed to $dest"
    else
        say "installed $dest (it did not run here; check the platform)"
    fi

    case ":${PATH:-}:" in
        *":$dir:"*) ;;
        *)
            say "$dir is not in your PATH. Add this line to your shell's startup file"
            say "(~/.profile, ~/.bashrc or ~/.zshrc), then open a new terminal:"
            say "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
}

main "$@"
