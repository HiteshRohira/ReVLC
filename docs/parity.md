# Features and status

What ReVLC supports today across macOS, Windows and experimental Linux builds,
plus a few larger items still on the list. ReVLC bundles libVLC and its codecs
and plugins on macOS and Windows (and uses your distribution's libVLC on Linux),
so it plays what VLC plays.

- [x] supported   - [ ] not yet supported

## Playback
- [x] Play / pause / stop, seek bar, jump with keyboard (±5 s, ±30 s, 0–90%)
- [x] Click the video to play or pause, double-click for fullscreen
- [x] Playback speed (0.25×–4×)
- [x] Frame step
- [x] Previous / next, restart on "previous" after 3 s
- [x] Jump to time…
- [x] A–B loop
- [x] Chapters on the seek bar *(engine)*
- [x] Chapter and title menu
- [x] Bookmarks
- [x] Resume where you left off
- [x] Remembers the audio and subtitle tracks (and added subtitle files) picked for each video
- [x] Recent media and "continue watching" with thumbnails
- [x] Sleep timer

## Opening media
- [x] Open files (dialog, multiple), drag and drop, command line, Finder "Open With"
- [x] Open network URL: HTTP(S), HLS, DASH, RTSP, RTMP, UDP *(engine)*
- [x] Vimeo, Dailymotion and similar via VLC's Lua scripts *(engine)*. YouTube is out: VLC 3.0.24 removed its broken youtube.lua.
- [x] Open folder (recursive, natural sort)
- [x] Open disc: DVD with menus (arrow keys or mouse), Blu-ray (unencrypted; no BD-J menus), audio CD, VCD, ISO *(engine)*
- [x] Capture devices: webcam, microphone, screen *(engine)*

## Playlist
- [x] Queue, double-click to play, remove, clear
- [x] Drag to reorder
- [x] Repeat (off / all / one), shuffle (each item once, then the queue ends, or starts another round with Repeat all)
- [x] Save / load M3U, XSPF, PLS
- [x] Search and sort
- [x] Library folders with thumbnails, grouped by subfolder
- [x] Library metadata and artwork (titles, posters, seasons)
- [x] Music library: albums and songs, from tags and cover art
- [x] Saved playlists: make from the queue or files, import, rename, delete

## Subtitles
- [x] Embedded track selection (SRT, ASS/SSA, PGS, VobSub, WebVTT, DVB…) *(engine)*
- [x] Subtitles turn on automatically in your system languages
- [x] Load external subtitle file (dialog or drag and drop)
- [x] Subtitle delay
- [x] Text encoding override
- [x] Font, size, colour, opacity, outline, shadow, background, position
- [ ] Secondary subtitle track. Needs libVLC 4: libVLC 3 can only show one subtitle track at a time (VLC 3.0 desktop can't either).
- [x] Teletext
- [x] Online subtitle search, by the file's hash or by title, like VLC's VLSub (OpenSubtitles.com; its old .org service, which VLC 3.0.24's VLSub uses, is closed to other apps)

## Audio
- [x] Audio track selection
- [x] Volume up to 150% from the slider (200% from the keyboard), mute
- [x] Audio delay
- [x] Output device selection
- [x] Equaliser with presets
- [x] Compressor, spatialiser, stereo widener, normalisation, pitch
- [x] Stereo mode (left / right / reverse / mono)
- [x] S/PDIF passthrough
- [x] Visualisations: spectrometer, scope, spectrum, VU meter and Goom; on Windows also projectM and the 3D spectrum, which libVLC 3 can't draw inside another program's window elsewhere

## Video
- [x] Aspect ratio override
- [x] Crop
- [x] Deinterlace
- [x] Snapshot (saved to the Desktop on macOS, Pictures on Windows)
- [x] Fullscreen
- [x] Zoom and pan: ⌘= and ⌘− (Ctrl on Windows), a pinch, or ⌘ and the wheel; drag the picture or press ⌥ and an arrow to move it, ⇧Z to reset. Not on Linux yet: libVLC draws to memory there and ignores zoom and crop.
- [x] Rotate / flip
- [x] Colour adjustments (brightness, contrast, hue, saturation, gamma)
- [x] Sharpen and other effects
- [x] Logo and marquee overlays
- [x] Video track selection
- [x] Always on top
- [x] Mini player: the window made small, always on top and drawn to the corners of the screen (VLC has only its minimal interface)
- [ ] System picture-in-picture. macOS's built-in picture-in-picture needs us to pass it video frames ourselves instead of letting libVLC draw into the window, which costs performance.
- [ ] HDR shown as HDR on XDR displays. libVLC 3 converts HDR to SDR on macOS, so this likely needs libVLC 4.

## Convert, stream and record
- [x] Convert / save to another format (VLC's profiles and your own, a queue, no re-encoding where the format allows it)
- [x] Stream to the network (HTTP, RTSP, RTP, UDP). Watchers can't be counted: libVLC doesn't say who is connected
- [x] Record while playing (saved to Movies on macOS, Videos on Windows; seeking ends the recording, as libVLC can't seek while it records)

## Network and casting
- [ ] Chromecast
- [ ] UPnP / DLNA browsing. Servers found on the network are listed under Network shares and open through libVLC, but this has not been tried against a real server yet.
- [x] SMB, SFTP, FTP, NFS browsing. SMB shares are mounted by macOS (VLC 3 for macOS has no SMB of its own) or read as `\\server\share` paths on Windows; the rest go through libVLC.
- [ ] SAP announcements. Listed under Network shares when found; not tried against a real announcer yet.
- [x] Internet radio directory (radio-browser.info), with favourites
- [x] Podcasts: search Apple's directory, subscribe, add a feed by URL, import and export OPML

## Control
- [x] Keyboard shortcuts (VLC-style) and a shortcut overlay (`?`)
- [x] Configurable shortcuts
- [x] macOS menu bar (File, Playback, Audio, Video, Subtitles, Window, Help)
- [x] Mouse wheel (up and down, sideways) and gesture actions, with VLC's defaults and gestures (Settings → General → Mouse and trackpad)
- [x] Media keys and the system's player controls on macOS (Now Playing) and Windows (media flyout), with title, artist and cover, also in the background
- [ ] The same on Linux (MPRIS)
- [ ] Web interface and remote control
- [x] Command-line options

## Settings and extras
- [x] Simple preferences, with VLC's defaults (General, Video, Audio, Subtitles, Input and codecs, Shortcuts)
- [x] Advanced preferences (every libVLC option)
- [x] Per-file settings
- [x] Media information and codec details
- [x] Statistics and log viewer
- [x] Lua extensions, called add-ons here: VLC 3's extension API, run only once allowed *(see [extensions.md](extensions.md))*

## Platforms
- [x] macOS (Apple Silicon), libVLC bundled in the app
- [ ] Signed and notarised macOS builds (planned once the project takes off)
- [x] Windows 10 and 11 (x64), libVLC bundled in the installer
- [ ] Signed Windows builds (planned once the project takes off)
- [ ] Linux (experimental `.deb` available for Mint 22 / Ubuntu 24.04 x64)
