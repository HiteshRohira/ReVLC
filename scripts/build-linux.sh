#!/usr/bin/env bash
# Experimental Mint 22 / Ubuntu 24.04 .deb. Uses distro libVLC; no release,
# updater key, bundled VLC download, or publishing step.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
[[ "$(uname -s)" == Linux ]] || { echo "Build this package on Linux (Mint 22 / Ubuntu 24.04)." >&2; exit 1; }
cd "$ROOT"
# Full LTO as on the other systems, unless build-local.sh says otherwise.
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-fat}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-1}"
npx tauri build --bundles deb "$@"
