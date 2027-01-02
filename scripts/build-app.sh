#!/usr/bin/env bash
# Builds the app and its signed updater files: on macOS, ReVLC.app, the
# updater archive and the .dmg; on Windows (Git Bash), the NSIS installer,
# which is also the update package.
#
# Updates are signed with $TAURI_SIGNING_PRIVATE_KEY (or a key file pointed to
# by $REVLC_UPDATER_KEY). Installed copies only accept updates signed with it,
# so keep it backed up and never commit it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [[ "$(uname -s)" == Linux ]]; then
  exec bash "$ROOT/scripts/build-linux.sh" "$@"
fi
KEY="${REVLC_UPDATER_KEY:-}"

if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  [[ -n "$KEY" && -f "$KEY" ]] || { echo "Set TAURI_SIGNING_PRIVATE_KEY or REVLC_UPDATER_KEY to a signing key file" >&2; exit 1; }
  # $(cat) drops a trailing newline, which the key must not have.
  export TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY")"
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
fi

cd "$ROOT"
# Replaces src-tauri/vlc if it holds another libVLC version.
bash scripts/prepare-libvlc.sh
# The smallest, fastest app, which takes minutes longer to build than the
# release profile in Cargo.toml.
export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
npx tauri build
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) ;;
  *) scripts/make-dmg.sh ;;
esac
