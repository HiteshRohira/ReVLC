# Benchmarks

`scripts/bench.py` measures a packaged ReVLC and adds one line to `mac.jsonl`
or `windows.jsonl` here. Run it by hand before a release, on the release
build, then commit the record. It never runs in CI.

    npm run build:app              # or anything else that makes a release build
    python3 -I scripts/bench.py    # python on Windows

It takes about 4 minutes; `--quick` takes one. `--no-save` keeps no record;
`--app PATH` (with `--commit SHA`) measures another build, such as an
installed one, from a copy. Leave the computer alone meanwhile: plugged in,
unlocked, other apps closed. Your ReVLC data isn't used: macOS gets a private
home folder, and Windows' data is put aside and back. Test videos are made
once in `~/revlc-qa/media/bench-1`; their sound is too quiet to hear.

## What the numbers mean

- **First start**: a fresh copy of the app with no data, as after installing.
  The system checks the new files, but may still have some in memory. The
  other starts are repeats. Both count from launching the program.
- **First paint**: the page is ready and about to draw its first frame.
- **First frame**: libVLC has buffered and opened its video output, which is
  how ReVLC's own statistics count it. The picture reaches the screen a few
  refreshes later. **First sound**: the file's clock started.
- **Open**: from Home in a running app, after one uncounted round. The first
  one since the start also loads the player.
- **Seek**: from the request until playback carries on, averaged over five.
- **Memory and CPU**: ReVLC plus its web view's and other helper processes,
  as Activity Monitor and Task Manager count memory (footprint; private
  working set). Not counted: work the system does for every app, such as
  putting windows on screen and playing sound.
- **Size**: the program alone, and the whole app unpacked.

## Reading a change

Each number is the median of its runs, and the spread is their middle half.
The last column compares with the last full record from the same chip and
memory, and says "better" or "WORSE" only beyond both spreads, 10% and a small
fixed amount (for sizes, at any change). Run again before believing one; check the `os`, `busy` (% of the
processor other apps used) and `battery` fields of both records too.
