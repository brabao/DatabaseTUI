#!/bin/sh
# Fails when aws-lc or OpenSSL is in the dependency tree. Every TLS stack of
# the app (sqlx, reqwest, russh, the MongoDB driver) uses rustls with the ring
# provider, so the build needs no cmake, no C TLS library and no OpenSSL.
#
#   scripts/check-tls-deps.sh [--target <triple>]
#
# Looks at the normal and build dependencies of every target, or of <triple>
# only. On a hit, prints which dependencies pull the crate in and exits 1.

set -eu

target=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --target)
            [ "$#" -ge 2 ] || {
                echo "usage: $0 [--target <triple>]" >&2
                exit 2
            }
            target=$2
            shift 2
            ;;
        *)
            echo "usage: $0 [--target <triple>]" >&2
            exit 2
            ;;
    esac
done
target=${target:-all}

# Run once; a failing `cargo tree` fails the check (`set -e`).
tree=$(cargo tree --locked -e normal,build --target "$target" --prefix none)

# `cargo tree -i` is only asked about crates found here: it fails ("did not
# match any packages") exactly when the crate is absent, so its status says
# nothing.
found=$(printf '%s\n' "$tree" |
    grep -E '^(aws-lc-rs|aws-lc-sys|openssl-sys|openssl) v' |
    sed 's/ .*//' | sort -u) || true

if [ -n "$found" ]; then
    for crate in $found; do
        echo "check-tls-deps: $crate is in the dependency tree:" >&2
        cargo tree --locked -e normal,build --target "$target" -i "$crate" >&2 || true
    done
    exit 1
fi
echo "check-tls-deps: no aws-lc and no OpenSSL in the dependency tree ($target)"
