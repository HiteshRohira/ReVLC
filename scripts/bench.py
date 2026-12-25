#!/usr/bin/env python3
"""Measures a packaged ReVLC (start, first frame, seeking, memory, CPU) and
keeps a record in docs/benchmarks. Run by hand on a quiet Mac or PC, never in
CI; docs/benchmarks/README.md explains the numbers.

    python3 -I scripts/bench.py               # the release build in src-tauri/target
    python3 -I scripts/bench.py --app PATH    # another ReVLC.app, or revlc.exe
      --quick         fewer runs, about a minute
      --no-save       print the numbers, keep no record
      --commit SHA    what an --app was built from

Needs Python 3.9+ and, the first time, ffmpeg (it makes the test media).
"""
import argparse
import ctypes
import datetime
import functools
import http.server
import json
import os
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAC, WIN = sys.platform == "darwin", os.name == "nt"
RUN = Path.home() / "revlc-qa/benchmark"
MEDIA = Path(os.environ.get("QA_MEDIA", Path.home() / "revlc-qa/media")).expanduser() / "bench-1"
RECORDS = ROOT / "docs/benchmarks" / ("mac.jsonl" if MAC else "windows.jsonl")
SETTINGS = {"analytics": False, "autoUpdate": False, "resume": "never"}

if MAC:  # a private home folder
    DATA = [RUN / "home/Library/Application Support/app.revlc", RUN / "home"]
elif WIN:  # with REVLC_BENCH set the app uses these instead of app.revlc
    DATA = [Path(os.environ["APPDATA"]) / "app.revlc.bench", Path(os.environ["LOCALAPPDATA"]) / "app.revlc.bench"]

# What's reported: section, key, label, unit. Lower is better for all of them.
METRICS = [
    ("Start", "first_window", "first start, window shown", "ms"),
    ("", "first_paint", "first start, first paint", "ms"),
    ("", "start_window", "window shown", "ms"),
    ("", "start_paint", "first paint", "ms"),
    ("", "start_file", "with a file, to first frame", "ms"),
    ("Open to first frame or sound", "open_first", "first one since the start", "ms"),
    ("", "open_h264", "H.264 MP4, 1080p", "ms"),
    ("", "open_hevc", "HEVC MKV with subtitles", "ms"),
    ("", "open_4k", "H.264 MP4, 4K", "ms"),
    ("", "open_mp3", "MP3 with cover", "ms"),
    ("", "open_flac", "FLAC", "ms"),
    ("", "open_hls", "HLS, 1080p", "ms"),
    ("Seek", "seek", "to playing again, 1080p", "ms"),
    ("Memory", "mem_home", "on Home", "MB"),
    ("", "mem_play", "playing 1080p", "MB"),
    ("", "mem_after", "back on Home", "MB"),
    ("CPU, 100% = one core", "cpu_home", "idle on Home", "%"),
    ("", "cpu_pause", "paused", "%"),
    ("", "cpu_play", "playing 1080p", "%"),
    ("Quit", "quit_home", "from Home", "ms"),
    ("", "quit_play", "while playing", "ms"),
    ("Size", "size_exe", "program", "MB"),
    ("", "size_app", "whole app", "MB"),
]
OPENS = {"open_h264": "h264-1080p.mp4", "open_hevc": "hevc-subs.mkv", "open_4k": "h264-4k.mp4",
         "open_mp3": "cover.mp3", "open_flac": "audio.flac", "open_hls": None}
# Smaller changes than these are never called a change, however steady the runs.
FLOOR = {"ms": 15, "MB": 10, "%": 0.5}
BUSY = 10  # % of the processor, by other apps


# What each system is asked: processes, windows, how busy it is.

if MAC:
    libc = ctypes.CDLL(None)
    cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
    cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    P = ctypes.c_void_p
    cg.CGWindowListCopyWindowInfo.restype = cf.CFArrayGetValueAtIndex.restype = cf.CFDictionaryGetValue.restype = P
    cf.CFArrayGetCount.argtypes = cf.CFRelease.argtypes = [P]
    cf.CFArrayGetValueAtIndex.argtypes = [P, ctypes.c_long]
    cf.CFDictionaryGetValue.argtypes = [P, P]
    cf.CFNumberGetValue.argtypes = [P, ctypes.c_long, P]
    cg.CGRectMakeWithDictionaryRepresentation.argtypes = [P, P]
    TICKS = (ctypes.c_uint32 * 2)()  # CPU times come in Mach ticks
    libc.mach_timebase_info(TICKS)

    def now_ms():
        return time.time() * 1000

    def app_pids(process):
        """The app and the web view's processes: macOS starts those itself,
        but holds the app responsible for them."""
        pid = process.pid
        pids = (ctypes.c_int * 8192)()
        n = libc.proc_listallpids(pids, ctypes.sizeof(pids))
        return {p for p in pids[:n] if p == pid or libc.responsibility_get_pid_responsible_for_pid(p) == pid}

    def usage(pid):
        """(seconds of CPU used, memory in bytes as Activity Monitor shows it)"""
        info = (ctypes.c_uint64 * 64)()  # rusage_info_v4: a UUID, then user and system time, ..., phys_footprint
        if libc.proc_pid_rusage(pid, 4, info) != 0:
            return None
        return (info[2] + info[3]) * TICKS[0] / TICKS[1] / 1e9, info[9]

    def window_shown(pid):
        def number(entry, key):
            value, found = ctypes.c_int64(-1), cf.CFDictionaryGetValue(entry, P.in_dll(cg, key))
            if found:
                cf.CFNumberGetValue(found, 4, ctypes.byref(value))
            return value.value

        windows = P(cg.CGWindowListCopyWindowInfo(1, 0))  # those on screen
        if not windows:
            return False
        try:
            for i in range(cf.CFArrayGetCount(windows)):
                w = cf.CFArrayGetValueAtIndex(windows, i)
                if number(w, "kCGWindowOwnerPID") == pid and number(w, "kCGWindowLayer") == 0:
                    rect, bounds = (ctypes.c_double * 4)(), cf.CFDictionaryGetValue(w, P.in_dll(cg, "kCGWindowBounds"))
                    if bounds and cg.CGRectMakeWithDictionaryRepresentation(bounds, rect) and rect[2] > 300:
                        return True
        finally:
            cf.CFRelease(windows)
        return False

    def start_process(argv, env, log):
        """Popen, with the app responsible for itself as when the Finder
        starts it. Otherwise the terminal is, for all it ever started."""
        args = (ctypes.c_char_p * (len(argv) + 1))(*map(os.fsencode, argv))
        envp = (ctypes.c_char_p * (len(env) + 1))(*(os.fsencode(f"{k}={v}") for k, v in env.items()))

        def disclaim():
            attr = P()
            error = (libc.posix_spawnattr_init(ctypes.byref(attr))
                     or libc.posix_spawnattr_setflags(ctypes.byref(attr), ctypes.c_short(0x40))  # replace this process
                     or libc.responsibility_spawnattrs_setdisclaim(ctypes.byref(attr), 1)
                     or libc.posix_spawn(None, args[0], None, ctypes.byref(attr), args, envp))
            os.write(2, f"couldn't start it: {os.strerror(error)}\n".encode())  # only a failure gets here
            os._exit(1)

        return subprocess.Popen(argv, env=env, stdin=subprocess.PIPE, stdout=log, stderr=log, preexec_fn=disclaim)

    def end_helpers(process, helpers):
        """The web view's processes end by themselves, a moment after the app."""
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and any(usage(pid) for pid in helpers):
            time.sleep(0.05)

    def busy():
        """How busy all the cores are together, in %."""
        out = subprocess.run(["top", "-l", "2", "-n", "0", "-s", "2"], capture_output=True, text=True).stdout
        return 100 - float(out.split("CPU usage:")[-1].split("% idle")[0].split()[-1])

    def on_battery():
        return "Battery Power" in subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout

    def machine():
        def sysctl(name):
            return subprocess.run(["sysctl", "-n", name], capture_output=True, text=True).stdout.strip()
        return {"chip": sysctl("machdep.cpu.brand_string"), "memory_gb": round(int(sysctl("hw.memsize")) / 2**30), "os": f"macOS {platform.mac_ver()[0]}"}

elif WIN:
    from ctypes import wintypes
    kernel32, user32 = ctypes.WinDLL("kernel32"), ctypes.WinDLL("user32")
    kernel32.CreateJobObjectW.restype = kernel32.OpenProcess.restype = wintypes.HANDLE
    ENUM_WINDOWS = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    U64 = ctypes.c_ulonglong

    class MemoryCounters(ctypes.Structure):  # PROCESS_MEMORY_COUNTERS_EX2
        _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD), ("counters", ctypes.c_size_t * 9),
                    ("private_working_set", ctypes.c_size_t), ("shared_commit", U64)]

    class MemoryStatus(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("load", wintypes.DWORD), ("total", U64), ("rest", U64 * 6)]

    def now_ms():
        # time.time() moves in steps of up to 16 ms here; the app's clock doesn't.
        t = U64()
        kernel32.GetSystemTimePreciseAsFileTime(ctypes.byref(t))
        return t.value / 1e4 - 11644473600000

    def app_pids(process):
        """The app and everything it started, WebView2's processes included."""
        ids = (ctypes.c_size_t * 1024)()  # two DWORDs, all and those listed, then the list
        if not kernel32.QueryInformationJobObject(process.job, 3, ids, ctypes.sizeof(ids), None):
            raise ctypes.WinError()
        return set(ids[1:1 + (ids[0] >> 32)])

    def usage(pid):
        """(seconds of CPU used, memory in bytes as Task Manager shows it)"""
        handle = wintypes.HANDLE(kernel32.OpenProcess(0x1000, False, pid))
        if not handle:
            return None
        try:
            times = [U64() for _ in range(4)]
            memory = MemoryCounters(size=ctypes.sizeof(MemoryCounters))
            if not kernel32.GetProcessTimes(handle, *map(ctypes.byref, times)) or times[1].value:
                return None  # it has ended
            if not kernel32.K32GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.size):
                return None
            return (times[2].value + times[3].value) / 1e7, memory.private_working_set
        finally:
            kernel32.CloseHandle(handle)

    def window_shown(pid):
        found = []

        def look(hwnd, _):
            owner, rect = wintypes.DWORD(), wintypes.RECT()
            user32.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(owner))
            if owner.value == pid and user32.IsWindowVisible(wintypes.HWND(hwnd)):
                user32.GetWindowRect(wintypes.HWND(hwnd), ctypes.byref(rect))
                if rect.right - rect.left > 300:
                    found.append(hwnd)
            return True
        user32.EnumWindows(ENUM_WINDOWS(look), 0)
        return bool(found)

    def start_process(argv, env, log):
        """Popen, in a job: Windows ends all that's in it when this script
        ends, however that happens."""
        job = wintypes.HANDLE(kernel32.CreateJobObjectW(None, None))
        limits = (U64 * 18)()  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        limits[2] = 0x2000  # KILL_ON_JOB_CLOSE
        if not job or not kernel32.SetInformationJobObject(job, 9, limits, ctypes.sizeof(limits)):
            raise ctypes.WinError()
        process = subprocess.Popen(argv, env=env, stdin=subprocess.PIPE, stdout=log, stderr=log)
        process.job = job
        if not kernel32.AssignProcessToJobObject(job, wintypes.HANDLE(int(process._handle))):
            process.kill()
            raise ctypes.WinError()
        return process

    def end_helpers(process, helpers):
        """WebView2's processes end a moment after the app, and hold its
        folder until then. Any still there after a while are ended."""
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and app_pids(process):
            time.sleep(0.05)
        kernel32.CloseHandle(process.job)

    def busy():
        """How busy all the cores are together, in %."""
        def read():
            times = [U64() for _ in range(3)]
            kernel32.GetSystemTimes(*map(ctypes.byref, times))
            return times[0].value, times[1].value + times[2].value  # idle; kernel (which includes idle) and user
        idle, total = read()
        time.sleep(2)
        idle2, total2 = read()
        return 100 * (1 - (idle2 - idle) / max(1, total2 - total))

    def on_battery():
        status = (ctypes.c_ubyte * 12)()
        return bool(kernel32.GetSystemPowerStatus(status)) and status[0] == 0

    def machine():
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
            chip = winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
        memory = MemoryStatus(size=ctypes.sizeof(MemoryStatus))
        kernel32.GlobalMemoryStatusEx(ctypes.byref(memory))
        build = sys.getwindowsversion().build
        return {"chip": chip, "memory_gb": round(memory.total / 2**30), "os": f"Windows {11 if build >= 22000 else 10} ({build})"}

else:
    sys.exit("The benchmark runs on macOS and Windows")


class App:
    """One launched ReVLC. It writes timings to its perf log and takes
    commands on stdin (src-tauri/src/remote.rs)."""
    current = None

    def __init__(self, exe, *args):
        self.log_path = RUN / "perf.jsonl"
        self.log_path.unlink(missing_ok=True)
        self.read, self.marks = 0, []
        env = dict(os.environ, REVLC_PERF_LOG=str(self.log_path), REVLC_BENCH="1", REVLC_SKIP_ONBOARDING="1")
        env.pop("REVLC_ANALYTICS_SEND", None)
        if MAC:
            env.update(HOME=str(RUN / "home"), CFFIXED_USER_HOME=str(RUN / "home"))
        with open(RUN / "app.log", "a") as log:
            self.started = now_ms()
            self.process = start_process([str(exe), *map(str, args)], env, log)
        App.current = self

    def wait_mark(self, phase, after=-1, timeout=30):
        """The first `phase` in the perf log after line `after`, as (line number, entry)."""
        deadline = time.monotonic() + timeout
        while True:
            if self.log_path.exists():
                with open(self.log_path, "rb") as log:  # not kept open: Windows couldn't delete it
                    log.seek(self.read)
                    lines = log.read().rpartition(b"\n")[0]  # whole lines only
                if lines:
                    self.read += len(lines) + 1
                    self.marks += map(json.loads, lines.split(b"\n"))
            for i in range(after + 1, len(self.marks)):
                if self.marks[i]["phase"] == phase:
                    return i, self.marks[i]
            if self.process.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError(f"no {phase} from ReVLC; {last_words()}")
            time.sleep(0.005)

    def wait_window(self):
        while not window_shown(self.process.pid):
            if self.process.poll() is not None or now_ms() - self.started > 30000:
                raise RuntimeError(f"no window from ReVLC; {last_words()}")
            time.sleep(0.004)
        return now_ms() - self.started

    def send(self, command, arg=""):
        """Sends a command; returns where it is in the perf log."""
        sent = len(self.marks) - 1
        self.process.stdin.write(f"{command} {arg}\n".encode())
        self.process.stdin.flush()
        return self.wait_mark(f"bench_{command}", sent)

    def playing(self, since, start_ms, clock="ts_ms"):
        """Milliseconds from `start_ms` to the first frame or sound. The app
        times that itself, from when it hands the file to libVLC."""
        i, opened = self.wait_mark("quality_opened", since)
        _, playing = self.wait_mark("quality_playback_started", i)
        return opened[clock] - start_ms + playing["detail"]["ttff_ms"]

    def open(self, what):
        i, sent = self.send("open", what)
        return self.playing(i, sent["ts_ms"])

    def measure(self, seconds):
        """(CPU in % of a core over `seconds`, memory in MB at their end), all processes added up."""
        def read():
            return {pid: use for pid in app_pids(self.process) if (use := usage(pid))}
        before, t = read(), time.monotonic()
        time.sleep(seconds)
        after, elapsed = read(), time.monotonic() - t
        cpu = sum(use[0] - before.get(pid, (0,))[0] for pid, use in after.items())
        return 100 * cpu / elapsed, sum(use[1] for use in after.values()) / 1e6

    def quit(self):
        """Quits as the menu item does; returns how long the app took to end."""
        helpers = app_pids(self.process) - {self.process.pid}
        watchdog = threading.Timer(20, self.process.kill)
        watchdog.start()
        t = time.monotonic()
        self.process.stdin.write(b"quit\n")
        self.process.stdin.flush()
        code = self.process.wait()
        took = (time.monotonic() - t) * 1000
        watchdog.cancel()
        App.current = None
        end_helpers(self.process, helpers)
        if code != 0:
            raise RuntimeError(f"ReVLC ended with code {code} instead of quitting")
        return took


def last_words():
    return "it said: " + (RUN / "app.log").read_text(errors="replace")[-500:]


def remove(*folders):
    for folder in folders:
        for _ in range(20):  # a process that just ended can hold files a little longer
            shutil.rmtree(folder, ignore_errors=True)
            if not folder.exists():
                break
            time.sleep(0.25)
        else:
            raise RuntimeError(f"couldn't delete {folder}, which the benchmark made; delete it yourself")


def fresh_data():
    """Empties the benchmark's own app data."""
    remove(*DATA)
    DATA[0].mkdir(parents=True)
    (DATA[0] / "settings.json").write_text(json.dumps(SETTINGS))


def copy_app(app, name):
    """A copy to run, so a first start is one, and an installed ReVLC isn't used."""
    if MAC:
        (RUN / name).parent.mkdir()
        subprocess.run(["cp", "-Rcp", str(app), str(RUN / name)], check=True)
        return RUN / name / "Contents/MacOS/revlc"
    (RUN / name).mkdir(parents=True)
    shutil.copy2(app, RUN / name / "revlc.exe")
    for part in ("vlc", "licenses"):  # not the rest of a target folder
        if (app.parent / part).is_dir():
            shutil.copytree(app.parent / part, RUN / name / part)
    return RUN / name / "revlc.exe"


def run_all(app, quick):
    results = {}

    def add(key, value):
        results.setdefault(key, []).append(round(value, 1))

    def start(exe, kind):
        a = App(exe)
        window = a.wait_window()
        if a.wait_mark("process_start")[1]["detail"]["debug"]:
            raise RuntimeError("this is a debug build, whose numbers mean nothing. Build a release one")
        paint = a.wait_mark("ui_first_paint")[1]["wall_ms"] - a.started
        add(f"{kind}_window", window)
        add(f"{kind}_paint", paint)
        return a

    print("Starting up", flush=True)
    for i in range(1 if quick else 3):
        fresh_data()
        exe = copy_app(app, f"{i}/ReVLC.app")
        a = start(exe, "first")
        version = a.wait_mark("process_start")[1]["detail"]["version"]
        time.sleep(1)
        a.quit()
    size = sum(f.stat().st_size for f in (RUN / f"{i}").rglob("*") if f.is_file() and not f.is_symlink())
    add("size_exe", exe.stat().st_size / 1e6)
    add("size_app", size / 1e6)
    for _ in range(3 if quick else 7):
        a = start(exe, "start")
        time.sleep(1)
        add("quit_home", a.quit())
    for _ in range(3 if quick else 7):
        a = App(exe, MEDIA / "h264-1080p.mp4")
        add("start_file", a.playing(-1, a.started, "wall_ms"))
        a.wait_mark("ui_first_paint")
        time.sleep(1)
        add("quit_play", a.quit())

    print("Opening and seeking", flush=True)
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *_):
            pass
    a = App(exe)
    a.wait_mark("ui_first_paint")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(MEDIA / "hls")))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    hls = f"http://127.0.0.1:{server.server_port}/stream.m3u8"
    for n in range(-1, 2 if quick else 6):
        for key, file in OPENS.items():
            took = a.open(MEDIA / file if file else hls)
            if n >= 0:  # not the first round, which loads each kind's decoders
                add(key, took)
            time.sleep(0.6)
            a.send("stop")
            time.sleep(0.6)
    a.open(MEDIA / "h264-1080p.mp4")
    time.sleep(1)
    for _ in range(2 if quick else 4):
        # A seek takes longer the further it lands from a keyframe, so each
        # number is the average of the same five.
        took = []
        for ms in (31300, 8900, 45700, 21100, 52500):
            i, _ = a.send("seek", ms)
            took.append(a.wait_mark("quality_seek_completed", i)[1]["detail"]["latency_ms"])
            time.sleep(0.6)
        add("seek", statistics.mean(took))
    a.quit()
    server.shutdown()

    print("Memory and CPU", flush=True)
    settle, window = (3, 4) if quick else (5, 8)
    for _ in range(1 if quick else 3):
        def look(state, seconds, memory=None):
            time.sleep(settle)
            cpu, mb = a.measure(seconds)
            if state:
                add(f"cpu_{state}", cpu)
            if memory:
                add(f"mem_{memory}", mb)
        a = App(exe)
        a.wait_mark("ui_first_paint")
        look("home", window, "home")
        add("open_first", a.open(MEDIA / "h264-1080p.mp4"))
        look("play", window, "play")
        a.send("pause")
        look("pause", window)
        a.send("stop")
        look(None, 0.5, "after")
        a.quit()
    return version, results


def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True).stdout.strip()


def spread(values):
    """The middle half of the runs, from one end to the other."""
    if len(values) < 3:
        return max(values) - min(values)
    q = statistics.quantiles(values, n=4, method="inclusive")
    return q[2] - q[0]


def last_record(record):
    """The last full record from the same kind of machine, or else the last quick one."""
    if not RECORDS.exists():
        return None
    def kind(r):
        return r["machine"]["chip"], r["machine"]["memory_gb"]
    same = [r for r in map(json.loads, filter(str.strip, RECORDS.read_text(encoding="utf-8").splitlines())) if kind(r) == kind(record)]
    return next((r for r in reversed(same) if not r["quick"]), same[-1] if same else None)


def show(record, last):
    def name(r):
        return f"{r['version']} ({r['commit']}{', quick' if r['quick'] else ''})"
    m = record["machine"]
    print(f"\nReVLC {name(record)} on {m['chip']}, {m['memory_gb']} GB, {m['os']}")
    print(f"Compared with {name(last)} of {last['date']}, {last['machine']['os']}" if last else "No earlier record from this kind of machine")
    if last and any(r["battery"] or r["busy"] > BUSY for r in (record, last)):
        print("One of the two was made on a busy computer or on battery: don't rely on the changes")
    print(f"\n{'':32}{'this run':>12}{'spread':>9}{'last':>9}  change")
    for section, key, label, unit in METRICS:
        if section:
            print(section)
        if not (new := record["results"].get(key)):
            continue
        digits = 0 if unit == "ms" else 1
        value = statistics.median(new)
        line = f"  {label:<30}{value:>9.{digits}f} {unit:<2}{spread(new):>9.{digits}f}"
        if old := (last or {}).get("results", {}).get(key):
            before = statistics.median(old)
            change = value - before
            # Sizes are exact; one run alone says nothing about its noise.
            exact = key.startswith("size")
            noise = 0.05 if exact else max(spread(new) + spread(old), FLOOR[unit], before * 0.1)
            line += f"{before:>9.{digits}f}"
            if (exact or min(len(new), len(old)) > 1) and abs(change) > noise:
                line += f"  {change:+.{digits}f} {unit}, {'WORSE' if change > 0 else 'better'}"
        print(line)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--app", type=Path)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--no-save", action="store_true")
    parser.add_argument("--commit")
    args = parser.parse_args()

    app = (args.app or ROOT / "src-tauri/target/release" / ("bundle/macos/ReVLC.app" if MAC else "revlc.exe")).expanduser().resolve()
    exe = app / "Contents/MacOS/revlc" if MAC else app
    if not exe.is_file():
        sys.exit(f"No ReVLC at {app}. Build it (npm run build:app) or pass --app")
    if b"run by the benchmark, apart from" not in exe.read_bytes():
        sys.exit("This ReVLC is from before the benchmark: it can't be driven, or kept away from your own data")
    commit = args.commit or "unknown"
    if not args.app and not args.commit:
        code = ("src-tauri", "ui")
        commit = git("rev-parse", "--short", "HEAD") + ("+changes" if git("status", "--porcelain", "--", *code) else "")
        if exe.stat().st_mtime < int(git("log", "-1", "--format=%ct", "--", *code) or 0):
            print("Warning: this build is older than the last commit to the app's code")
    if not usage(os.getpid()):
        sys.exit("Can't read a process's memory; that needs Windows 11, or Windows 10 22H2 with its updates")
    if MAC and "IsLocked\"=Yes" in subprocess.run(["ioreg", "-n", "Root", "-d1"], capture_output=True, text=True).stdout.replace(" ", ""):
        sys.exit("The screen is locked, which stops ReVLC's window from drawing")

    # One run at a time. A port is let go of however the script ends.
    lock = socket.socket()
    try:
        lock.bind(("127.0.0.1", 47816))
    except OSError:
        sys.exit("Another benchmark is running (or something else has port 47816)")

    done = False
    try:
        remove(RUN, *DATA)  # what a run cut short left
        RUN.mkdir(parents=True)
        if not MEDIA.exists():
            subprocess.run([sys.executable, "-I", str(ROOT / "scripts/qa/generate-media.py"), "--bench"], check=True)
        if MAC:
            subprocess.Popen(["caffeinate", "-dw", str(os.getpid())])
        else:
            kernel32.SetThreadExecutionState(ctypes.c_uint(0x80000003))
        load, battery = busy(), on_battery()
        if load > BUSY:
            print(f"Warning: other apps are using {load:.0f}% of the processor, so the numbers will be off")
        if battery:
            print("Warning: on battery, so the numbers will be off")
        print("Leave the computer alone while this runs: about", "a minute" if args.quick else "4 minutes", flush=True)
        version, results = run_all(app, args.quick)
        done = True
    except (RuntimeError, OSError, subprocess.CalledProcessError, KeyboardInterrupt) as e:
        print(f"Stopped: {str(e) or 'Ctrl+C'}", file=sys.stderr)
    finally:
        if App.current:
            process = App.current.process
            helpers = app_pids(process)
            process.kill()
            process.wait()
            end_helpers(process, helpers)
        try:
            remove(RUN, *DATA)
        except RuntimeError as e:
            print(e, file=sys.stderr)  # the numbers are still good
    if not done:
        sys.exit(1)

    record = {"date": datetime.date.today().isoformat(), "commit": commit, "version": version, "quick": args.quick,
              "machine": machine(), "busy": round(load), "battery": battery, "results": results}
    show(record, last_record(record))
    if not args.no_save:
        with open(RECORDS, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(record) + "\n")
        print(f"\nSaved to {RECORDS.relative_to(ROOT).as_posix()}; commit it to keep it")


if __name__ == "__main__":
    main()
