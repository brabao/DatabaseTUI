#!/bin/sh
# Tests install.sh against a fake release on disk (file://), without network.
#
#   scripts/test-install.sh          # uses `sh`
#   SH=dash scripts/test-install.sh  # any POSIX shell
#
# The fake release has one archive per supported target, packaged like the
# real ones (databasetui-<target>/databasetui plus the docs), and a SHA256SUMS.
# Each "binary" is a shell script that prints `databasetui 9.9.9 <target>`, so
# a test can tell which archive was installed. Runs on Linux and macOS.

set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
installer="$root/install.sh"
shell=${SH:-sh}

TARGETS="x86_64-unknown-linux-musl aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-apple-darwin"

# A space in every path: the installer must quote all of them.
work=$(mktemp -d "${TMPDIR:-/tmp}/databasetui test-install.XXXXXX")
trap 'chmod -R u+w "$work" 2>/dev/null || true; rm -rf "$work"' EXIT

passed=0
failed=0

pass() {
    passed=$((passed + 1))
    printf 'ok   %s\n' "$1"
}

fail() {
    failed=$((failed + 1))
    printf 'FAIL %s\n' "$1"
    if [ -f "$work/out" ]; then
        sed 's/^/     | /' "$work/out"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$@"
    else
        shasum -a 256 "$@"
    fi
}

# --- The fake release ----------------------------------------------------------

release="$work/release dir"
mkdir -p "$release" "$work/pkg"
for target in $TARGETS; do
    pkg="$work/pkg/databasetui-$target"
    mkdir -p "$pkg"
    printf '#!/bin/sh\necho "databasetui 9.9.9 %s"\n' "$target" >"$pkg/databasetui"
    chmod 755 "$pkg/databasetui"
    for doc in LICENSE-MIT LICENSE-APACHE README.md CHANGELOG.md; do
        printf 'fake %s\n' "$doc" >"$pkg/$doc"
    done
    tar -C "$work/pkg" -czf "$release/databasetui-$target.tar.gz" "databasetui-$target"
done
cp "$installer" "$release/install.sh"
(cd "$release" && sha256 databasetui-*.tar.gz install.sh >SHA256SUMS)

# A release whose SHA256SUMS lists a wrong hash for every archive.
bad="$work/bad release"
mkdir -p "$bad"
cp "$release"/*.tar.gz "$bad/"
awk '{ print "0000000000000000000000000000000000000000000000000000000000000000  " $2 }' \
    "$release/SHA256SUMS" >"$bad/SHA256SUMS"

# A release whose SHA256SUMS lacks the archives (only install.sh).
missing="$work/missing release"
mkdir -p "$missing"
cp "$release"/*.tar.gz "$missing/"
grep ' install.sh$' "$release/SHA256SUMS" >"$missing/SHA256SUMS"

# A release whose SHA256SUMS marks every line binary mode ("<hash> *<name>",
# as `sha256sum -b` writes it): accepted for the exact name.
star="$work/star release"
mkdir -p "$star"
cp "$release"/*.tar.gz "$star/"
awk '{ print $1 " *" $2 }' "$release/SHA256SUMS" >"$star/SHA256SUMS"

# Releases with names close to the archive's: the right hash under a near-miss
# name does not count (near), and near-miss lines with wrong hashes before the
# exact line are ignored (near first).
near="$work/near release"
nearfirst="$work/near first release"
mkdir -p "$near" "$nearfirst"
cp "$release"/*.tar.gz "$near/"
cp "$release"/*.tar.gz "$nearfirst/"
awk '/\.tar\.gz$/ {
    print $1 "  x" $2; print $1 "  " $2 ".old"; print $1 "  ./" $2; print $1 "  " $2 "  extra"
}' "$release/SHA256SUMS" >"$near/SHA256SUMS"
awk -v zero=0000000000000000000000000000000000000000000000000000000000000000 '
    /\.tar\.gz$/ { print zero "  x" $2; print zero " *" $2 ".old" }
    { print }
' "$release/SHA256SUMS" >"$nearfirst/SHA256SUMS"

# A release whose SHA256SUMS lists every archive twice: refused.
twice="$work/twice release"
mkdir -p "$twice"
cp "$release"/*.tar.gz "$twice/"
cat "$release/SHA256SUMS" "$release/SHA256SUMS" >"$twice/SHA256SUMS"

# A fake `sudo` first on PATH for every run below: it records any call, and a
# test checks that it was never called.
sudobin="$work/sudo bin"
mkdir -p "$sudobin"
printf '#!/bin/sh\necho "sudo $*" >>"%s/sudo calls"\nexit 1\n' "$work" >"$sudobin/sudo"
chmod 755 "$sudobin/sudo"
PATH="$sudobin:$PATH"
export PATH

# A fake `uname` for the platform cases: FAKE_OS / FAKE_ARCH.
fakebin="$work/fake bin"
mkdir -p "$fakebin"
cat >"$fakebin/uname" <<'EOF'
#!/bin/sh
case "${1:-}" in
    -s) echo "$FAKE_OS" ;;
    -m) echo "$FAKE_ARCH" ;;
    *) echo "$FAKE_OS" ;;
esac
EOF
chmod 755 "$fakebin/uname"

# The installer's own temporary directories must be gone after every run.
tmpdir="$work/tmp"
mkdir -p "$tmpdir"
home="$work/home"
mkdir -p "$home"

# run [VAR=value ...] -- [installer options]: runs the installer against the
# fake release with a clean environment; output in $work/out, status in $status.
run() {
    status=0
    env -i PATH="$PATH" HOME="$home" TMPDIR="$tmpdir" \
        DATABASETUI_INSTALL_BASE_URL="file://$release" "$@" >"$work/out" 2>&1 ||
        status=$?
}

tmp_is_clean() {
    [ -z "$(ls -A "$tmpdir")" ]
}

# The target this machine should get.
native_target() {
    case "$(uname -s) $(uname -m)" in
        "Linux x86_64") echo x86_64-unknown-linux-musl ;;
        "Linux aarch64" | "Linux arm64") echo aarch64-unknown-linux-musl ;;
        "Darwin arm64") echo aarch64-apple-darwin ;;
        "Darwin x86_64")
            if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = "1" ]; then
                echo aarch64-apple-darwin
            else
                echo x86_64-apple-darwin
            fi
            ;;
        *) echo unknown ;;
    esac
}

# --- Cases ---------------------------------------------------------------------

# 1. Default directory: ~/.local/bin, created, with the PATH hint.
native=$(native_target)
run "$shell" "$installer"
bin="$home/.local/bin/databasetui"
if [ "$status" -eq 0 ] && [ -x "$bin" ] &&
    [ "$("$bin" --version)" = "databasetui 9.9.9 $native" ] &&
    grep -q 'not in your PATH' "$work/out" && tmp_is_clean; then
    pass "installs into ~/.local/bin and runs ($native)"
else
    fail "installs into ~/.local/bin and runs ($native)"
fi
case "$(ls -l "$bin" 2>/dev/null)" in
    -rwxr-xr-x*) pass "installed with mode 755" ;;
    *) fail "installed with mode 755" ;;
esac

# 2. Installing again replaces the binary and leaves no staging file.
printf 'old\n' >"$bin"
run "$shell" "$installer"
if [ "$status" -eq 0 ] && [ "$("$bin" --version)" = "databasetui 9.9.9 $native" ] &&
    [ "$(ls -A "$home/.local/bin")" = "databasetui" ]; then
    pass "reinstall replaces the binary"
else
    fail "reinstall replaces the binary"
fi

# 3. --to with a space in the path; no PATH hint when it is in PATH.
dest="$work/my bin"
run env PATH="$dest:$PATH" "$shell" "$installer" --to "$dest"
if [ "$status" -eq 0 ] && [ "$("$dest/databasetui" --version)" = "databasetui 9.9.9 $native" ] &&
    ! grep -q 'not in your PATH' "$work/out"; then
    pass "--to with a space in the path"
else
    fail "--to with a space in the path"
fi

# 4. --to=DIR and DATABASETUI_INSTALL_DIR, with --to winning.
run DATABASETUI_INSTALL_DIR="$work/env dir" "$shell" "$installer" "--to=$work/eq dir"
if [ "$status" -eq 0 ] && [ -x "$work/eq dir/databasetui" ] && [ ! -e "$work/env dir" ]; then
    pass "--to=DIR wins over DATABASETUI_INSTALL_DIR"
else
    fail "--to=DIR wins over DATABASETUI_INSTALL_DIR"
fi
run DATABASETUI_INSTALL_DIR="$work/env dir" "$shell" "$installer"
if [ "$status" -eq 0 ] && [ -x "$work/env dir/databasetui" ]; then
    pass "DATABASETUI_INSTALL_DIR"
else
    fail "DATABASETUI_INSTALL_DIR"
fi

# 5. Each supported platform gets its archive (fake uname).
# platform_installs OS ARCH TARGET [TRANSLATED]
platform_installs() {
    dest="$work/platform $1 $2 ${4:-}"
    run env PATH="$fakebin:$PATH" FAKE_OS="$1" FAKE_ARCH="$2" FAKE_TRANSLATED="${4:-0}" \
        "$shell" "$installer" --to "$dest"
    name="$1 $2${4:+ (translated=$4)} installs $3"
    if [ "$status" -eq 0 ] && [ "$("$dest/databasetui" --version)" = "databasetui 9.9.9 $3" ]; then
        pass "$name"
    else
        fail "$name"
    fi
}
platform_installs Linux x86_64 x86_64-unknown-linux-musl
platform_installs Linux aarch64 aarch64-unknown-linux-musl
platform_installs Linux arm64 aarch64-unknown-linux-musl
platform_installs Darwin arm64 aarch64-apple-darwin
# Darwin x86_64: the Intel build, unless the shell runs under Rosetta.
cat >"$fakebin/sysctl" <<'EOF'
#!/bin/sh
echo "$FAKE_TRANSLATED"
EOF
chmod 755 "$fakebin/sysctl"
platform_installs Darwin x86_64 x86_64-apple-darwin 0
platform_installs Darwin x86_64 aarch64-apple-darwin 1
rm -f "$fakebin/sysctl"

# 6. Unknown platforms fail with a clear message and install nothing.
# platform_fails OS ARCH
platform_fails() {
    dest="$work/unknown $1 $2"
    run env PATH="$fakebin:$PATH" FAKE_OS="$1" FAKE_ARCH="$2" "$shell" "$installer" --to "$dest"
    if [ "$status" -ne 0 ] && grep -q "unsupported platform: $1 $2" "$work/out" &&
        [ ! -e "$dest" ] && tmp_is_clean; then
        pass "unsupported platform $1 $2 fails"
    else
        fail "unsupported platform $1 $2 fails"
    fi
}
platform_fails FreeBSD amd64
platform_fails Linux riscv64
platform_fails Linux armv7l
platform_fails Darwin aarch64

# 7. A wrong checksum fails and leaves nothing behind.
dest="$work/bad sum"
run DATABASETUI_INSTALL_BASE_URL="file://$bad" "$shell" "$installer" --to "$dest"
if [ "$status" -ne 0 ] && grep -q 'checksum mismatch' "$work/out" &&
    [ -z "$(ls -A "$dest" 2>/dev/null)" ] && tmp_is_clean; then
    pass "wrong checksum installs nothing"
else
    fail "wrong checksum installs nothing"
fi

# 8. No line for the archive in SHA256SUMS fails.
dest="$work/no sum"
run DATABASETUI_INSTALL_BASE_URL="file://$missing" "$shell" "$installer" --to "$dest"
if [ "$status" -ne 0 ] && grep -q 'no valid line' "$work/out" &&
    [ -z "$(ls -A "$dest" 2>/dev/null)" ] && tmp_is_clean; then
    pass "missing checksum line installs nothing"
else
    fail "missing checksum line installs nothing"
fi

# 9. A directory that cannot be written fails with the --to hint. Root writes
# anywhere, so the permission case runs only as a normal user; a path under a
# regular file fails for everyone.
if [ "$(id -u)" -ne 0 ]; then
    ro="$work/read only"
    mkdir -p "$ro"
    chmod 555 "$ro"
    run "$shell" "$installer" --to "$ro"
    if [ "$status" -ne 0 ] && grep -q 'not writable.*--to' "$work/out" &&
        [ -z "$(ls -A "$ro")" ] && tmp_is_clean; then
        pass "read-only directory fails with the --to hint"
    else
        fail "read-only directory fails with the --to hint"
    fi
    chmod 755 "$ro"
else
    printf 'skip read-only directory (running as root)\n'
fi
printf 'x\n' >"$work/a file"
run "$shell" "$installer" --to "$work/a file/bin"
if [ "$status" -ne 0 ] && grep -q 'cannot create.*--to' "$work/out" && tmp_is_clean; then
    pass "uncreatable directory fails with the --to hint"
else
    fail "uncreatable directory fails with the --to hint"
fi

# 10. Bad options and sources are refused before any download.
run "$shell" "$installer" --version '1.0; rm -rf /' --to "$work/bad opt"
if [ "$status" -ne 0 ] && grep -q 'invalid version' "$work/out" && [ ! -e "$work/bad opt" ]; then
    pass "invalid --version is refused"
else
    fail "invalid --version is refused"
fi
run "$shell" "$installer" --frobnicate
if [ "$status" -ne 0 ] && grep -q 'unknown option' "$work/out"; then
    pass "unknown option is refused"
else
    fail "unknown option is refused"
fi
run "$shell" "$installer" --to
if [ "$status" -ne 0 ] && grep -q -- '--to needs a value' "$work/out"; then
    pass "--to without a value is refused"
else
    fail "--to without a value is refused"
fi
for empty in "--to=" "--version="; do
    run "$shell" "$installer" "$empty"
    if [ "$status" -ne 0 ] && grep -q -- "${empty%=} needs a value" "$work/out" && tmp_is_clean; then
        pass "$empty with an empty value is refused"
    else
        fail "$empty with an empty value is refused"
    fi
done
for opt in --to --version; do
    run "$shell" "$installer" "$opt" ""
    if [ "$status" -ne 0 ] && grep -q -- "$opt needs a value" "$work/out" && tmp_is_clean; then
        pass "$opt \"\" is refused"
    else
        fail "$opt \"\" is refused"
    fi
done
for url in "http://example.com/release" "ftp://example.com/release" "file://relative/path"; do
    run DATABASETUI_INSTALL_BASE_URL="$url" "$shell" "$installer" --to "$work/bad url"
    if [ "$status" -ne 0 ] && grep -q 'must start with https://' "$work/out" &&
        [ ! -e "$work/bad url" ]; then
        pass "base URL $url is refused"
    else
        fail "base URL $url is refused"
    fi
done

# 11. --help documents the options, uninstalling and provenance.
run "$shell" "$installer" --help
if [ "$status" -eq 0 ] && grep -q -- '--version' "$work/out" && grep -q -- '--to' "$work/out" &&
    grep -q 'Uninstall' "$work/out" && grep -q 'gh attestation verify' "$work/out" &&
    grep -q -- '--source-ref refs/tags/' "$work/out"; then
    pass "--help"
else
    fail "--help"
fi

# 12. Checksum lines: binary mode is accepted for the exact name only, and
# similar names never count.
dest="$work/star sum"
run DATABASETUI_INSTALL_BASE_URL="file://$star" "$shell" "$installer" --to "$dest"
if [ "$status" -eq 0 ] && [ "$("$dest/databasetui" --version)" = "databasetui 9.9.9 $native" ]; then
    pass "binary-mode (*) line for the exact name is accepted"
else
    fail "binary-mode (*) line for the exact name is accepted"
fi
dest="$work/near sum"
run DATABASETUI_INSTALL_BASE_URL="file://$near" "$shell" "$installer" --to "$dest"
if [ "$status" -ne 0 ] && grep -q 'no valid line' "$work/out" &&
    [ -z "$(ls -A "$dest" 2>/dev/null)" ] && tmp_is_clean; then
    pass "right hash under near-miss names installs nothing"
else
    fail "right hash under near-miss names installs nothing"
fi
dest="$work/near first sum"
run DATABASETUI_INSTALL_BASE_URL="file://$nearfirst" "$shell" "$installer" --to "$dest"
if [ "$status" -eq 0 ] && [ "$("$dest/databasetui" --version)" = "databasetui 9.9.9 $native" ]; then
    pass "near-miss lines before the exact line are ignored"
else
    fail "near-miss lines before the exact line are ignored"
fi
dest="$work/twice sum"
run DATABASETUI_INSTALL_BASE_URL="file://$twice" "$shell" "$installer" --to "$dest"
if [ "$status" -ne 0 ] && grep -q 'no valid line' "$work/out" &&
    [ -z "$(ls -A "$dest" 2>/dev/null)" ] && tmp_is_clean; then
    pass "two lines for the archive install nothing"
else
    fail "two lines for the archive install nothing"
fi

# 13. Archive contents: only the files of a release package, under the right
# directory, each once. The checksums are right, so only the listing check
# stops these.
evil="$work/evil"
mkdir -p "$evil/databasetui-$native" "$evil/other"
cp "$work/pkg/databasetui-$native/databasetui" "$evil/databasetui-$native/"
printf 'x\n' >"$evil/databasetui-$native/extra"
printf 'x\n' >"$evil/other/databasetui"
ln -s /etc "$evil/link"
printf 'x\n' >"$evil/databasetui-$native/a b"
# A hard link to the binary: tar stores the second name as a link entry.
ln "$evil/databasetui-$native/databasetui" "$evil/databasetui-$native/hard"
# The binary as a symlink: allowed by name, refused once extracted.
evil_link="$work/evil link"
mkdir -p "$evil_link/databasetui-$native"
cp "$work/pkg/databasetui-$native/README.md" "$evil_link/databasetui-$native/"
ln -s README.md "$evil_link/databasetui-$native/databasetui"
# archive_refused LABEL DIR TAR-ARGS...: a release whose one archive (for
# this machine) is TAR-ARGS packed from DIR, with a correct SHA256SUMS.
archive_refused() {
    label="$1"
    from="$2"
    shift 2
    rel="$work/evil release $label"
    dest="$work/evil dest $label"
    mkdir -p "$rel"
    if ! (cd "$from" && tar -czf "$rel/databasetui-$native.tar.gz" "$@") 2>/dev/null; then
        printf 'skip archive with %s (this tar cannot write one)\n' "$label"
        return 0
    fi
    (cd "$rel" && sha256 "databasetui-$native.tar.gz" >SHA256SUMS)
    run DATABASETUI_INSTALL_BASE_URL="file://$rel" "$shell" "$installer" --to "$dest"
    if [ "$status" -ne 0 ] && grep -q 'expected files\|does not contain the file' "$work/out" &&
        [ -z "$(ls -A "$dest" 2>/dev/null)" ] && tmp_is_clean; then
        pass "archive with $label is refused"
    else
        fail "archive with $label is refused"
    fi
}
archive_refused "an extra file" "$evil" "databasetui-$native/databasetui" "databasetui-$native/extra"
archive_refused "another directory" "$evil" "databasetui-$native/databasetui" other
archive_refused "a ./ prefix" "$evil" "./databasetui-$native/databasetui"
archive_refused "no binary" "$evil" other/databasetui
archive_refused "a symlink entry" "$evil" "databasetui-$native/databasetui" link
archive_refused "the binary as a symlink" "$evil_link" "databasetui-$native/README.md" "databasetui-$native/databasetui"
archive_refused "a member with a space in its name" "$evil" "databasetui-$native/databasetui" "databasetui-$native/a b"
archive_refused "a hard-link member" "$evil" "databasetui-$native/databasetui" "databasetui-$native/hard"
archive_refused "the binary twice" "$evil" "databasetui-$native/databasetui" "databasetui-$native/databasetui"
# A `..` member: GNU tar and bsdtar spell the rename option differently.
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
    archive_refused "a .. path" "$evil" "--transform=s,^,databasetui-$native/../," "databasetui-$native/databasetui"
else
    archive_refused "a .. path" "$evil" -s ",^,databasetui-$native/../," "databasetui-$native/databasetui"
fi
[ ! -e "$work/databasetui" ] || fail "a .. member was extracted outside the temporary directory"

# 14. Without curl the installer stops with a clear message before any
# download. PATH holds only links to the other tools it uses.
stubs="$work/no curl bin"
mkdir -p "$stubs"
for tool in uname sysctl awk tar mktemp sha256sum shasum mkdir cp mv rm chmod cat; do
    if p=$(command -v "$tool" 2>/dev/null) && [ -x "$p" ]; then
        ln -s "$p" "$stubs/$tool"
    fi
done
ln -s "$sudobin/sudo" "$stubs/sudo"
shell_path=$(command -v "$shell")
dest="$work/no curl"
status=0
env -i PATH="$stubs" HOME="$home" TMPDIR="$tmpdir" "$shell_path" "$installer" --to "$dest" \
    >"$work/out" 2>&1 || status=$?
if [ "$status" -ne 0 ] && grep -q 'curl is needed' "$work/out" && grep -q 'SECURITY.md' "$work/out" &&
    [ ! -e "$dest/databasetui" ] && tmp_is_clean; then
    pass "no curl fails clearly"
else
    fail "no curl fails clearly"
fi
# A mirror URL needs curl too (there is no wget fallback).
status=0
env -i PATH="$stubs" HOME="$home" TMPDIR="$tmpdir" DATABASETUI_INSTALL_BASE_URL="https://example.invalid/r" \
    "$shell_path" "$installer" --to "$dest" >"$work/out" 2>&1 || status=$?
if [ "$status" -ne 0 ] && grep -q 'curl is needed' "$work/out" && [ ! -e "$dest/databasetui" ]; then
    pass "no curl fails clearly with a mirror URL"
else
    fail "no curl fails clearly with a mirror URL"
fi

# 15. A download cut short runs nothing: everything is inside main, called on
# the last line.
last=$(awk 'NF { line = $0 } END { print line }' "$installer")
# shellcheck disable=SC2016 # the literal text main "$@"
if [ "$last" = 'main "$@"' ]; then
    pass "the last line is main \"\$@\""
else
    fail "the last line is main \"\$@\" (got: $last)"
fi
# truncated_runs_nothing LABEL FILE
truncated_runs_nothing() {
    dest="$work/truncated"
    run "$shell" "$2" --to "$dest"
    if [ ! -e "$dest" ] && ! grep -q 'installed\|checksum OK\|downloading' "$work/out" &&
        tmp_is_clean; then
        return 0
    fi
    fail "truncated installer ($1) runs nothing"
    rm -rf "$dest"
    return 1
}
grep -v '^main "\$@"$' "$installer" >"$work/no main.sh"
if truncated_runs_nothing "without the main line" "$work/no main.sh"; then
    pass "installer without the main line installs nothing"
fi
line_count=$(wc -l <"$installer")
n=1
cut_ok=1
while [ "$n" -lt "$line_count" ]; do
    head -n "$n" "$installer" >"$work/cut.sh"
    truncated_runs_nothing "first $n lines" "$work/cut.sh" || cut_ok=0
    n=$((n + 5))
done
if [ "$cut_ok" -eq 1 ]; then
    pass "installer cut every 5 lines installs nothing"
fi

# 16. The installer never calls sudo: not in its source, and the fake sudo on
# PATH was never run.
if grep -n 'sudo' "$installer" | grep -v 'never uses sudo' | grep -q .; then
    fail "install.sh never calls sudo"
else
    pass "install.sh never calls sudo"
fi
if [ ! -e "$work/sudo calls" ]; then
    pass "the fake sudo was never called"
else
    fail "the fake sudo was never called: $(cat "$work/sudo calls")"
fi

rm -f "$work/out"
printf '\n%s passed, %s failed (%s)\n' "$passed" "$failed" "$shell"
[ "$failed" -eq 0 ]
