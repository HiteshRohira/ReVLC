#!/usr/bin/env bash
# Fast unsigned local app build for macOS, Windows (Git Bash), and Linux.
# Skips updater signing artifacts, uses faster NSIS zlib compression on Windows
# (shipped releases via scripts/build-app.sh keep solid LZMA for smaller downloads),
# and reuses an already-prepared src-tauri/vlc tree.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [[ "$(uname -s)" == Linux ]]; then
  exec bash "$ROOT/scripts/build-linux.sh" "$@"
fi

cd "$ROOT"
bash scripts/prepare-libvlc.sh

# Local builds skip cross-crate LTO and enable incremental compilation so
# repeated release bundles rebuild in seconds instead of running ThinLTO on
# every edit. Shipped builds (scripts/build-app.sh / release.yml) keep ThinLTO.
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-off}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-1}"

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*)
    npx tauri build --config '{"bundle":{"createUpdaterArtifacts":false,"windows":{"nsis":{"compression":"zlib"}}}}' "$@"
    ;;
  *)
    npx tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}' "$@"
    ;;
esac
