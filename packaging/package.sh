#!/usr/bin/env bash
# Packs a release build into dist/hive-v<version>-<platform>.{zip,tar.gz}:
# the app, LICENSE, and the third-party notices (notices.py) in licenses/.
#
#   packaging/package.sh <platform> <version> <licenses-dir>
#
# <platform> is windows-x86_64, macos-universal or linux-x86_64. The build
# is read from target/ (or $CARGO_TARGET_DIR): release/ on Windows and
# Linux, {aarch64,x86_64}-apple-darwin/release/ on macOS. Prints the path
# of the archive.
set -euo pipefail

if [ $# -ne 3 ]; then
    sed -n '2,10p' "$0"
    exit 1
fi
platform=$1
version=$2
licenses=$3

root=$(cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
dist=$root/dist
name=hive-v$version-$platform
stage=$dist/$name

rm -rf "$stage"
mkdir -p "$stage"
cp "$root/LICENSE" "$stage/LICENSE"
cp -R "$licenses" "$stage/licenses"

case $platform in
    windows-*)
        cp "$target/release/hive.exe" "$stage/"
        archive=$dist/$name.zip
        rm -f "$archive"
        (cd "$dist" && pwsh -NoProfile -Command "Compress-Archive -Path '$name' -DestinationPath '$name.zip'")
        ;;
    macos-*)
        "$root/packaging/macos/bundle.sh" "$version" "$stage/Hive.app" \
            "$target/aarch64-apple-darwin/release/hive" \
            "$target/x86_64-apple-darwin/release/hive"
        archive=$dist/$name.zip
        rm -f "$archive"
        # ditto keeps the bundle's signature and attributes intact.
        (cd "$dist" && ditto -c -k --keepParent "$name" "$name.zip")
        ;;
    linux-*)
        cp "$target/release/hive" "$stage/"
        archive=$dist/$name.tar.gz
        tar -C "$dist" -czf "$archive" "$name"
        ;;
    *)
        echo "unknown platform: $platform" >&2
        exit 1
        ;;
esac

echo "$archive"
