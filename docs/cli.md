# Command line and troubleshooting

## Command line

ReVLC takes files, folders and URLs like VLC does, plus many of VLC's options:

```sh
# macOS
/Applications/ReVLC.app/Contents/MacOS/revlc [options] [files or URLs…]
# Windows
"%LOCALAPPDATA%\ReVLC\revlc.exe" [options] [files or URLs…]
# Linux
revlc [options] [files or URLs…]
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

Any other `--option` goes to libVLC, so most of VLC's command-line options work,
such as `--network-caching=3000` or `--deinterlace-mode=yadif`. Give values with
`=` (a number after an option, as in `--network-caching 3000`, works too).
Options libVLC doesn't know are dropped with a notice rather than stopping ReVLC
from starting. Options that would replace ReVLC's window or interface, send the
video elsewhere, or move libVLC's settings and plugins (`--intf`, `--vout`,
`--sout`, `--config`, `--reset-config`, `--help` and similar) are ignored, also
with a notice.

The same options can be kept in **Settings → Advanced**, which lists every
option libVLC and its plugins expose (similar to VLC's Preferences with "Show
settings: All"). If ReVLC doesn't start properly after a change there, it starts
without those overrides the next time and tells you.

Options passed on the command line override the matching setting in Settings
(Advanced included) until ReVLC quits. On Windows, if ReVLC is already running,
it plays the new files (with their `--start-time` and friends) and ignores the
other options.

For a single video or stream, **Open URL → More options** takes the same options
in VLC's `:network-caching=3000` form, and the player menu's **Remember for this
video** keeps them alongside the speed, delays, picture and sound settings you
chose.

## When something doesn't play

**Messages** (`⇧⌘M` on macOS, `Ctrl+M` on Windows and Linux) shows what libVLC
and ReVLC have to say, like VLC's window of the same name. Errors and warnings
are there after the fact; to see full debug output, raise the verbosity in the
panel first and play the file again. Passwords and web query values are redacted
(including when you copy or save logs), though file names are kept.
