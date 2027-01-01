#!/usr/bin/env bash
# Copies libVLC into src-tauri/vlc so it gets bundled
# into the app. On macOS, uses an installed VLC.app or downloads the official
# one; on Windows (Git Bash), downloads the official win64 zip.
#
#   scripts/prepare-libvlc.sh [path/to/VLC.app]
#
# Does nothing if src-tauri/vlc already holds $VLC_VERSION. Keep this at the
# latest VLC 3 release: older ones have known security holes. When it
# changes, update the version and source link in README.md and
# licenses/README.md, and licenses/vlc if VLC's licence texts changed.
set -euo pipefail

VLC_VERSION="${VLC_VERSION:-3.0.24}"
# Bump when the pruned plugin set changes so existing src-tauri/vlc trees are
# copied from VLC again: a pruned tree can't get plugins back by itself.
PRUNE_VERSION="5"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/src-tauri/vlc"

if [[ "$(uname -s)" == Linux ]]; then
  echo "Linux uses system libVLC 3. On Mint/Ubuntu, install:"
  echo "  sudo apt install libvlc5 libvlccore9 vlc-plugin-base vlc-plugin-video-output vlc-plugin-visualization"
  exit 0
fi

# Plugins ReVLC never uses: VLC's own UIs/controls, the VOD server and
# Chromecast, video wall splitters, and filters not exposed
# by effects.rs. All playback decoders/demuxers, effects.rs filters, subtitles/
# teletext, visualisers, discs, capture, network/UPnP/SAP/Bonjour/Lua and
# snapshots remain.
# Of stream output, only what converting, streaming and recording use stays
# (KEEP_SOUT, and the encoders: x264, x265, twolame and those in the codec
# plugins playback needs anyway).
PRUNE_NAMES=(
  # Interfaces, controls, speech
  macosx osx_notifications qt skins2 ncurses oldrc hotkeys gestures motion
  netsync nsspeechsynthesizer win_msg ntservice
  # Encoders no profile in convert/profiles.rs uses (10-bit H.264, T.140 text)
  x26410b t140 edummy
  # VOD server, Chromecast, exporting
  vod_rtsp demux_chromecast export demuxdump
  # Video splitters, remote OSD, addons/scrobbling/fingerprinting
  wall clone panoramix remoteosd
  addonsfsstorage addonsvorepository audioscrobbler fingerprinter
  blendbench flaschen yuv dynamicoverlay rss mosaic
  audiobargraph_v audiobargraph_a scene puzzle magnify erase alphamask
  bluescreen ball oldmovie vhs freeze colorthres extract motiondetect
  edgedetection karaoke param_eq stats
  file_logger syslog
)

# Stream output: files and network outputs, the containers of the profiles
# (Matroska, WebM and FLV come from FFmpeg, in the avcodec plugin), and the
# modules that put them together. stream_out_record is VLC's Record button.
KEEP_SOUT=(
  access_output_file access_output_http access_output_udp
  mux_asf mux_avi mux_dummy mux_mp4 mux_ogg mux_ps mux_ts mux_wav
  stream_out_duplicate stream_out_record stream_out_rtp stream_out_standard
  stream_out_transcode
)

prune_plugins() {
  local ext="$1"
  local dir="$DEST/plugins"
  # Windows lays plugins out in category subdirectories; macOS keeps them flat.
  rm -rf "$dir/gui" "$dir/video_splitter"
  local name
  local keep=()
  for name in "${KEEP_SOUT[@]}"; do
    keep+=(! -name "lib${name}_plugin.$ext")
  done
  find "$dir" -type f \( \
    -name "libstream_out_*_plugin.$ext" \
    -o -name "libaccess_output_*_plugin.$ext" \
    -o -name "libmux_*_plugin.$ext" \
  \) "${keep[@]}" -delete
  local prune_expr=()
  for name in "${PRUNE_NAMES[@]}"; do
    (( ${#prune_expr[@]} > 0 )) && prune_expr+=(-o)
    prune_expr+=(-name "lib${name}_plugin.$ext")
  done
  if (( ${#prune_expr[@]} > 0 )); then
    find "$dir" -type f \( "${prune_expr[@]}" \) -delete
  fi
}

# A plugin cache makes libVLC start faster: without one it opens every
# plugin on each launch. VLC.app's own cache lists the plugins we drop, so
# libVLC writes a fresh one; it stays valid because bundling keeps each
# plugin's size and modification time, which is what libVLC checks.
make_plugin_cache_macos() {
  rm -f "$DEST/plugins/plugins.dat"
  VLC_PLUGIN_PATH="$DEST/plugins" python3 -I -c '
import ctypes, sys
lib = sys.argv[1] + "/lib/"
ctypes.CDLL(lib + "libvlccore.dylib", mode=ctypes.RTLD_GLOBAL)
vlc = ctypes.CDLL(lib + "libvlc.dylib")
vlc.libvlc_new.restype = ctypes.c_void_p
args = [b"--reset-plugins-cache", b"--ignore-config", b"--quiet"]
inst = vlc.libvlc_new(len(args), (ctypes.c_char_p * len(args))(*args))
if not inst:
    sys.exit("libvlc_new failed")
vlc.libvlc_release(ctypes.c_void_p(inst))
' "$DEST"
  [[ -f "$DEST/plugins/plugins.dat" ]] || { echo "libVLC did not write plugins.dat" >&2; exit 1; }
}

if [[ $# -eq 0 && "$(cat "$DEST/VERSION" 2>/dev/null)" == "$VLC_VERSION" ]]; then
  if [[ "$(cat "$DEST/PRUNE_VERSION" 2>/dev/null)" == "$PRUNE_VERSION" ]]; then
    if [[ "$(uname -s)" == Darwin && ! -f "$DEST/plugins/plugins.dat" ]]; then
      make_plugin_cache_macos
    fi
    echo "libVLC $VLC_VERSION is already in $DEST"
    exit 0
  fi
fi

prepare_windows() {
  local url="https://get.videolan.org/vlc/$VLC_VERSION/win64/vlc-$VLC_VERSION-win64.zip"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  echo "Downloading $url"
  curl -fL "$url" -o "$tmp/vlc.zip"
  local sum
  sum="$(curl -fsSL "$url.sha256" | cut -d' ' -f1)"
  echo "$sum *$tmp/vlc.zip" | sha256sum -c -
  # Windows' own tar, which reads zips: Git Bash may have no unzip (GitHub's
  # runners don't), and its tar can't.
  "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf "$(cygpath -w "$tmp/vlc.zip")" -C "$(cygpath -w "$tmp")"
  local src="$tmp/vlc-$VLC_VERSION"

  # VLC's own layout: libVLC finds plugins/ and lua/ next to libvlccore.dll.
  rm -rf "$DEST"
  mkdir -p "$DEST"
  cp "$src/libvlc.dll" "$src/libvlccore.dll" "$DEST/"
  cp -r "$src/plugins" "$DEST/plugins"
  prune_plugins dll
  # Lua scripts (sites like Vimeo, playlist parsers) and HRTF data.
  cp -r "$src/lua" "$src/hrtfs" "$DEST/"
  # Presets for projectM, where VLC looks for them; it comes with none.
  mkdir -p "$DEST/visualization"
  cp "$ROOT/assets/projectm/"*.milk "$DEST/visualization/"
  # A plugin cache makes libVLC start faster. libVLC checks each plugin's
  # modification time against it, and the NSIS installer keeps times only
  # to 2 seconds: a plugin copied in an odd second looks stale once
  # installed, and libVLC loads it again on every launch. One even second
  # for all of them survives the rounding.
  local stamp=$(( $(date +%s) / 2 * 2 ))
  find "$DEST/plugins" -type f -exec touch -d "@$stamp" {} +
  "$src/vlc-cache-gen.exe" "$DEST/plugins"
}

prepare_macos() {
  local app="${1:-/Applications/VLC.app}"
  local installed
  installed="$(defaults read "$app/Contents/Info.plist" CFBundleShortVersionString 2>/dev/null || true)"
  if [[ -z "${1:-}" && "$installed" != "$VLC_VERSION" ]]; then
    # An installed VLC of another version isn't what we ship.
    app=""
  elif [[ -n "${1:-}" && "$installed" != "$VLC_VERSION" ]]; then
    echo "Warning: $app is VLC $installed, not $VLC_VERSION" >&2
  fi
  if [[ ! -d "$app/Contents/MacOS/lib" ]]; then
    local arch flavour url
    arch="$(uname -m)"
    [[ "$arch" == "x86_64" ]] && flavour="intel64" || flavour="arm64"
    url="https://get.videolan.org/vlc/$VLC_VERSION/macosx/vlc-$VLC_VERSION-$flavour.dmg"
    tmp="$(mktemp -d)"
    echo "Downloading $url"
    curl -fL "$url" -o "$tmp/vlc.dmg"
    local sum
    sum="$(curl -fsSL "$url.sha256" | cut -d' ' -f1)"
    echo "$sum *$tmp/vlc.dmg" | shasum -a 256 -c -
    hdiutil attach -nobrowse -readonly -mountpoint "$tmp/mnt" "$tmp/vlc.dmg" >/dev/null
    trap 'hdiutil detach "$tmp/mnt" >/dev/null 2>&1 || true; rm -rf "$tmp"' EXIT
    app="$tmp/mnt/VLC.app"
  fi

  local src="$app/Contents/MacOS"
  echo "Copying libVLC from $src"
  rm -rf "$DEST"
  mkdir -p "$DEST/share"
  # Resolve symlinks (libvlc.dylib -> libvlc.5.dylib) so bundling copies real files.
  rsync -aL "$src/lib/" "$DEST/lib/"
  rsync -a "$src/plugins/" "$DEST/plugins/"
  prune_plugins dylib
  # Lua scripts (sites like Vimeo, playlist parsers) and HRTF data.
  rsync -a "$src/share/lua" "$src/share/hrtfs" "$DEST/share/"
  make_plugin_cache_macos
}

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) prepare_windows ;;
  *) prepare_macos "$@" ;;
esac

echo "$VLC_VERSION" >"$DEST/VERSION"
echo "$PRUNE_VERSION" >"$DEST/PRUNE_VERSION"

du -sh "$DEST"
