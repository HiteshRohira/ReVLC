#!/usr/bin/env bash
# Packs the built ReVLC.app into a drag-to-Applications disk image.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# Cargo builds into CARGO_TARGET_DIR when it's set (relative to src-tauri,
# where the Tauri CLI runs Cargo).
TARGET="${CARGO_TARGET_DIR:-$ROOT/src-tauri/target}"
case "$TARGET" in /* | [A-Za-z]:*) ;; *) TARGET="$ROOT/src-tauri/$TARGET" ;; esac
BUNDLE="$TARGET/release/bundle"
VERSION="$(node -p "require('$ROOT/package.json').version")"
OUT="$BUNDLE/dmg/ReVLC_${VERSION}_$(uname -m).dmg"

mkdir -p "$(dirname "$OUT")"
# Stage on the same APFS volume so `cp -cRp` clones ReVLC.app instantaneously
# without duplicating ~100 MB of bytes before hdiutil compresses it.
stage="$(mktemp -d "$(dirname "$OUT")/.stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
cp -cRp "$BUNDLE/macos/ReVLC.app" "$stage/" 2>/dev/null || cp -a "$BUNDLE/macos/ReVLC.app" "$stage/"
ln -s /Applications "$stage/Applications"
rm -f "$OUT"
# ULFO (LZFSE) is native since macOS 10.11 (ReVLC requires 11.0+) and is both
# faster to create and smaller than UDZO (zlib).
hdiutil create -quiet -volname ReVLC -srcfolder "$stage" -format ULFO -ov "$OUT"
echo "$OUT ($(du -h "$OUT" | cut -f1))"
