#!/usr/bin/env bash
# Prints the CHANGELOG.md section of one version (without its heading),
# the text of the GitHub Release. Fails if there is none.
#
#   packaging/release-notes.sh <version>
set -euo pipefail

if [ $# -ne 1 ]; then
    sed -n '2,5p' "$0"
    exit 1
fi
root=$(cd "$(dirname "$0")/.." && pwd)

notes=$(awk -v heading="## [$1]" '
    /^## \[/ { if (found) exit; if (index($0, heading) == 1) { found = 1; next } }
    found && (started || $0 != "") { started = 1; print }
' "$root/CHANGELOG.md")

if [ -z "${notes//[[:space:]]/}" ]; then
    echo "CHANGELOG.md has no entries for $1" >&2
    exit 1
fi
printf '%s\n' "$notes"
