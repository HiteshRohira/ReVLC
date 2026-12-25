# ReVLC

A modern, lightweight media player built on libVLC.

**[revlc.vercel.app](https://revlc.vercel.app)** · [Download the alpha](https://github.com/HiteshRohira/ReVLC/releases/tag/v0.2.17-alpha)

ReVLC aims for full VLC feature parity with a cleaner, faster UI. It is early:
see the [feature parity checklist](docs/parity.md) for what works today and
what's next.

![ReVLC paused on Cassiopeia A](docs/screenshot.webp)

<sub>Cassiopeia A · ESA/Webb. Footage credits are under [Credits](#credits).</sub>

<details>
<summary><b>More screenshots</b></summary>
<br>

Click any screenshot for the full size, or browse [docs/screenshots](docs/screenshots).

<table>
  <tr>
    <td width="50%"><a href="docs/screenshots/home.webp"><img src="docs/screenshots/home.webp" alt="Home: Continue watching and Recently added"></a><br><b>Home</b>: continue watching and recently added</td>
    <td width="50%"><a href="docs/screenshots/library.webp"><img src="docs/screenshots/library.webp" alt="Videos: a show's episodes with titles and durations"></a><br><b>Library</b>: shows grouped by season, with episode titles</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/menu.webp"><img src="docs/screenshots/menu.webp" alt="The player menu"></a><br><b>Player menu</b>: speed, audio, crop, chapters, A–B loop, bookmarks, sleep timer</td>
    <td><a href="docs/screenshots/chapters.webp"><img src="docs/screenshots/chapters.webp" alt="The chapters page of the player menu"></a><br><b>Chapters</b></td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/subtitles-menu.webp"><img src="docs/screenshots/subtitles-menu.webp" alt="The subtitles menu"></a><br><b>Subtitles</b>: tracks, external files, delay</td>
    <td><a href="docs/screenshots/queue.webp"><img src="docs/screenshots/queue.webp" alt="The Up next queue"></a><br><b>Up next</b>: search, sort, save as M3U, PLS or XSPF</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/jump.webp"><img src="docs/screenshots/jump.webp" alt="The Jump to time dialog"></a><br><b>Jump to time</b> (⌘T)</td>
    <td><a href="docs/screenshots/disc.webp"><img src="docs/screenshots/disc.webp" alt="The Open disc dialog"></a><br><b>Open disc</b>: DVD, Blu-ray, audio CD, VCD, ISO</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/settings-general.webp"><img src="docs/screenshots/settings-general.webp" alt="Settings: General"></a><br><b>Settings</b>: General</td>
    <td><a href="docs/screenshots/settings-subtitles.webp"><img src="docs/screenshots/settings-subtitles.webp" alt="Settings: Subtitles with a live preview"></a><br><b>Settings</b>: subtitle styling with a live preview</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/settings-shortcuts.webp"><img src="docs/screenshots/settings-shortcuts.webp" alt="Settings: Shortcuts"></a><br><b>Settings</b>: editable, VLC-style shortcuts</td>
    <td></td>
  </tr>
</table>

</details>

## Stack

- **Engine:** libVLC 3 (the same engine as VLC), loaded at runtime
- **Core:** Rust (player state, playlist, events)
- **UI:** Tauri 2 + Svelte 5, rendered by the system web view
- **Video:** libVLC draws into a native view placed under a transparent web
  view, so the HTML controls sit on top of hardware-decoded video

See [docs/plan.md](docs/plan.md) for the reasoning and milestones.

## Install (macOS, Apple Silicon)

Download the `.dmg` from [Releases](../../releases) and drag ReVLC to
Applications. Builds aren't notarised yet, so the first time, right-click
ReVLC and choose **Open**, or run `xattr -cr /Applications/ReVLC.app`.
After that, ReVLC updates itself (Settings → General → Updates).

## Install (Windows 10 and 11, 64-bit)

Download `ReVLC-<version>-alpha-x64-setup.exe` from [Releases](../../releases)
and run it; it installs for the current user, no admin rights needed. The
installer isn't code-signed yet, so if SmartScreen warns about it, choose
**More info** → **Run anyway**.

## Command line

ReVLC takes files, folders and URLs like VLC does, plus some of VLC's options:

```sh
# macOS
/Applications/ReVLC.app/Contents/MacOS/revlc [options] [files or URLs…]
# Windows
"%LOCALAPPDATA%\ReVLC\revlc.exe" [options] [files or URLs…]
```

| Option | What it does |
| --- | --- |
| `--fullscreen`, `-f` | Go fullscreen when the video starts |
| `--start-time=SECONDS` | Start what's opened at this point (instead of where you left off) |
| `--stop-time=SECONDS`, `--run-time=SECONDS` | Stop at this point, or after this long |
| `--random` | Shuffle the queue |
| `--loop`, `--repeat` | Repeat the whole queue, or the file that's playing |
| `--play-and-exit` | Quit once the queue has played to its end |
| `--no-audio`, `--no-video` | Play without sound, or without picture |
| `--` | Everything after it is a file, even if it starts with `-` |

Any other `--option` goes to libVLC, so most of VLC's command-line options
work, such as `--network-caching=3000` or `--deinterlace-mode=yadif`. Give
values with `=` (a number after an option, as in `--network-caching 3000`,
works too). Options libVLC doesn't know are dropped with a notice rather than
stopping ReVLC from starting. Options that would replace ReVLC's window or
interface, send the video elsewhere, or move libVLC's settings and plugins
(`--intf`, `--vout`, `--sout`, `--config`, `--reset-config`, `--help` and
similar) are ignored, also with a notice.

The same options can be kept in Settings › Advanced, which lists every one
libVLC and its plugins have, like VLC's Preferences with "Show settings: All".
If ReVLC doesn't start properly after a change there, it starts without them
the next time and says so.

Options given on the command line override the same setting in Settings,
Advanced included, until ReVLC quits. On Windows, if ReVLC is already running, it plays the new
files (with their `--start-time` and friends) and ignores the other options.

For one video or stream, **Open URL › More options** takes the same options
in VLC's `:network-caching=3000` form, and the player menu's **Remember for
this video** keeps them with the speed, delays, picture and sound you set.

## When something doesn't play

**Messages** (⇧⌘M, Ctrl+M on Windows) shows what libVLC and ReVLC have to
say, like VLC's window of the same name. Errors and warnings are there after
the fact; to see everything, choose it in the panel first and then play the
file again. Passwords and the values in web addresses' queries are hidden,
in what you copy or save too, but file names aren't.

## Building

### Experimental Linux Mint 22.x (Intel/AMD 64-bit)

Download the experimental x64 `.deb` from [Releases](../../releases) for
Linux Mint 22.x or Ubuntu 24.04, and install it:

```sh
sudo apt install ./ReVLC-0.2.17-alpha-amd64.deb
```

APT installs libVLC 3 and its plugins from your distribution. Launch ReVLC
from the application menu or run `revlc`. (Visualisations need
`vlc-plugin-visualization`, which APT adds unless told not to.) These experimental packages don't
self-update; install a newer `.deb` to update. Development packages and smoke-test
evidence are also available from the **Linux build** workflow in GitHub Actions.

Video uses X11, including XWayland in a Wayland session. Mint's default
Cinnamon X11 session is the initial target. This first Linux build uses
software decoding and GTK compositing, with video output capped at 1080p
to limit CPU copies; larger files still play, scaled down. Hardware video
output is reserved for a later build. Native Wayland, Mint 21.x,
ARM builds, and automatic audio-CD detection aren't supported by this build.
Camera capture uses Video4Linux2, microphone capture uses the default
PulseAudio/PipeWire source, and screen capture covers the X11 desktop.

To build on Mint 22.x / Ubuntu 24.04:

```sh
sudo apt install build-essential libwebkit2gtk-4.1-dev libssl-dev librsvg2-dev libx11-dev patchelf \
  libvlc5 libvlccore9 vlc-plugin-base vlc-plugin-video-output vlc-plugin-visualization ffmpeg
npm ci
npm run build:app
```

Seek bar previews use native OS hardware decoders on macOS (VideoToolbox) and
Windows (Media Foundation + D3D11VA) with an in-memory LRU cache — no FFmpeg
sidecar is bundled. On Linux, ReVLC uses the distribution's `ffmpeg` package
(decoding keyframes on the GPU through VA-API or NVDEC where available) and
falls back to libVLC if it isn't installed. Video files played over HTTP(S)
get previews too, on macOS and Windows: their keyframes are read with range
requests.

Video files played over HTTP(S) go through a small local cache
(`src-tauri/src/webcache.rs`) that keeps what's been downloaded, so seeking
back and forth doesn't open a new connection for every step libVLC's demuxer
takes. It can be turned off in Settings → Input & codecs.

Use Rust stable and Node 22+. The package is written to
`src-tauri/target/release/bundle/deb/`; no updater signing key is needed.

### macOS and Windows

Requirements: Rust, Node 20+. On Windows, run the scripts from Git Bash.

```sh
npm install
npm run prepare:vlc   # macOS: copies libVLC from /Applications/VLC.app or downloads VLC 3; Windows: downloads VLC 3
npm run tauri dev     # run in development
npm run build:app     # macOS: ReVLC.app and a .dmg; Windows: an NSIS installer (both in src-tauri/target/release/bundle)
```

`prepare:vlc` puts libVLC (libraries, plugins and Lua scripts, about 90 MB)
in `src-tauri/vlc`, which is bundled into the app. Without it, development
builds fall back to an installed VLC.app. Set `REVLC_VLC_DIR` to use libVLC
from somewhere else (a directory with `lib/`, `plugins/` and `share/`; on
Windows, VLC's own layout with the DLLs next to `plugins/` and `lua/`).

### Releasing

Releases are built on GitHub Actions, for free on this public repo:

1. Bump the version in `package.json`, `src-tauri/tauri.conf.json` and
   `src-tauri/Cargo.toml`. If dependencies changed, run
   `scripts/third-party-licenses.sh` (needs `cargo install cargo-about --locked --features cli`)
   to update the notices in `licenses/`. Commit and push.
2. Run the **Release** workflow (Actions → Release → Run workflow, or
   `gh workflow run release.yml -f notes="What changed"`) on main. It builds
   macOS and Windows straight away and, once it has confirmed that commit's
   checks, UI checks and engine tests passed on main (it doesn't run them
   again), makes a draft pre-release, attaches the files, and merges both
   into the update manifest. It won't rebuild a published release.
3. Download the run's `latest-json` artifact into `site/`
   (`gh run download <run id> -n latest-json -D site`) and commit it.
4. For Linux, run **Linux build** on the same commit, confirm its installed-package
   smoke test passes, and attach the `.deb` from `ReVLC-linux-mint-x64` to the
   draft release. Linux is deliberately absent from the updater manifest.
5. Update the version and download URLs in this README and `site/index.html`.
   Publish the release, then deploy the site; installed copies see the update:

```sh
cd site && vercel deploy --prod
```

Updates are signed with the key in the `TAURI_SIGNING_PRIVATE_KEY` secret
(a copy of `~/.tauri/revlc-updater.key`); installed copies only accept
updates signed with it. `npm run build:app` and `scripts/release-files.sh`
still build and collect a release locally, signed with that file.

"Find subtitles online…" needs an [OpenSubtitles API key](https://www.opensubtitles.com/en/consumers)
(free, with "Allow anonymous downloads" on), read from `REVLC_OPENSUBTITLES_KEY`
when the app is built; the workflows pass the secret of that name. A build
without one asks each person for a key of their own. OpenSubtitles' [terms](https://opensubtitles.stoplight.io/docs/opensubtitles-api/f43c0749230b3-terms-of-use-for-integrators)
ask for the credit in the search window and on the site, and releases must have
the key built in: apps may not make people create one.

## Privacy

ReVLC sends usage statistics with no personal information: the app version,
the kind of computer, how quickly videos start and seek, and what kind of
video played (codec, resolution, length, time watched). Never file names,
titles or links. Turn it
off in Settings → General → Privacy. Details in [docs/analytics.md](docs/analytics.md).

"Find subtitles online…" asks [OpenSubtitles.com](https://www.opensubtitles.com),
and only when you open it. It sends the video's title, season and episode, your
subtitle languages, and for a file its size and a fingerprint (a hash of its
first and last 64 KB); your user name and password only if you sign in.
Windows keeps the login in Credential Manager. On macOS and Linux it's in
`opensubtitles-login` in ReVLC's data folder, a plain file only your user
account can read, so the password isn't saved: just a token that works for a
day (and your own API key, if you use one). It isn't in the Mac's Keychain
because macOS would ask for your password after every ReVLC update.

## Known issues

- Subtitles can overlap the control bar while it's visible (Settings → Subtitles → "Raise subtitles by" moves them up).
- HDR is tone-mapped to SDR by libVLC 3 (true HDR on XDR displays is milestone M2).
- Linux support is experimental; see the Mint 22.x build instructions above. Zoom, pan and crop have no effect there yet.
- Windows: the installer isn't code-signed yet.

## Contributing

Pick an unchecked item in [docs/parity.md](docs/parity.md). Most "engine"
items only need UI and a thin command in `src-tauri/src/vlc.rs`.

## Credits

The screenshots show a demo folder, "Deep Sky", made from these clips (chapter markers and captions added):

- [Pan of Cassiopeia A](https://esawebb.org/videos/weic2311a/): NASA, ESA, CSA, D. Milisavljevic (Purdue University), T. Temim (Princeton University), I. De Looze (UGent), J. DePasquale (STScI), N. Bartmann (ESA/Webb), M. Zimani (ESA/Webb). [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Pan of Westerlund 2](https://esawebb.org/videos/potm2512a/): ESA/Webb, NASA & CSA, V. Almendros-Abad, M. Guarcello, K. Monsch, the EWOCS team, N. Bartmann (ESA/Webb). [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Solar flare, April 17, 2016](https://svs.gsfc.nasa.gov/12224): NASA's Goddard Space Flight Center/SDO.

The subtitle preview in Settings, which ships with the app, is a still from [Tears of Steel](https://studio.blender.org/projects/tears-of-steel/), (CC) Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).

## License

Copyright (C) 2026 Hitesh Rohira

ReVLC is free software under the GPL-3.0-or-later ([LICENSE](LICENSE)).

The macOS and Windows apps bundle libVLC 3.0.24 (LGPL-2.1-or-later) and VLC plugins (mostly
GPL-2.0-or-later) from [VideoLAN](https://www.videolan.org/). Their source
code, including the build recipes for the libraries the plugins contain
(`contrib/` in the tarball), is in
[VideoLAN's 3.0.24 download folder](https://download.videolan.org/pub/videolan/vlc/3.0.24/).
The experimental Linux package uses the distribution's libVLC and VLC
plugins; their source and notices come from the distribution.

The licence texts for everything the app ships, and the notices for its Rust
and JavaScript dependencies, are in [licenses/](licenses/). Installed copies
have them too.

"VLC" is a trademark of VideoLAN. ReVLC is an independent project and is not
affiliated with or endorsed by VideoLAN.
