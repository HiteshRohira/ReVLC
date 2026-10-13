#!/usr/bin/env bash
# Builds ReVLC.app, its signed updater archive, and the .dmg.
#
# The updater archive is signed with the key in $REVLC_UPDATER_KEY
# (or $TAURI_SIGNING_PRIVATE_KEY). Installed copies only accept updates
# signed with it, so keep it backed up and never commit it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KEY="${REVLC_UPDATER_KEY:-$REVLC_UPDATER_KEY}"

if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  [[ -f "$KEY" ]] || { echo "Updater signing key not found at $KEY" >&2; exit 1; }
  export TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY")"
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
fi

cd "$ROOT"
test -d src-tauri/vlc || scripts/prepare-libvlc.sh
npx tauri build
scripts/make-dmg.sh
