#!/bin/sh
# Prints the body of one version's section of CHANGELOG.md: the lines after
# its "## [VERSION]" heading up to the next "## " heading (or the link
# definitions at the end of the file), without the leading
# and trailing blank lines. Fails when the section is missing or empty.
#
#   scripts/release-notes.sh 0.1.0 [CHANGELOG.md]
#   scripts/release-notes.sh Unreleased
#
# The release workflow uses it for the draft release's notes.

set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 VERSION [CHANGELOG]" >&2
    exit 2
fi
version=$1
changelog=${2:-CHANGELOG.md}

[ -f "$changelog" ] || {
    echo "release-notes: $changelog not found" >&2
    exit 1
}

notes=$(awk -v heading="## [$version]" '
    index($0, "## ") == 1 {
        if (found) exit
        rest = substr($0, length(heading) + 1)
        if (index($0, heading) == 1 && (rest == "" || substr(rest, 1, 1) == " ")) {
            found = 1
            next
        }
    }
    # Link definitions ("[0.1.0]: https://…") close the last section.
    found && /^\[[^]]*\]: / { exit }
    found {
        if ($0 ~ /^[[:space:]]*$/) { blank++; next }
        if (printed) for (i = 0; i < blank; i++) print ""
        blank = 0
        printed = 1
        print
    }
' "$changelog")

if [ -z "$notes" ]; then
    echo "release-notes: no \"## [$version]\" section with content in $changelog" >&2
    exit 1
fi
printf '%s\n' "$notes"
