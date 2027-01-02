# Testing strategy

Test each change at the cheapest layer that can prove it. Only move up a layer
when the layer below cannot observe the behaviour.

## Layers

| Layer | Proves | Where it runs |
|---|---|---|
| Checks: `npm run check`, `cargo clippy`, `cargo nextest` | Types, lints, Rust logic (parsing, settings, history, paths), property tests (`prop_tests.rs`) and saved-data compatibility (`data_compat_tests.rs`) | CI on Linux, every PR |
| Browser UI tests (`tests/ui`, Playwright) | The Svelte UI with the backend mocked (`ui/tests/mock.ts`): screens, shortcuts, focus, menus, error states, axe accessibility, visual snapshots | CI on Linux (WebKit for macOS layout, Chromium for Windows layout); locally on macOS and Windows |
| Engine tests (`vlc_it.rs`, `keyframes_it.rs`, `subsync_it.rs`) | ReVLC's engine integration with libVLC and FFmpeg, verified from decoded frames and audio across common codecs and sizes | CI on Linux; locally on macOS and Windows |
| End-to-end GUI suite (`scripts/qa/ci/cua_suite.py`) | The built app through its real window: launch, OS file opening, relaunch, real playback, pixels, app data, stalled streams, multiple windows | CI on Linux (two parallel shards); locally on macOS, Windows, Tart VMs and Windows Sandbox |

Releases ship only from a `main` commit whose checks, browser UI tests, engine
tests and Linux GUI suite all passed.

## What goes where

- **Browser UI test** whenever the backend can be mocked: fast, deterministic,
  and the default for UI logic and error states. The mock enforces the app's
  exact command list against `generate_handler!`.
- **Engine test** for libVLC or FFmpeg behaviour (filters, tracks, seeking,
  previews, decoder fallbacks): verify output frames or audio directly.
- **End-to-end GUI suite** only for behaviour that requires the real native
  window and OS: native menus, launch/relaunch, Finder/Explorer file opening,
  installers, real playback, and persisted app data across restarts.
- **Manual checks** only for things automation cannot judge well: installer and
  DMG appearance, live updates, hardware decoding, display scaling, audio
  devices, and OS security prompts.

## What earns a test

- **Core flows** (open and play, pause, seek, volume, fullscreen, shortcuts,
  subtitles, resume, history, settings, multiple windows, bad input) are
  covered end to end once at the appropriate layer.
- **Recurring bug classes** (focus and first key press after launch or
  fullscreen, startup races, failed files in history, window placement) get a
  dedicated regression test.
- **One-off tweaks** (a minor pixel offset or narrow edge case) get a fast unit
  test if practical, not a heavy browser or GUI test.
- Avoid duplicating coverage across layers when a lower layer already proves
  the behaviour.

## Running end-to-end tests locally

- **CI (Linux, Xvfb):** runs on every PR in two shards (`--shard 1/2`, `2/2`).
- **macOS and Windows (`scripts/qa/device/`):** run against a local build with
  real video and GPU (`--quick` for a short subset).
- **Clean installs:** use a Tart VM on macOS (`scripts/qa/device/run-mac-vm.sh`)
  or Windows Sandbox on Windows (`scripts/qa/sandbox/run-sandbox.ps1`, with
  `-NoGpu` for software-fallback coverage or `-Previous` for upgrade checks).

## Rules for every run

- Keep analytics off: `scripts/qa/appdata.py` backs up local app data, seeds
  settings with analytics off before the first launch, then restores and
  verifies it. CI builds have no analytics key configured. Never set
  `REVLC_ANALYTICS_SEND`.
- Keep runs silent (`--no-audio`).
- Pin the driver version via `scripts/qa/cua-version.txt`.
- Wait for conditions rather than fixed sleeps, unless timing is being measured.
- Check app logs after every scenario for panics, crashes, webview errors and
  failed preview passes.
- Mark known app bugs as expected failures (`known_bug` in Rust/Python,
  `test.fail` in Playwright) so fixed bugs surface immediately, and never
  mask harness errors as known app bugs.
