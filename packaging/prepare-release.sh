#!/usr/bin/env bash
# Starts a release: a branch from the latest main with the version bumped
# and the changelog section written. Review CHANGELOG.md, then commit and
# open the pull request (docs/releasing.md).
#
#   packaging/prepare-release.sh <version>     e.g. 0.2.0
#
# Needs git-cliff (cargo install git-cliff, or brew install git-cliff).
set -euo pipefail

die() {
    echo "$*" >&2
    exit 1
}

[ $# -eq 1 ] || die "usage: packaging/prepare-release.sh <version>"
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "not a version: $version (expected e.g. 0.2.0)"
command -v git-cliff > /dev/null || die "git-cliff not found (cargo install git-cliff)"

cd "$(dirname "$0")/.."
[ -z "$(git status --porcelain)" ] || die "the working tree has changes; commit or stash them first"
git fetch -q origin main --tags
git rev-parse -q --verify "refs/tags/v$version" > /dev/null && die "v$version is already tagged"

git switch -q -c "chore/release-v$version" origin/main

# [package] holds the first `version = ` line in Cargo.toml; the workspace
# dependencies above it are inline tables.
awk -v version="$version" '
    !done && /^version = "/ { print "version = \"" version "\""; done = 1; next }
    { print }
' Cargo.toml > Cargo.toml.new
mv Cargo.toml.new Cargo.toml
# Only Hive's own entries in Cargo.lock; a full `cargo update` would also
# undo the libc pin noted in Cargo.toml.
cargo update --workspace --quiet

# The new section goes above the newest release, below the file's header;
# earlier sections keep any hand edits.
section=$(git cliff --unreleased --tag "v$version" --strip header)
[ -n "$section" ] || die "no feat/fix commits since the last release"
SECTION=$section awk '
    !done && /^## \[/ { print ENVIRON["SECTION"]; print ""; done = 1 }
    { print }
    END { if (!done) { print ""; print ENVIRON["SECTION"] } }
' CHANGELOG.md > CHANGELOG.md.new
mv CHANGELOG.md.new CHANGELOG.md

echo
git --no-pager diff --stat
cat <<NEXT

Branch chore/release-v$version is ready. Next:
  1. Tidy the new section at the top of CHANGELOG.md.
  2. git commit -am "chore: release v$version" && git push -u origin HEAD
  3. gh pr create --title "chore: release v$version" --body "..."
  4. After the merge: tag the merge commit on main (docs/releasing.md).
NEXT
