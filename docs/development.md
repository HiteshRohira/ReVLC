# Building from source and releasing

## Stack

- **Engine:** libVLC 3 (the same engine as VLC), loaded at runtime
- **Core:** Rust (player state, playlist, library, events)
- **UI:** Tauri 2 + Svelte 5, rendered by the system web view
- **Video:** libVLC draws into a native view placed under a transparent web
  view, so the HTML controls sit on top of hardware-decoded video

Subtitle sync (`subsync.rs`) needs no FFmpeg either: ReVLC cuts the sound out of
the file, or out of what the web cache or a torrent already has of it, and
libVLC decodes that in a player of its own (`soundtrack.rs`).

Seek-bar previews use native OS hardware decoders on macOS (VideoToolbox) and
Windows (Media Foundation + D3D11VA) with an in-memory LRU cache, so no FFmpeg
sidecar is bundled. On Linux, ReVLC uses the distribution's `ffmpeg` package
(decoding keyframes on the GPU through VA-API or NVDEC where available) and
falls back to libVLC if it isn't installed. Video files played over HTTP(S) get
previews on macOS and Windows using range requests, and go through a small local
cache (`src-tauri/src/webcache.rs`) so seeking doesn't reopen connections on
every demuxer step (toggleable in **Settings → Input and codecs**).

## Building on macOS and Windows

Requirements: Rust stable, Node 20.19+ or 22.12+. On Windows, run the scripts from Git Bash.

```sh
npm install
npm run prepare:vlc   # macOS: copies libVLC from /Applications/VLC.app or downloads VLC 3; Windows: downloads VLC 3
npm run tauri dev     # run in development
npm run build:local   # macOS: ReVLC.app; Windows: fast local NSIS installer (zlib)
```

The build is written to `src-tauri/target/release/bundle`. On macOS,
`scripts/make-dmg.sh` then packs it into a `.dmg`. `npm run build:local` leaves
out the update files (which only the project's private key can sign) and uses
faster `zlib` NSIS compression on Windows; a plain `npm run tauri build` makes
the app but ends with an error about that key, and `npm run build:app`, which
releases use (with solid `lzma` NSIS compression on Windows), doesn't start
without it.

`prepare:vlc` places libVLC (libraries, plugins and Lua scripts, ~90 MB) in
`src-tauri/vlc`, which is bundled into the app. Without it, macOS development
builds fall back to an installed `/Applications/VLC.app`. Set `REVLC_VLC_DIR` to
point to libVLC somewhere else (a directory with `lib/`, `plugins/` and
`share/`, or on Windows VLC's own layout with the DLLs next to `plugins/` and
`lua/`).

The build stops if `src-tauri/vlc` holds files from another VLC version or an
older plugin set than `scripts/prepare-libvlc.sh` prepares. Run `npm run
prepare:vlc` again to replace them.

## Building on Linux (Mint 22.x / Ubuntu 24.04 x64)

Requirements: Rust stable, Node 22.12+.

```sh
sudo apt install build-essential libwebkit2gtk-4.1-dev libssl-dev librsvg2-dev libx11-dev patchelf \
  libvlc5 libvlccore9 vlc-plugin-base vlc-plugin-video-output vlc-plugin-visualization ffmpeg
npm ci
npm run build:app
```

The `.deb` package is written to `src-tauri/target/release/bundle/deb/`; no
updater signing key is needed. Development packages and smoke-test artefacts are
also available from the **Linux build** workflow in GitHub Actions.

Current experimental Linux notes:

- Targets X11 (including XWayland in a Wayland session), with Mint's default
  Cinnamon X11 session as the initial target.
- Uses software decoding and GTK compositing, with video output capped at 1080p
  to limit CPU copies (larger files still play, scaled down). Hardware video
  output is planned for a later build.
- Native Wayland, Mint 21.x, ARM builds, zoom/pan/crop and automatic audio-CD
  detection are not supported yet.
- Camera capture uses Video4Linux2, microphone capture uses the default
  PulseAudio/PipeWire source, and screen capture covers the X11 desktop.

## Releasing

Releases are built on GitHub Actions:

1. Bump the version in `package.json`, `src-tauri/tauri.conf.json` and
   `src-tauri/Cargo.toml`. If dependencies changed, run
   `scripts/third-party-licenses.sh` (needs `cargo install cargo-about --locked --features cli`)
   to update the notices in `licenses/`. Commit and push.
2. Run the **Release** workflow (Actions → Release → Run workflow, or
   `gh workflow run release.yml -f notes="What changed"`) on `main`. It builds
   macOS and Windows once that commit's checks, UI checks and engine tests have
   passed, creates a draft release, attaches the files, and merges both into the
   update manifest.
3. Download the run's `latest-json` artefact into `site/`
   (`gh run download <run id> -n latest-json -D site`) and commit it.
4. For Linux, run **Linux build** on the same commit, confirm its
   installed-package smoke test passes, and attach the `.deb` from
   `ReVLC-linux-mint-x64` to the draft release. Linux is deliberately absent
   from the updater manifest.
5. Update the version and download URLs in `README.md` and `site/index.html`.
   Publish the release, then deploy the site so installed copies see the update:

```sh
npm run deploy:site
```

   Always deploy the site with this command: it also publishes the add-ons
   (below). `vercel deploy` on its own fails, because they're missing.

Updates are signed with the key in the `TAURI_SIGNING_PRIVATE_KEY` secret
(or a local key file pointed to by `REVLC_UPDATER_KEY`); installed copies only
accept updates signed with it. `npm run build:app` and `scripts/release-files.sh`
also build and collect a signed release locally.

## Publishing an add-on update

The official add-ons are in `addons/`: a `.lua` file each, and `catalog.json`,
which says what each one is and does. They're built into the app, and the site
serves them too, so that installed copies of ReVLC get an update without a new
version of the app (see [Where add-ons come from](extensions.md#where-add-ons-come-from)).

1. Change the `.lua` file and raise its version, both in its `descriptor()` and
   in `catalog.json`. ReVLC goes by the version: without a higher one, nobody
   gets the change. Update `uses` if it does something new with people's things.
2. If it needs something of ReVLC's API that was added later, say so in its
   `descriptor()` with `revlc = 3` (the `revlc.version` it needs). Older copies
   of ReVLC then don't offer it. Without that line, it's taken to need the
   version in this checkout.
3. Merge it, then run `npm run deploy:site` on an up-to-date `main`.

A new add-on is one more file and entry. Its `id` has only a–z, 0–9 and `-`, and
its file is named after it (`my-addon` and `my-addon.lua`).

The command runs `scripts/site-addons.mjs`, which checks `addons/`, compares it
with what's published (a changed file needs a higher version) and fills
`site/addons/` with the files and the catalogue, with each file's SHA-256 added.
Then it deploys, and removes the folder again. Git ignores that folder, but the
Vercel CLI uploads it: the CLI goes by `.vercelignore`, not `.gitignore`. So
don't add a `.vercelignore` that leaves it out. `site/vercel.json` stops a
deployment without it.

Copies of ReVLC that read the list lately see the update within six hours, when
the Add-ons page is opened.

## Optional build-time secrets

- `REVLC_POSTHOG_KEY` and `REVLC_POSTHOG_HOST`: anonymous playback telemetry
  (disabled when unset, so local and contributor builds send nothing).
- `REVLC_OPENSUBTITLES_KEY`: [OpenSubtitles API key](https://www.opensubtitles.com/en/consumers)
  (free, with "Allow anonymous downloads" enabled) for "Find subtitles online…".
  A build without one asks each person for their own key. OpenSubtitles'
  [terms](https://opensubtitles.stoplight.io/docs/opensubtitles-api/f43c0749230b3-terms-of-use-for-integrators)
  require attribution in the search window and on the site, and published
  releases must bundle the key rather than asking users to create one.
