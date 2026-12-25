# Audit playbook

A hands-on test of a release on the Mac and the Windows PC, for what the
automated tests can't reach (see `testing.md`).

Run it **once per release, on the finished release PR, after its code review
and before merging**, or when the user asks. Never per feature or fix.

One orchestrator starts one tester per machine, waits for both, and merges
their reports. Testers only test.

## 1. Orchestrator

**Prepare**
- The PR's checks are green. Note the head SHA.
- Ask the user to leave both machines awake, unlocked and unused.
- Both need free disk for a release build (about 10 GB).

**Start one tester per machine**, in a worktree, with full access, on the model
the user named (otherwise Claude Opus, high effort). Windows runs in the PC's
T3 environment (`t3_environment_links`). The whole brief is:

```markdown
You are the {Mac|Windows} QA tester for ReVLC. Test {PR URL} at {SHA}. Follow
section 2 of docs/audit-playbook.md. Start no subagents.
Run folder: {~/revlc-qa/mac-DATE | %USERPROFILE%\revlc-qa\win-DATE}

What changed, most important first:
{one line per change: what to test, and how if that isn't obvious}

Known, don't report: no notarization or signing, no Intel builds, analytics and
auto-update on by default, passwords and tokens in saved URLs, {open bugs}
```

**Wait** for both with `t3_thread_wait`; if it times out, call it again. No
status reads. If a run fails (usually a provider limit), send "continue from
where you stopped" at once, on another model if it fails again. Failed runs
left idle cost 11.5 of the 0.2.16 audit's 15 hours.

**Report** when both are done, as one short answer. No evidence: the user
doesn't want screenshots, recordings or an HTML report.
1. Result: builds, checks, number of bugs, both machines restored.
2. Bugs by severity, those on both platforms first, each with its likely cause.
3. PASS / FAIL / NOT TESTED per change, and what wasn't covered.
4. What the user must decide: which bugs to fix now, which later.

**Fix** only what the user picks, in one batch on the release branch, with
fresh agents given the bug list. Retest only those bugs; no second audit.

**Clean up** once the fixes are in and verified, on **both the Mac and the PC**.
Delete everything the audit and its fixes made: worktrees and their branches,
build outputs, app copies, run folders, Sandbox and temp files. Keep only
`revlc-qa/media` and the ffmpeg on the PC. Leave anything you can't tie to this
audit, then settle its threads and report the disk space freed on each machine.
**The audit isn't finished until this is done.**

## 2. Tester

### Rules
- Test only: no source edits, commits, pushes or GitHub comments. Everything
  you make goes in the run folder, not the repo.
- **Analytics off** in `settings.json` before every first launch. Never set
  `REVLC_ANALYTICS_SEND`.
- **No sound:** launch with `REVLC_VLC_ARGS=--no-audio`, unless the brief says
  sound is fine.
- **Never touch the installed ReVLC.** Launch your build by its exact binary
  path, never by app name or bundle ID, and kill only processes you started.
- **Keep the user's data safe:**
  - Mac: launch with `HOME` and `CFFIXED_USER_HOME` set to `<run>/home`, with
    `"analytics": false, "autoUpdate": false` in
    `<run>/home/Library/Application Support/app.revlc/settings.json`.
  - Windows: `python -I scripts/qa/appdata.py backup <run>`, then `seed <run>`.
    Run `restore <run>` once at the very end (it verifies), and test nothing
    after it.
  - The Cua suite does its own backup and restore.
- A locked screen blanks the app and drops input. Check before reporting a
  blank window.
- Send input only when ReVLC is in front. If input stops landing, take a
  full-screen screenshot: on Windows a firewall prompt is often on top (answer
  Cancel).
- At most 10 minutes on any one problem, then mark it NOT TESTED and move on.

### Steps
1. **Build the release app first**, in the background.
   - Mac: clone the warm folders with `cp -c -R` from the main checkout
     (`src-tauri/target`, `src-tauri/vlc`, `node_modules`), run
     `scripts/prepare-libvlc.sh`, then `npm run build:app`.
   - Windows: `npm.cmd ci`, set
     `CARGO_TARGET_DIR=%USERPROFILE%\revlc-qa\cargo-target`, then
     `bash scripts/build-app.sh` in Git Bash.
2. **Checks CI only runs on Linux:** `cargo clippy --all-targets -- -D warnings`,
   `cargo test`, and the engine tests (command at the top of
   `src-tauri/src/vlc_it.rs`).
3. **Cua suite**, with no other ReVLC running:
   `scripts/qa/device/run-mac.sh --app <app> --quick` or
   `scripts\qa\device\run-windows.ps1 -Exe <unpacked exe> -Quick`. Rerun
   failures once. Don't repeat by hand what passed.
4. **The change list:** normal use, odd input, errors, keyboard only, and the
   changes combined with each other.
5. **A quick pass over the rest**, looking for what tests can't judge: clipped
   or misaligned UI at 720x450 and at a huge size, wrong copy, focus, flicker,
   long and Unicode names, bad files and URLs, Finder/Explorer drag and drop,
   several windows, memory and idle CPU after use. The app is dark only.
6. **Windows only:** 100% and 150% scaling (then back to the original), and the
   installer and update from the last release in Windows Sandbox
   (`scripts\qa\sandbox\run-sandbox.ps1 -Installer <new> -Previous <old> -Quick`).
   Don't install test builds on the PC itself.

Write each finding to `<run>/logs/findings.md` as soon as it's confirmed, so a
resumed run loses nothing. Take screenshots only to see the app yourself; don't
collect them, and don't record.

### Tools
In `scripts/qa/`. Set `QA_RUN` to the run folder first. Each script's header
explains its use.

| Need | Use |
|---|---|
| Test media in `revlc-qa/media` | `generate-media.py`, `windows/generate-media.ps1` (only add what's missing) |
| Open media | Pass the paths on the command line, not through the file picker |
| Mac input and windows | cua on a virtual display (`agent_display`); `mac/desktop.swift` for held keys and drags |
| Mac screenshots | `mac/shot.sh NAME` |
| Windows input, screenshots | `windows/qa-desktop.ps1` |
| Read or drive the Windows UI | `windows/cdp.mjs` (`--capture` shows the UI only, not the video) |
| Windows scaling | `windows/set-scale.ps1`, with Settings > Display open |
| A stream that stalls | `slow-hls-server.py` |
| ffmpeg on the PC | Under `%USERPROFILE%\revlc-qa\` or `QA_FFMPEG`; don't use winget |

Other helpers in `scripts/qa/windows/` cover rare cases (200k-file folders,
long paths, a wrong libVLC version, analytics); use them only if a change
touches those.

### Final report
Markdown only, in the thread:

- **Environment:** OS, machine, commit, builds tested.
- **Checks:** result of each.
- **Bugs:** ID (`M1`/`W1`…), severity, steps, expected, actual, likely
  cause (`file:line`). Include UI issues.
- **Changes:** PASS / FAIL / NOT TESTED per item in the brief.
- **Not covered**, and why.
- **Cleanup:** data restored and verified, processes stopped, scaling back,
  `git status` clean. Keep the build until the fixes are retested.
