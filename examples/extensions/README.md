# Example extensions

Six VLC extensions written only against VLC 3's Lua API, so they run in
ReVLC and in VLC. Each is tested in `src-tauri/src/extensions/tests.rs`.

To try one in ReVLC, copy it into the extensions folder (Settings →
Extensions → Open extensions folder), allow it there, then turn it on from
Extensions… in the player's menu. See [docs/extensions.md](../../docs/extensions.md).

| File | What it does |
|---|---|
| `now_playing.lua` | Shows the title and artist over the video when something new starts; a Details dialog lists the item's tags |
| `skip_intro.lua` | Skips the first 90 seconds (your choice) of every item longer than 10 minutes |
| `speed_presets.lua` | Playback speeds from 0.5× to 3× in its menu |
| `queue_tools.lua` | A dialog to see the queue, play an item, add a URL or file, and set shuffle and repeat |
| `note_timestamp.lua` | Runs once each time: writes the position and the item's name to `timestamps.txt` |
| `wikipedia_lookup.lua` | Looks up the show, artist or title on Wikipedia (uses the network) |
