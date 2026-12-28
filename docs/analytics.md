# Analytics

Official ReVLC builds send anonymous usage statistics for one reason: **to know
which versions and platforms it runs on, and whether playback starts reliably,
starts quickly, seeks quickly and plays without stalling**. Anything that does
not serve that question is not collected.

- Each install generates a random local identifier (`analytics.json` in the
  app's data folder). There are no accounts, no user profiles, and nothing that
  identifies you.
- Nothing about what you watch leaves your machine: no file names, titles,
  paths, URLs or host names. A media source is described only by its kind
  (`local`, `network`, `disc`, `capture`), its scheme (`file`, `https`,
  `rtsp`...) and, when recognised, its container extension (`mkv`, `m3u8`...;
  anything else is recorded as `other`).
- Analytics can be turned off at any time in **Settings → General → Privacy**.
  When off, nothing is sent or queued.
- The first-run welcome screen notes this clearly.
- Local and contributor builds have no analytics key configured by default and
  send nothing. Development builds only print events to the terminal unless
  explicitly overridden.

## Events

Every app event carries: `$app_version`, `$os`, `$os_version`, `os_build`,
`arch`, `cpu`, `cpu_cores`, `ram_gb`, `machine_model` and `libvlc_version`.

| Event | When | Properties |
|---|---|---|
| `app_installed` | First launch | |
| `app_updated` | First launch of a new version | `from_version` |
| `app_launched` | Every launch | |
| `app_active` | Once a day while the app stays open | |
| `engine_failed` | libVLC could not start | `stage` (`not_found`, `load`, `symbol`, `init`, `player`) |
| `playback_started` | First frame on screen | `ttff_ms`, plus the media properties below |
| `playback_failed` | Never reached a first frame | `stage` (`open`, `error`, `ended_before_playing`), `elapsed_ms` |
| `playback_abandoned` | Stopped or replaced before the first frame | `reason`, `waited_ms` |
| `seek_completed` | Playback resumed after a seek | `latency_ms`, `kind`, `distance_ms`, `direction`, `rate` |
| `seek_failed` | No resume after 60 s, or closed while waiting | `reason` (`timeout`, `closed`), `waited_ms`, `kind` |
| `playback_ended` | Finished, stopped, replaced, error or quit | `reason`, `watched_ms`, `stalls`, `stall_ms`, `seeks`, `superseded_seeks` |
| `download_clicked` (website) | A download button was clicked | `platform`, `version`, `arch`, `file`, `placement` |

Playback events share a per-session `playback_id` and include: `source`,
`scheme`, `format`, `resumed`, `hw_decoding` and `caching_ms`. Once playback
reaches the first frame, they also include `has_video`, `video_codec`,
`audio_codec`, `width`, `height`, `resolution`, `fps`, `live` and `duration_s`.

Seek `kind` values are `jump` (seek bar), `skip` (arrow keys / ±10 s),
`chapter`, `resume` and `loop` (A–B loop). Seeks while paused are not measured,
and seeks replaced before finishing are counted in `superseded_seeks`.

## How timings are measured

Timings are recorded in `src-tauri/src/quality.rs` directly from libVLC's
playback events:

- **Time to first frame:** from opening an item to libVLC creating its video
  output (or the first time update for audio-only media).
- **Seek latency:** from the seek request until libVLC refills its buffer and
  playback resumes.
- **Stalls:** buffer underruns mid-playback (excluding seeks and pauses) until
  playback resumes.
