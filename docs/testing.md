# Testing strategy

Test each thing at the cheapest layer that can prove it. Only go up a layer
when the layer below can't see the problem.

## Layers

| Layer | Proves | Where it runs |
|---|---|---|
| Checks: `npm run check`, `cargo clippy`, `cargo nextest` | Types, lints, Rust logic (parsing, settings, history, paths), with property tests (`prop_tests.rs`) and data saved by every release (`data_compat_tests.rs`) | CI on Linux, every PR |
| Browser UI tests (`tests/ui`, Playwright) | The Svelte UI with the backend mocked (`ui/tests/mock.ts`): screens, shortcuts, focus, menus, error states, axe accessibility, screenshots | CI on Linux (WebKit as macOS, Chromium as Windows), a real Mac and Windows; screenshots in a pinned Linux container |
| Engine tests (`vlc_it.rs`, `keyframes_it.rs`) | ReVLC's engine code on the libVLC and FFmpeg it ships, checked by the frames and audio they produce, across common codecs and sizes | CI on Linux; locally on macOS and Windows |
| Cua suite (`scripts/qa/ci/cua_suite.py`) | The built app through its real window: launch, OS file opening, relaunch, real playback, pixels, app data, stalled streams, several windows | CI on Linux (two shards side by side); on demand on the Mac, the PC and clean installs, and first in every audit (`--quick`) |
| Hands-on audit (`docs/audit-playbook.md`) | Whatever the layers above can't reach | Before releases |

Speed, memory and size aren't tested but recorded, by hand before a release: see `docs/benchmarks/README.md`.

Releases ship only from a main commit whose checks, browser tests, engine
tests and Linux Cua run passed (`release.yml` confirms them rather than
running them again, and builds meanwhile). Coverage (pushes to main) is a
report only.

## What goes where

- **Browser UI test** if the backend can be mocked: almost anything inside the
  UI, including error states. It's fast and flake-free, so it's the default.
  The mock knows the app's exact command list; a test checks it against
  `generate_handler!`.
- **Engine test** if it's about what ReVLC asks libVLC or FFmpeg to do
  (filters, tracks, seeking, previews, decoder fallback): check the output
  frames, not the UI.
- **Cua** only for what needs the real app and OS: the native window and menus,
  launching and relaunching, files from Finder/Explorer or the command line,
  installers, real playback, and app data surviving restarts. Keep each Cua
  check end to end; don't repeat what a browser test already covers.
- **By hand** only for what no tool can judge well: installer and DMG
  appearance, real updates, hardware decoding, display scaling, audio devices,
  and Gatekeeper/SmartScreen prompts.

## What earns a test

The pipeline's job is to keep a new feature or fix from breaking what people
use every day, fast enough that nobody waits on it. So a test has to earn its
place:

- **Core flows** (open and play, pause, seek, volume, fullscreen, keys,
  subtitles, resume, history, settings, several windows, bad input) are
  covered end to end, once, at the layer that can see them.
- **A bug class that has come back** (focus and first-key-press after launch
  or fullscreen, startup races, failed files in history, window placement)
  gets a check, because it will come back again.
- **A one-off** (a pixel offset, a tooltip over a menu, one setting's corner
  case) is fixed without a new test, unless a unit test of a few
  milliseconds can pin it. Don't add a browser or Cua test for it.
- No two layers check the same thing: if an engine test proves a filter
  reaches the picture, the Cua suite only checks that the panel reaches the
  engine once.
- When an audit finds a bug, ask which of these it is before writing its
  test. Delete tests that stop earning their place.

## Where Cua runs

- **CI (Linux, Xvfb):** every PR, in two shards (`--shard 1/2`, `2/2`) of
  about equal length; `SECONDS` in the suite sets the split. Hosted Macs can't create libVLC's video view,
  and WebView2 hides the page from UI Automation without a screen reader, so
  macOS and Windows run on devices instead. No Cua on hosted Mac or Windows
  machines.
- **Devices (`scripts/qa/device/`):** Hitesh's Mac and PC, with real video and
  GPU, only when he asks (`--quick` for a short set). No self-hosted runners
  on his machines.
- **Clean installs:** a Tart VM on the Mac (`run-mac-vm.sh`; `make-mac-vm.sh`
  rebuilds its image). On the PC, a fresh Windows Sandbox per run
  (`scripts/qa/sandbox/run-sandbox.ps1`), with networking off and nothing left
  running afterwards: `-NoGpu` for a PC without GPU decoding, `-Previous` to
  update from the last release and check settings and history survive. Linux
  clean installs are CI only.
- **No VirtualBox:** with Windows' Memory integrity on, it falls back to a slow
  mode where installs hung for hours and the suite ran 3× slower.

## Rules for every run

- Analytics off: `scripts/qa/appdata.py` backs up app data, seeds settings
  with analytics off before the first launch, then restores and verifies it.
  CI builds have no analytics key. Never set `REVLC_ANALYTICS_SEND`.
- No sound (`--no-audio`).
- One Cua Driver version everywhere (`scripts/qa/cua-version.txt`); each
  report records the commit, installer checksum and app, libVLC, FFmpeg, Cua,
  WebView2 and OS versions.
- Wait for a condition, never a fixed time, unless the wait is the measurement.
- After every scenario, the app logs are checked for panics, crashes,
  WebView2 errors and failed preview passes.
- Known app bugs are expected failures (`known_bug` in Rust and Cua,
  `test.fail` in Playwright). A known bug that starts passing fails the run,
  so its mark gets removed, unless the bug only shows on some machines (no
  GPU decoding, timing). A Cua or script error is reported as an error,
  never as the app's failure or as the known bug.
