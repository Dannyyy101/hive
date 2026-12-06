#!/usr/bin/env bash
# Assembles Hive.app from one or more release binaries of the same build
# (e.g. arm64 and x86_64, merged into one universal executable).
#
#   packaging/macos/bundle.sh <version> <out/Hive.app> <binary>...
#
# The bundle is signed ad hoc: that's no Developer ID, but without any
# signature macOS reports the downloaded app as "damaged" instead of
# offering to open it anyway.
set -euo pipefail

if [ $# -lt 3 ]; then
    sed -n '2,9p' "$0"
    exit 1
fi
version=$1
app=$2
shift 2

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/hive" "$@"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" > /dev/null
cp "$root/assets/logo/hive.icns" "$app/Contents/Resources/hive.icns"
codesign --force --sign - --timestamp=none "$app"
