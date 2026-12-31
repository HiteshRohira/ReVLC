# ReVLC

A modern, lightweight media player built on libVLC.

**[revlc.vercel.app](https://revlc.vercel.app)** · [Download](https://github.com/HiteshRohira/ReVLC/releases/tag/v0.2.17-alpha) · [Discussions](https://github.com/HiteshRohira/ReVLC/discussions) · [Issues](https://github.com/HiteshRohira/ReVLC/issues)

ReVLC pairs VLC's playback engine with a faster, cleaner interface. It is ready
for everyday use on macOS and Windows, with experimental Linux builds available
to try. Feedback and bug reports are welcome.

![ReVLC paused on Cassiopeia A](docs/screenshot.webp)

<sub>Cassiopeia A · ESA/Webb. Footage credits are under [Credits](#credits).</sub>

<details>
<summary><b>More screenshots</b></summary>
<br>

Click any screenshot for full size, or browse [docs/screenshots](docs/screenshots).

<table>
  <tr>
    <td width="50%"><a href="docs/screenshots/home.webp"><img src="docs/screenshots/home.webp" alt="Home: Continue watching and Recently added"></a><br><b>Home</b>: continue watching and recently added</td>
    <td width="50%"><a href="docs/screenshots/library.webp"><img src="docs/screenshots/library.webp" alt="Videos: a show's episodes with titles and durations"></a><br><b>Library</b>: shows grouped by season, with episode titles</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/menu.webp"><img src="docs/screenshots/menu.webp" alt="The player menu"></a><br><b>Player menu</b>: speed, audio, picture, effects, chapters, A–B loop, bookmarks, sleep timer</td>
    <td><a href="docs/screenshots/subtitles-menu.webp"><img src="docs/screenshots/subtitles-menu.webp" alt="The subtitles menu"></a><br><b>Subtitles</b>: tracks, external files, online search, delay</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/queue.webp"><img src="docs/screenshots/queue.webp" alt="The Up next queue"></a><br><b>Up next</b>: search, sort, save as M3U, PLS or XSPF</td>
    <td><a href="docs/screenshots/disc.webp"><img src="docs/screenshots/disc.webp" alt="The Open disc dialog"></a><br><b>Open disc</b>: DVD, Blu-ray, audio CD, VCD, ISO</td>
  </tr>
  <tr>
    <td><a href="docs/screenshots/settings-subtitles.webp"><img src="docs/screenshots/settings-subtitles.webp" alt="Settings: Subtitles with a live preview"></a><br><b>Settings</b>: subtitle styling with a live preview</td>
    <td><a href="docs/screenshots/settings-shortcuts.webp"><img src="docs/screenshots/settings-shortcuts.webp" alt="Settings: Shortcuts"></a><br><b>Settings</b>: editable, VLC-style shortcuts</td>
  </tr>
</table>

</details>

## Highlights

- **Plays what VLC plays:** MKV, MP4, HEVC, AV1, FLAC, ASS/PGS subtitles, DVDs,
  unencrypted Blu-rays, network streams and capture devices, powered by libVLC 3
  (bundled on macOS and Windows).
- **Library and playlists:** Continue watching with thumbnails, folder-based
  video and music libraries, and M3U/PLS/XSPF playlists.
- **Thoughtful playback controls:** Seek-bar chapter markers and frame previews,
  speed 0.25×–4×, A–B loop, bookmarks, sleep timer, zoom/pan, mini player and
  media keys.
- **Subtitles built in:** Automatic system-language selection, live-preview
  styling, and online subtitle search via OpenSubtitles.com.
- **Audio, video and beyond:** Equaliser, audio/video effects, visualisations,
  per-video remembered settings, podcasts, internet radio, network shares (SMB,
  SFTP, FTP, NFS), plus convert, record and network streaming.
- **Familiar and configurable:** Editable VLC-style shortcuts, command-line
  flags, and every libVLC advanced option under **Settings → Advanced**.
- **Add-ons (experimental):** Extend ReVLC with Lua add-ons. They're new, so
  they may change or need an update after ReVLC does.

## Install

### macOS (Apple Silicon, macOS 11+)

Download `ReVLC-0.2.17-alpha-arm64.dmg` from [Releases](../../releases) and drag
ReVLC to Applications.

Builds are not notarised yet; notarised builds will follow once the project
takes off. On first launch, if macOS blocks the app, open **System Settings →
Privacy & Security** and choose **Open Anyway** (or right-click ReVLC and choose
**Open** on older macOS), or run:

```sh
xattr -cr /Applications/ReVLC.app
```

After that, ReVLC updates itself (**Settings → General → Updates**).

### Windows (10 and 11, 64-bit)

Download `ReVLC-0.2.17-alpha-x64-setup.exe` from [Releases](../../releases) and
run it. It installs for the current user with no admin rights required, and
updates itself automatically.

The installer is not code-signed yet; signed builds will follow once the project
takes off. If SmartScreen warns you, choose **More info → Run anyway**.

### Linux (experimental, Mint 22.x / Ubuntu 24.04 x64)

Download `ReVLC-0.2.17-alpha-amd64.deb` from [Releases](../../releases) and
install it with APT (which pulls in your distribution's libVLC 3 and plugins):

```sh
sudo apt install ./ReVLC-0.2.17-alpha-amd64.deb
```

Launch ReVLC from your application menu or run `revlc`. Experimental Linux
builds target X11 / XWayland with software decoding (video output capped at
1080p; zoom, pan and crop aren't supported yet) and update manually by
installing a newer `.deb`. Feedback from Linux users is especially welcome.

## Documentation

- [Command line and troubleshooting](docs/cli.md): flags, per-video options and the Messages log window
- [Supported features and status](docs/parity.md): full feature breakdown across macOS, Windows and Linux
- [Building from source and releasing](docs/development.md): stack overview, build instructions and release process
- [Analytics](docs/analytics.md): exact telemetry events and how playback timings are measured

## Privacy

ReVLC sends anonymous usage statistics (app version, computer type, start/seek
speed, and media format/resolution) to help catch playback issues. Never file
names, titles or links. Turn it off any time in **Settings → General →
Privacy**. Details in [docs/analytics.md](docs/analytics.md).

**Find subtitles online…** contacts [OpenSubtitles.com](https://www.opensubtitles.com)
only when you open it, sending the title, season/episode, preferred languages,
and (for local files) size and a partial file hash. Signing in is optional.

## Feedback and contributing

Bug reports are welcome in [Issues](../../issues), and general feedback or
Linux testing notes are welcome in [Discussions](../../discussions). If you'd
like to contribute code, see [docs/development.md](docs/development.md) to get
a local build running.

## Credits

The screenshots show a demo folder, "Deep Sky", made from these clips (chapter markers and captions added):

- [Pan of Cassiopeia A](https://esawebb.org/videos/weic2311a/): NASA, ESA, CSA, D. Milisavljevic (Purdue University), T. Temim (Princeton University), I. De Looze (UGent), J. DePasquale (STScI), N. Bartmann (ESA/Webb), M. Zimani (ESA/Webb). [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Pan of Westerlund 2](https://esawebb.org/videos/potm2512a/): ESA/Webb, NASA & CSA, V. Almendros-Abad, M. Guarcello, K. Monsch, the EWOCS team, N. Bartmann (ESA/Webb). [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Solar flare, April 17, 2016](https://svs.gsfc.nasa.gov/12224): NASA's Goddard Space Flight Center/SDO.

The subtitle preview in Settings, which ships with the app, is a still from [Tears of Steel](https://studio.blender.org/projects/tears-of-steel/), (CC) Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).

Subtitles provided by [OpenSubtitles.com](https://www.opensubtitles.com).

## Licence

Copyright (C) 2026 Hitesh Rohira

ReVLC is free software under the GPL-3.0-or-later ([LICENSE](LICENSE)).

The macOS and Windows apps bundle libVLC 3.0.24 (LGPL-2.1-or-later) and VLC
plugins (mostly GPL-2.0-or-later) from [VideoLAN](https://www.videolan.org/).
Their source code, including the build recipes for bundled libraries (`contrib/`
in the tarball), is in
[VideoLAN's 3.0.24 download folder](https://download.videolan.org/pub/videolan/vlc/3.0.24/).
The experimental Linux package uses the distribution's libVLC and VLC plugins;
their source and notices come from the distribution.

Licence texts and third-party dependency notices are in [licenses/](licenses/)
and included in installed copies.

"VLC" is a trademark of VideoLAN. ReVLC is an independent project and is not
affiliated with or endorsed by VideoLAN.
