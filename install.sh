#!/bin/sh
# Installs the databasetui binary from a GitHub release.
#
#   curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.1.0 --to ~/bin
#
# It downloads databasetui-<target>.tar.gz and SHA256SUMS over HTTPS, checks the
# archive's SHA-256, and copies the binary into one directory (~/.local/bin by
# default). It never uses sudo and writes nothing outside that directory and a
# temporary one it removes on exit. Run it with --help for the options.

set -eu

REPO_URL="https://github.com/brabao/DatabaseTUI"
BIN="databasetui"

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
arm64 and x86_64.

The archive's SHA-256 is checked against SHA256SUMS from the same release.
That catches a corrupted or truncated download; it does not prove who built
the file. To check that, verify the archive's build provenance with the GitHub
CLI:

  gh attestation verify databasetui-<target>.tar.gz --repo brabao/DatabaseTUI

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
    # $1 option, $2 number of arguments left (including the option).
    if [ "$2" -lt 2 ]; then
        die "$1 needs a value (see --help)"
    fi
}

version=""
dir=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            need_value "$1" "$#"
            version=$2
            shift 2
            ;;
        --version=*)
            version=${1#--version=}
            shift
            ;;
        --to)
            need_value "$1" "$#"
            dir=$2
            shift 2
            ;;
        --to=*)
            dir=${1#--to=}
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

# --- Version -----------------------------------------------------------------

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

# --- Platform ----------------------------------------------------------------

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
                # A shell running under Rosetta on Apple silicon reports x86_64;
                # the native build is the better choice there.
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

# --- Download source ---------------------------------------------------------

# file:// is accepted only from DATABASETUI_INSTALL_BASE_URL (the installer's
# own tests use it); every URL this script builds itself is https://.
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

# --- Tools (checked before anything is downloaded) ---------------------------

case "$base" in
    file://*) fetcher="file" ;;
    *)
        if command -v curl >/dev/null 2>&1; then
            fetcher="curl"
        elif command -v wget >/dev/null 2>&1; then
            fetcher="wget"
        else
            die "curl or wget is needed to download databasetui"
        fi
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

# --- Install directory -------------------------------------------------------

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

# --- Work in a temporary directory -------------------------------------------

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
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

tmp=$(mktemp -d "${TMPDIR:-/tmp}/databasetui-install.XXXXXX") ||
    die "cannot create a temporary directory"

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
            curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$url" ||
                die "download failed: $url"
            ;;
        wget)
            wget -q --https-only -O "$2" "$url" ||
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

say "downloading $archive from $base"
fetch "$archive" "$tmp/$archive"
fetch "SHA256SUMS" "$tmp/SHA256SUMS"

# The line for exactly this file name ("<hash>  <name>" or "<hash> *<name>").
expected=$(awk -v name="$archive" '
    { file = $2; sub(/^\*/, "", file) }
    NF == 2 && file == name { print tolower($1); exit }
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

mkdir "$tmp/x"
tar -xzf "$tmp/$archive" -C "$tmp/x" || die "cannot extract $archive"
src="$tmp/x/$BIN-$target/$BIN"
if [ ! -f "$src" ] || [ -L "$src" ]; then
    die "$archive does not contain $BIN-$target/$BIN"
fi

# Copy next to the destination under a temporary name, then rename it: the
# destination is never a half-written file, and a running copy keeps working.
staged="$dir/.$BIN.install.$$"
cp -- "$src" "$staged" || die "cannot write to $dir"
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
