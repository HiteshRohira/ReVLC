//! ReVLC's own code on top of a real libVLC: the wrapper, the effects model
//! that builds filter chains, tracks, chapters, thumbnails and snapshots,
//! checked by the pixels and samples libVLC actually produces. Not tests of
//! VLC itself: each one exercises something ReVLC decides.
//!
//! They need a libVLC 3 and FFmpeg (for the generated media), so they're
//! ignored by default. Run them one at a time, since libVLC keeps
//! process-wide state:
//!
//!   REVLC_VLC_DIR=src-tauri/vlc REVLC_TEST_FFMPEG=ffmpeg \
//!     cargo test vlc_it -- --ignored --test-threads=1
//!
//! (On Linux, leave REVLC_VLC_DIR unset to use the system libVLC.) Video goes
//! to memory through the same callbacks the Linux build draws with, audio to
//! a WAV file; nothing needs a screen, a GPU or a sound card.

use super::*;
use crate::test_media::{media, work};
use crate::visualisation::Visualisation;
use crate::effects::{Effects, Filter, StereoMode, Transform};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Frames = Arc<Mutex<Option<PresentedFrame>>>;

fn pattern() -> PathBuf {
    media("pattern.mp4", &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "30", "-c:v", "mpeg4", "-q:v", "3"])
}

/// Red on the left half, blue on the right: rotations and flips move them.
fn halves() -> PathBuf {
    media("halves.mp4", &[
        "-f", "lavfi", "-i", "color=c=red:size=160x180:rate=24", "-f", "lavfi", "-i", "color=c=blue:size=160x180:rate=24",
        "-filter_complex", "[0][1]hstack", "-t", "20", "-c:v", "mpeg4", "-q:v", "2",
    ])
}

/// A 440 Hz tone on the left channel only, silence on the right.
fn left_tone() -> PathBuf {
    media("left-tone.wav", &["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000", "-af", "pan=stereo|c0=c0", "-t", "20"])
}

/// A rising tone, so that no two moments of it look alike.
fn rising_tone() -> PathBuf {
    media("rising-tone.wav", &["-f", "lavfi", "-i", "aevalsrc=0.6*sin(2*PI*(200+40*t)*t):s=48000", "-t", "20"])
}

fn load(extra: &[&str]) -> Vlc {
    let args: Vec<String> = ["--no-video-title-show", "--avcodec-hw=none"].iter().chain(extra).map(|s| s.to_string()).collect();
    Vlc::load(None, &args, &[], &[]).unwrap_or_else(|e| panic!("libVLC didn't load ({}): {}", e.stage, e.message))
}

/// A player whose video goes to memory, like the Linux build's, which
/// decodes in software for it (macOS's VideoToolbox surfaces can't be
/// rotated on the way there, and stop on a video track change).
fn video_player() -> (Vlc, Frames) {
    let vlc = load(if cfg!(target_os = "macos") { &["--no-audio", "--no-videotoolbox"] } else { &["--no-audio"] });
    let frames: Frames = Arc::default();
    vlc.set_gtk_surface(frames.clone());
    (vlc, frames)
}

fn wait<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out after {secs} s waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn play(vlc: &Vlc, path: &Path) {
    vlc.open(path.to_str().unwrap(), &[], true, &[]).unwrap();
    wait("playback to start", 15, || (vlc.state() == State::Playing && vlc.time() > 0).then_some(()));
}

/// The frame on screen after `after`: filter changes take a frame or two.
/// Left there, as a picture that stays the same is only handed over once.
fn frame(frames: &Frames, after: Duration) -> (Vec<[u8; 3]>, i32, i32) {
    std::thread::sleep(after);
    wait("a frame", 10, || frames.lock().unwrap().is_some().then_some(()));
    let shown = frames.lock().unwrap();
    let f = shown.as_ref().unwrap();
    let mut px = Vec::with_capacity((f.width * f.height) as usize);
    for y in 0..f.height {
        let row = &f.pixels[(y * f.stride) as usize..];
        for x in 0..f.width as usize {
            // RV32: blue, green, red, unused.
            px.push([row[x * 4 + 2], row[x * 4 + 1], row[x * 4]]);
        }
    }
    (px, f.width, f.height)
}

fn mean(px: &[[u8; 3]]) -> [f64; 3] {
    let n = px.len() as f64;
    let mut s = [0.0; 3];
    for p in px {
        for c in 0..3 {
            s[c] += p[c] as f64;
        }
    }
    s.map(|v| v / n)
}

fn region(px: &[[u8; 3]], w: i32, h: i32, x0: f64, x1: f64) -> Vec<[u8; 3]> {
    let (a, b) = ((w as f64 * x0) as i32, (w as f64 * x1) as i32);
    (h / 4..3 * h / 4).flat_map(|y| (a..b).map(move |x| px[(y * w + x) as usize])).collect()
}

fn filter_on() -> Filter {
    Filter { enabled: true, values: Default::default() }
}

fn apply(vlc: &Vlc, fx: &Effects) {
    vlc.set_video_filters(&video_chain(fx));
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_loads_libvlc_3() {
    let vlc = load(&[]);
    let version = vlc.version.clone();
    assert!(version.starts_with("3."), "libVLC {version}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_rejects_a_broken_runtime() {
    let dir = work().join("broken-vlc");
    let lib = lib_dir(&dir);
    std::fs::create_dir_all(&lib).unwrap();
    let (core, main) = lib_names();
    std::fs::write(lib.join(core), b"not a library").unwrap();
    std::fs::write(lib.join(main), b"not a library").unwrap();
    // REVLC_VLC_DIR is the first place ReVLC looks. Loading also points
    // libVLC's plugin and data paths into the folder; put all three back.
    let vars = ["REVLC_VLC_DIR", "VLC_PLUGIN_PATH", "VLC_DATA_PATH"];
    let saved = vars.map(std::env::var_os);
    // SAFETY: tests run one at a time (see the module docs).
    unsafe { std::env::set_var("REVLC_VLC_DIR", &dir) };
    let result = Vlc::load(None, &[], &[], &[]);
    for (var, value) in vars.iter().zip(&saved) {
        unsafe {
            match value {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
    let err = result.err().expect("a broken libVLC must not load");
    assert_eq!(err.stage, "load", "{}", err.message);
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_plays_seeks_and_reports() {
    let (vlc, frames) = video_player();
    play(&vlc, &pattern());
    assert!((vlc.length() - 30_000).abs() < 500, "length {}", vlc.length());
    assert!(vlc.seekable());
    wait("video", 5, || vlc.has_video().then_some(()));
    let (px, w, h) = frame(&frames, Duration::from_millis(200));
    assert_eq!(w, 320, "frame width");
    // Not the decoder's padded 192, which drew a strip under the picture.
    assert_eq!(h, 180, "frame height");
    let colourful = px.iter().filter(|p| p.iter().max().unwrap() - p.iter().min().unwrap() > 100).count();
    assert!(colourful * 3 > px.len(), "the frame isn't the test pattern");
    vlc.set_time(20_000);
    wait("the seek", 5, || (vlc.time() >= 19_000).then_some(()));
    vlc.set_pause(true);
    wait("pause", 5, || (vlc.state() == State::Paused).then_some(()));
    let t = vlc.time();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(vlc.time(), t, "the clock moved while paused");
}

/// Each player window has its own player on the one libVLC instance: they
/// play, pause and count their media apart, and ending one's events (as its
/// window closes) leaves the other's coming.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_players_on_one_instance_play_apart() {
    let (first, _frames) = video_player();
    let second = first.sibling(&Settings { hardware_decoding: false, ..Settings::default() }).unwrap();
    let second_frames: Frames = Arc::default();
    second.set_gtk_surface(second_frames.clone());
    let (first_tx, first_rx) = std::sync::mpsc::channel();
    first.subscribe(first_tx);
    let (second_tx, second_rx) = std::sync::mpsc::channel();
    second.subscribe(second_tx);

    play(&first, &pattern());
    play(&second, &halves());
    assert!((first.length() - 30_000).abs() < 500, "first length {}", first.length());
    assert!((second.length() - 20_000).abs() < 500, "second length {}", second.length());
    let _ = frame(&second_frames, Duration::from_millis(200));

    second.set_pause(true);
    wait("the second to pause", 5, || (second.state() == State::Paused).then_some(()));
    assert_eq!(first.state(), State::Playing, "pausing one paused the other");
    let generation = first.generation();
    second.stop();
    assert_eq!(first.generation(), generation, "the other player's media changed");
    assert!(first_rx.try_iter().count() > 0 && second_rx.try_iter().count() > 0, "each player sends its own events");
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    second.open(&format!("http://{nobody}/"), &[], true, &[]).unwrap();
    wait("the server not to be reached", 20, || (second.unreached() > 0).then_some(()));
    assert_eq!(first.unreached(), 0, "one player's trouble counted for the other");

    second.shutdown();
    drop(second);
    second_rx.try_iter().for_each(drop);
    assert!(second_rx.recv_timeout(Duration::from_secs(1)).is_err(), "a shut-down player still sends events");
    assert!(first_rx.recv_timeout(Duration::from_secs(2)).is_ok(), "the other player stopped sending events");
    assert_eq!(first.state(), State::Playing);
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_invert_and_sepia_reach_the_picture() {
    let (vlc, frames) = video_player();
    play(&vlc, &halves());
    let (px, w, h) = frame(&frames, Duration::from_millis(300));
    let red = mean(&region(&px, w, h, 0.1, 0.4));
    assert!(red[0] > 180.0 && red[2] < 80.0, "left half {red:?}");

    let mut fx = Effects::default();
    assert!(fx.set_filter("invert", filter_on()));
    apply(&vlc, &fx);
    let (px, w, h) = frame(&frames, Duration::from_millis(500));
    let inv = mean(&region(&px, w, h, 0.1, 0.4));
    // Red inverted is cyan.
    assert!(inv[0] < 80.0 && inv[1] > 170.0 && inv[2] > 170.0, "inverted left half {inv:?}");

    let mut fx = Effects::default();
    assert!(fx.set_filter("sepia", filter_on()));
    apply(&vlc, &fx);
    let (px, w, h) = frame(&frames, Duration::from_millis(500));
    let blue = mean(&region(&px, w, h, 0.6, 0.9));
    // Sepia tints everything brown: no blue to speak of.
    assert!(blue[2] < blue[0], "sepia right half {blue:?}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_transform_rotates_and_flips() {
    let (vlc, frames) = video_player();
    play(&vlc, &halves());
    let mut fx = Effects { transform: Transform::FlipHorizontal, ..Default::default() };
    apply(&vlc, &fx);
    let (px, w, h) = frame(&frames, Duration::from_millis(600));
    let left = mean(&region(&px, w, h, 0.1, 0.4));
    assert!(left[2] > 180.0 && left[0] < 80.0, "flipped: the left half should be blue, is {left:?}");

    fx.transform = Transform::Rotate90;
    apply(&vlc, &fx);
    // The memory output keeps its size, so the turned picture is squeezed
    // into it: red, on the left, ends up at the top.
    let (px, w, h) = frame(&frames, Duration::from_millis(800));
    let px = &px;
    let rows = |y0: f64, y1: f64| -> Vec<[u8; 3]> {
        let (a, b) = ((h as f64 * y0) as i32, (h as f64 * y1) as i32);
        (a..b).flat_map(|y| (w / 4..3 * w / 4).map(move |x| px[(y * w + x) as usize])).collect()
    };
    let (top, bottom) = (mean(&rows(0.05, 0.35)), mean(&rows(0.65, 0.9)));
    assert!(top[0] > 150.0 && top[2] < 100.0 && bottom[2] > 150.0, "rotated 90°: top {top:?}, bottom {bottom:?}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_adjust_saturation_zero_is_grey() {
    let (vlc, frames) = video_player();
    play(&vlc, &pattern());
    let mut fx = Effects::default();
    fx.adjust.enabled = true;
    fx.adjust.saturation = 0.0;
    vlc.set_adjust(&fx.adjust);
    apply(&vlc, &fx);
    let (px, _, _) = frame(&frames, Duration::from_millis(600));
    let grey = px.iter().filter(|p| p.iter().max().unwrap() - p.iter().min().unwrap() < 24).count();
    assert!(grey * 10 > px.len() * 9, "only {}% grey", grey * 100 / px.len());
}

/// Plays `path` into a WAV with ReVLC's audio settings, then reads it back.
fn record(path: &Path, setup: impl FnOnce(&Vlc)) -> (Vec<f32>, Vec<f32>) {
    let wav = work().join(format!("out-{}.wav", std::process::id()));
    let _ = std::fs::remove_file(&wav);
    let file = format!("--audiofile-file={}", wav.display());
    let vlc = load(&["--no-video", "--aout=afile", &file, "--audiofile-format=s16", "--audiofile-channels=2", "--audiofile-wav"]);
    vlc.open(path.to_str().unwrap(), &[], true, &[]).unwrap();
    wait("audio to play", 15, || (vlc.time() > 200).then_some(()));
    // Like ReVLC, which applies audio settings once the output exists.
    setup(&vlc);
    std::thread::sleep(Duration::from_millis(500));
    let mark = vlc.time();
    wait("three seconds of audio", 15, || (vlc.time() > mark + 3000).then_some(()));
    vlc.stop();
    drop(vlc);
    let bytes = std::fs::read(&wav).expect("libVLC wrote the WAV");
    let data = bytes.windows(4).position(|w| w == b"data").expect("a WAV data chunk") + 8;
    let samples: Vec<i16> = bytes[data..].as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)).collect();
    // From a moment after the settings were applied.
    let skip = ((mark + 300) * 48) as usize;
    let (l, r) = samples.as_chunks::<2>().0.iter().skip(skip).map(|&[a, b]| (a as f32 / 32768.0, b as f32 / 32768.0)).unzip();
    (l, r)
}

/// The bars' sound is read inside libVLC, so this also says whether its
/// filters are still laid out as `vlc_sound.rs` has them.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_what_is_heard_is_known_when_it_is_heard() {
    // A second of sound, a second of nothing, and so on.
    let beeps = media("beeps.wav", &["-f", "lavfi", "-i", "aevalsrc=0.5*sin(2*PI*1000*t)*lt(mod(t\\,2)\\,1):s=44100", "-t", "20"]);
    let vlc = load(&["--no-video", "--aout=adummy"]);
    play(&vlc, &beeps);
    wait("the sound to be known", 5, || vlc.heard());
    let start = Instant::now();
    let mut heard = Vec::new();
    // Twice as fast halfway, when it goes through scaletempo's own work.
    for (rate, until) in [(1.0, 4), (2.0, 7)] {
        vlc.set_rate(rate);
        std::thread::sleep(Duration::from_millis(500));
        vlc.heard();
        while start.elapsed() < Duration::from_secs(until) {
            std::thread::sleep(Duration::from_millis(100));
            let now = start.elapsed().as_secs_f64() * 1000.0;
            heard.extend(vlc.heard().unwrap().into_iter().map(|f| (rate, now + f.wait, f.wait, f.bands.iter().any(|b| *b > 60))));
        }
    }
    assert!(heard.iter().all(|h| (-200.0..3_000.0).contains(&h.2)), "{heard:?}");
    for (rate, long) in [(1.0, 1_000.0), (2.0, 500.0)] {
        let at: Vec<_> = heard.iter().filter(|h| h.0 == rate).collect();
        let turns: Vec<f64> = at.windows(2).filter(|w| w[0].3 != w[1].3).map(|w| w[1].1).collect();
        assert!(turns.len() >= 2, "at {rate}: {at:?}");
        assert!(turns.windows(2).all(|w| (w[1] - w[0] - long).abs() < 120.0), "at {rate}: {turns:?}");
    }
}

/// Runs `follow_visualisation` as the app does, while playback goes on.
fn follow(vlc: &Vlc, time: Duration) {
    let end = Instant::now() + time;
    while Instant::now() < end {
        vlc.follow_visualisation();
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_visualisations_draw_sound_but_not_over_video() {
    let wav = format!("--audiofile-file={}", work().join(format!("visual-{}.wav", std::process::id())).display());
    let vlc = load(&["--aout=afile", &wav, "--audiofile-wav"]);
    let frames: Frames = Arc::default();
    vlc.set_gtk_surface(frames.clone());
    assert!(vlc.available_visualisations().contains(&Visualisation::Spectrum), "{:?}", vlc.available_visualisations());

    // Off, as it starts: no picture at all.
    play(&vlc, &rising_tone());
    follow(&vlc, Duration::from_millis(500));
    assert!(frames.lock().unwrap().is_none() && !vlc.is_visualising());

    // Chosen while playing.
    vlc.choose_visualisation(Visualisation::Scope);
    let (first, ..) = frame(&frames, Duration::from_millis(500));
    let (second, ..) = frame(&frames, Duration::from_millis(300));
    assert!(vlc.is_visualising() && !vlc.has_video());
    assert!(first.iter().any(|p| p.iter().any(|&c| c > 100)), "only black");
    assert!(first != second, "the picture stands still");

    // The next file has video: that shows, and nothing else.
    play(&vlc, &halves());
    follow(&vlc, Duration::from_secs(1));
    let (px, w, h) = frame(&frames, Duration::from_millis(100));
    let left = mean(&region(&px, w, h, 0.1, 0.4));
    assert!(left[0] > 200.0 && left[2] < 60.0, "not the video: {left:?}");
    assert!(vlc.has_video() && !vlc.is_visualising());

    // And sound again, starting with the visualiser in place (the app hasn't
    // followed up yet), as adding it later drops a second of sound. The video
    // makes way for it, which mustn't look like playback has stopped.
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let end = Instant::now() + Duration::from_secs(20);
            while !done.load(std::sync::atomic::Ordering::Acquire) && Instant::now() < end {
                let state = vlc.state();
                assert!(!matches!(state, State::Stopped | State::Idle), "{state:?} between a video and a song");
            }
        });
        play(&vlc, &rising_tone());
        done.store(true, std::sync::atomic::Ordering::Release);
    });
    assert!(vlc.visualiser_running(), "added late after a video");
    follow(&vlc, Duration::from_millis(500));
    assert!(vlc.is_visualising() && !vlc.has_video());

    // The same from one sound file to the next, and after a stop.
    play(&vlc, &left_tone());
    assert!(vlc.visualiser_running(), "added late after a sound file");
    vlc.stop();
    play(&vlc, &rising_tone());
    assert!(vlc.visualiser_running(), "added late after a stop");
    follow(&vlc, Duration::from_millis(500));
    assert!(vlc.is_visualising());

    // Then off.
    vlc.choose_visualisation(Visualisation::Off);
    wait("the visualiser to go", 5, || (!vlc.visualiser_running()).then_some(()));
    follow(&vlc, Duration::from_millis(200));
    frames.lock().unwrap().take();
    std::thread::sleep(Duration::from_millis(500));
    assert!(frames.lock().unwrap().is_none() && !vlc.has_video());
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// The dominant frequency, from upward zero crossings (the tones are pure).
fn frequency(x: &[f32], rate: f32) -> f32 {
    let crossings = x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    crossings as f32 * rate / x.len() as f32
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_stereo_modes_route_channels() {
    let (l, r) = record(&left_tone(), |_| {});
    assert!(rms(&l) > 0.05 && rms(&r) < 0.01, "plain stereo: left {} right {}", rms(&l), rms(&r));
    let (l, r) = record(&left_tone(), |vlc| {
        vlc.set_stereo_mode(StereoMode::Mono.code());
    });
    let diff = l.iter().zip(&r).map(|(a, b)| (a - b).abs()).fold(0.0_f32, f32::max);
    assert!(rms(&r) > 0.02 && diff < 0.02, "mono: left {} right {} max diff {diff}", rms(&l), rms(&r));
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_pitch_filter_shifts_an_octave() {
    let (l, _) = record(&left_tone(), |_| {});
    let base = frequency(&l, 48_000.0);
    assert!((base - 440.0).abs() < 15.0, "base {base} Hz");
    let mut fx = Effects::default();
    let mut pitch = filter_on();
    pitch.values.insert("pitch-shift".into(), 12.0);
    assert!(fx.set_filter("pitch", pitch));
    let (l, _) = record(&left_tone(), |vlc| vlc.set_audio_filters(&audio_chain(&fx), &fx.audio_params(), true));
    let shifted = frequency(&l, 48_000.0);
    assert!((shifted - 880.0).abs() < 30.0, "+12 semitones gave {shifted} Hz");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_equalizer_presets_change_the_level() {
    let (flat, _) = record(&left_tone(), |_| {});
    let vlc = load(&["--no-audio"]);
    let presets = vlc.equalizer_presets();
    assert!(presets.len() >= 18, "{} presets", presets.len());
    drop(vlc);
    // A preset that cuts the mid band, where 440 Hz is.
    let (cut, _) = record(&left_tone(), |vlc| {
        let bands: Vec<f32> = vlc.equalizer_bands().iter().map(|&hz| if (250.0..=1000.0).contains(&hz) { -15.0 } else { 0.0 }).collect();
        vlc.set_equalizer(Some((0.0, &bands)));
    });
    assert!(rms(&cut) < rms(&flat) * 0.5, "cutting 440 Hz by 15 dB: {} vs {}", rms(&cut), rms(&flat));
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_tracks_chapters_and_subtitles() {
    let srt = work().join("line.srt");
    // More lines before the current one than libVLC takes at once, and one
    // after it: libVLC is done with a file once it has read the last.
    let old: String = (0..200).map(|i| format!("{}\n00:00:00,{i:03} --> 00:00:00,{:03}\nold\n\n", i + 1, i + 1)).collect();
    std::fs::write(&srt, old + "201\n00:00:05,000 --> 00:01:00,000\nSUBTITLE\n\n202\n00:01:00,000 --> 00:02:00,000\nlater\n").unwrap();
    let meta = work().join("chapters.txt");
    std::fs::write(&meta, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=10000\ntitle=One\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=10000\nEND=20000\ntitle=Two\n").unwrap();
    let file = media("tracks.mkv", &[
        "-f", "lavfi", "-i", "color=c=0x204060:size=320x180:rate=24", "-f", "lavfi", "-i", "sine=frequency=440",
        "-f", "lavfi", "-i", "sine=frequency=880", "-i", meta.to_str().unwrap(),
        "-map", "0", "-map", "1", "-map", "2", "-map_metadata", "3", "-t", "20", "-c:v", "mpeg4", "-c:a", "aac",
        "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=fre",
    ]);
    let vlc = load(&["--aout=dummy"]);
    let frames: Frames = Arc::default();
    vlc.set_gtk_surface(frames.clone());
    vlc.subscribe(std::sync::mpsc::channel().0);
    play(&vlc, &file);
    wait("tracks", 5, || (vlc.audio_tracks().len() >= 2).then_some(()));
    let audio: Vec<i32> = vlc.audio_tracks().iter().map(|t| t.id).filter(|&id| id >= 0).collect();
    assert_eq!(audio.len(), 2, "{:?}", vlc.audio_tracks());
    vlc.set_audio_track(audio[1]);
    wait("the second audio track", 5, || (vlc.audio_track() == audio[1]).then_some(()));
    let chapters = vlc.chapters();
    // libVLC keeps a leading space from the container's chapter title.
    assert_eq!(chapters.iter().map(|c| c.name.trim()).collect::<Vec<_>>(), ["One", "Two"]);
    vlc.set_chapter(1);
    wait("chapter two", 5, || (vlc.time() >= 9_500).then_some(()));
    // An external subtitle, selected and drawn into the frame in the middle of its line.
    vlc.set_time(10_000);
    wait("the middle of the line", 5, || (vlc.time() > 10_300).then_some(()));
    // As ReVLC does: libVLC takes subtitles by URI, not path.
    vlc.add_subtitle(&crate::playlist_file::file_uri(srt.to_str().unwrap()), true).unwrap();
    wait("the subtitle track", 5, || (vlc.subtitle_track() >= 0).then_some(()));
    let text = || wait("subtitle text in the frame", 10, || {
        let (px, w, h) = frame(&frames, Duration::from_millis(200));
        let n = (h * 2 / 3..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| px[(y * w + x) as usize].iter().all(|&c| c > 180)).count();
        // The background (dark blue) has none; small text has a few dozen.
        (n > 15).then_some(n)
    });
    text();
    // Off, and on again in the middle of its line.
    let track = vlc.subtitle_track();
    vlc.set_subtitle_track(-1);
    std::thread::sleep(Duration::from_millis(500));
    vlc.set_subtitle_track(track);
    text();
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_thumbnails_follow_the_file() {
    let vlc = load(&["--no-audio"]);
    let path = work().join("replaced.mp4");
    std::fs::copy(halves(), &path).unwrap();
    let out = work().join("thumb.jpg");
    vlc.thumbnail(path.to_str().unwrap(), &out, 0.5, 160).unwrap();
    let thumb = image::open(&out).unwrap().to_rgb8();
    let left = thumb.get_pixel(20, thumb.height() / 2);
    assert!(left[0] > 150 && left[2] < 100, "thumbnail left {left:?}");
    // The same path, other content: the next thumbnail shows the new file.
    let other = media("green.mp4", &["-f", "lavfi", "-i", "color=c=green:size=320x180:rate=24", "-t", "20", "-c:v", "mpeg4"]);
    std::fs::copy(other, &path).unwrap();
    vlc.thumbnail(path.to_str().unwrap(), &out, 0.5, 160).unwrap();
    let thumb = image::open(&out).unwrap().to_rgb8();
    let px = thumb.get_pixel(20, thumb.height() / 2);
    assert!(px[1] > 100 && px[0] < 100, "after replacing the file the thumbnail is {px:?}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_opens_long_unicode_paths_and_local_hls() {
    // The app is long-path aware on Windows through its manifest
    // (windows/app.manifest), which this test executable doesn't have, so
    // Windows gets a Unicode path under 260 characters here; the Cua suite
    // covers long paths with the real app.
    let segments = if cfg!(windows) { 3 } else { 12 };
    let deep = work().join(vec!["Ünïcødé 視頻 テスト — segment"; segments].join(std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(&deep).unwrap();
    let file = deep.join("長いファイル名.mp4");
    std::fs::copy(pattern(), &file).unwrap();
    let chars = file.to_string_lossy().chars().count();
    assert!(if cfg!(windows) { chars < 260 } else { chars > 300 }, "{chars} characters");
    let (vlc, _frames) = video_player();
    play(&vlc, &file);

    let hls = work().join("hls");
    std::fs::create_dir_all(&hls).unwrap();
    let list = hls.join("stream.m3u8");
    if !list.exists() {
        let ffmpeg = std::env::var("REVLC_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
        let ok = std::process::Command::new(ffmpeg)
            .current_dir(&hls)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "12"])
            .args(["-c:v", "mpeg4", "-f", "hls", "-hls_time", "2", "-hls_list_size", "0", "stream.m3u8"])
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }
    play(&vlc, &list);
    assert!(vlc.length() > 10_000, "HLS length {}", vlc.length());
}

/// Whether this FFmpeg has `encoder`.
fn has_encoder(encoder: &str) -> bool {
    let ffmpeg = std::env::var("REVLC_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
    let out = std::process::Command::new(ffmpeg).args(["-hide_banner", "-encoders"]).output().expect("FFmpeg runs");
    String::from_utf8_lossy(&out.stdout).lines().any(|l| l.split_whitespace().nth(1) == Some(encoder))
}

/// Red on the left, blue on the right, `w`×`h`, in `codec`. Each half is
/// an even width: some FFmpegs (Ubuntu's) round an odd one down on the way
/// to 4:2:0, so 318 wide came out 316.
fn halves_in(name: &str, w: u32, h: u32, codec: &[&str]) -> PathBuf {
    let left = (w / 2 + 1) & !1;
    let (half, size) = (format!("color=c=red:size={left}x{h}:rate=24"), format!("color=c=blue:size={}x{h}:rate=24", w - left));
    let mut args = vec!["-f", "lavfi", "-i", &half, "-f", "lavfi", "-i", &size, "-filter_complex", "[0][1]hstack", "-t", "3"];
    args.extend_from_slice(codec);
    media(name, &args)
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_plays_the_common_codecs_and_sizes() {
    // AV1 with whichever encoder this FFmpeg has: the Windows one has no
    // SVT-AV1.
    let av1: (&str, &[&str]) = [
        ("libsvtav1", &["-c:v", "libsvtav1", "-preset", "12"][..]),
        ("libaom-av1", &["-c:v", "libaom-av1", "-cpu-used", "8", "-row-mt", "1"][..]),
        ("librav1e", &["-c:v", "librav1e", "-speed", "10"][..]),
    ]
    .into_iter()
    .find(|(encoder, _)| has_encoder(encoder))
    .unwrap_or(("an AV1 encoder", &[]));
    // (file, width, height, encoder, its arguments)
    let cases: &[(&str, u32, u32, &str, &[&str])] = &[
        ("h264.mp4", 320, 180, "libx264", &["-c:v", "libx264", "-pix_fmt", "yuv420p"]),
        ("hevc.mp4", 320, 180, "libx265", &["-c:v", "libx265", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"]),
        ("hevc-10bit.mkv", 320, 180, "libx265", &["-c:v", "libx265", "-pix_fmt", "yuv420p10le"]),
        ("vp9.webm", 320, 180, "libvpx-vp9", &["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8"]),
        ("av1.mkv", 320, 180, av1.0, av1.1),
        ("odd-size.mp4", 318, 178, "libx264", &["-c:v", "libx264", "-pix_fmt", "yuv420p"]),
        ("portrait.mp4", 180, 320, "libx264", &["-c:v", "libx264", "-pix_fmt", "yuv420p"]),
        ("4k.mp4", 3840, 2160, "libx264", &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-preset", "ultrafast"]),
    ];
    let (mut missing, mut padded) = (Vec::new(), Vec::new());
    for (name, w, h, encoder, codec) in cases {
        if !has_encoder(encoder) {
            missing.push(*encoder);
            continue;
        }
        let file = halves_in(name, *w, *h, codec);
        // The memory output scales anything bigger down to fit 1080p.
        let scale = (1920.0 / *w as f64).min(1080.0 / *h as f64).min(1.0);
        let (w, h) = (&((*w as f64 * scale) as u32), &((*h as f64 * scale) as u32));
        let (vlc, frames) = video_player();
        play(&vlc, &file);
        let (px, fw, fh) = frame(&frames, Duration::from_millis(300));
        // Not the decoder's padded size: that drew a strip below or to the
        // right, or, scaled down to 1080p, a squeezed picture (4K H.264
        // came out 1904×1080).
        if (fw as u32, fh as u32) != (*w, *h) {
            padded.push(format!("{name} {w}×{h} as {fw}×{fh}"));
            vlc.stop();
            continue;
        }
        let (w, h) = (fw, fh);
        let (left, right) = (mean(&region(&px, w, h, 0.1, 0.4)), mean(&region(&px, w, h, 0.6, 0.9)));
        assert!(left[0] > 180.0 && left[2] < 80.0, "{name}: left half {left:?}");
        assert!(right[2] > 180.0 && right[0] < 80.0, "{name}: right half {right:?}");
        vlc.stop();
    }
    // Every FFmpeg the tests run with (Linux's, the macOS and Windows
    // sidecars) has these encoders; a missing one means the set shrank.
    assert!(missing.is_empty(), "this FFmpeg can't make: {missing:?}");
    assert!(padded.is_empty(), "frames at the wrong size: {padded:?}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_shows_rotated_video_turned() {
    // Near square, so its padded size fits it either way round: the
    // track's rotation decides. Shown turned a quarter, 310×318.
    let plain = halves_in("near-square.mp4", 318, 310, &["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    let turned = media("near-square-rotated.mp4", &["-display_rotation", "90", "-i", plain.to_str().unwrap(), "-c", "copy"]);
    let (vlc, frames) = video_player();
    play(&vlc, &turned);
    let (px, w, h) = frame(&frames, Duration::from_millis(300));
    assert_eq!((w, h), (310, 318), "frame size");
    // What the mini player takes its shape from.
    let aspect = Engine::video_aspect(&vlc).expect("the picture's shape");
    assert!((aspect - 310.0 / 318.0).abs() < 0.001, "shape {aspect}");
    // A quarter turn anticlockwise: red on the left goes to the bottom.
    let rows = |y0: f64, y1: f64| -> Vec<[u8; 3]> { px[(h as f64 * y0) as usize * w as usize..(h as f64 * y1) as usize * w as usize].to_vec() };
    let (top, bottom) = (mean(&rows(0.1, 0.4)), mean(&rows(0.6, 0.9)));
    assert!(top[2] > 180.0 && top[0] < 80.0, "top {top:?}");
    assert!(bottom[0] > 180.0 && bottom[2] < 80.0, "bottom {bottom:?}");
    vlc.stop();
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_switches_video_tracks() {
    // Red 320×240, then blue 320×180, with a keyframe every half second
    // so the switch has one to start from.
    let two = media(
        "two-video-tracks.mkv",
        &[
            "-f", "lavfi", "-i", "color=c=red:size=320x240:rate=24",
            "-f", "lavfi", "-i", "color=c=blue:size=320x180:rate=24",
            "-map", "0", "-map", "1", "-t", "10", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "12",
        ],
    );
    let (vlc, frames) = video_player();
    play(&vlc, &two);
    // Each at its own size: both fit the first's padded size.
    let (px, w, h) = frame(&frames, Duration::from_millis(300));
    assert_eq!((w, h), (320, 240), "first track");
    assert!(mean(&px)[0] > 180.0, "the first track isn't red");
    let ids: Vec<i32> = vlc.video_tracks().into_iter().map(|t| t.id).filter(|&id| id >= 0).collect();
    assert_eq!(ids.len(), 2, "video tracks {ids:?}");
    vlc.set_video_track(ids[1]);
    let (_, w, h) = wait("the second track", 10, || {
        let (px, w, h) = frame(&frames, Duration::from_millis(100));
        let c = mean(&px);
        (c[2] > 180.0 && c[0] < 80.0).then_some((px, w, h))
    });
    assert_eq!((w, h), (320, 180), "second track");
    let aspect = Engine::video_aspect(&vlc).expect("the second track's shape");
    assert!((aspect - 320.0 / 180.0).abs() < 0.001, "shape {aspect}");

    // Paused, the other track's picture shows without playing on.
    vlc.set_pause(true);
    wait("paused", 5, || (vlc.state() == State::Paused).then_some(()));
    let _ = frame(&frames, Duration::from_millis(300));
    let at = vlc.time();
    vlc.set_video_track(ids[0]);
    let (_, w, h) = wait("the first track while paused", 5, || {
        let f = frames.lock().unwrap().take()?;
        let px: Vec<[u8; 3]> = (0..f.height)
            .flat_map(|y| (0..f.width as usize).map(move |x| (y, x)))
            .map(|(y, x)| {
                let i = (y * f.stride) as usize + x * 4;
                [f.pixels[i + 2], f.pixels[i + 1], f.pixels[i]]
            })
            .collect();
        (mean(&px)[0] > 180.0).then_some((px, f.width, f.height))
    });
    assert_eq!((w, h), (320, 240), "first track again");
    assert_eq!(vlc.state(), State::Paused, "still paused");
    assert!((vlc.time() - at).abs() < 100, "at the same time: {} then {}", at, vlc.time());
    vlc.stop();
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_broken_files_end_cleanly_and_the_next_file_plays() {
    let good = std::fs::read(pattern()).unwrap();
    let truncated = work().join("truncated.mp4");
    std::fs::write(&truncated, &good[..good.len() / 3]).unwrap();
    let garbage = work().join("garbage.mp4");
    std::fs::write(&garbage, (0..200_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect::<Vec<_>>()).unwrap();
    let empty = work().join("empty.mp4");
    std::fs::write(&empty, b"").unwrap();
    let (vlc, frames) = video_player();
    for bad in [&truncated, &garbage, &empty] {
        vlc.open(bad.to_str().unwrap(), &[], true, &[]).unwrap();
        // Ends or fails within a few seconds; never stuck opening.
        wait(&format!("{} to end or fail", bad.display()), 20, || {
            matches!(vlc.state(), State::Ended | State::Error | State::Stopped).then_some(())
        });
    }
    play(&vlc, &pattern());
    let (_, w, _) = frame(&frames, Duration::from_millis(200));
    assert_eq!(w, 320, "the player still works after the broken files");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_reads_a_songs_tags_and_cover() {
    // A tagged song with a cover picture inside it.
    let song = media("tagged.mp3", &[
        "-f", "lavfi", "-t", "3", "-i", "sine=frequency=440:sample_rate=44100", "-f", "lavfi", "-i", "color=c=red:size=64x64:rate=25:duration=0.04",
        "-map", "0:a", "-map", "1:v", "-c:a", "libmp3lame", "-c:v", "mjpeg", "-disposition:v", "attached_pic",
        "-id3v2_version", "3", "-metadata", "title=Teardrop", "-metadata", "artist=Massive Attack", "-metadata", "album=Mezzanine",
        "-metadata", "album_artist=Massive Attack", "-metadata", "track=3/11", "-metadata", "disc=1/1", "-metadata", "genre=Trip hop",
        "-metadata", "date=1998",
    ]);
    let vlc = load(&["--no-audio"]);
    let tags = vlc.parse(song.to_str().unwrap(), 10_000).unwrap();
    assert_eq!(tags.title.as_deref(), Some("Teardrop"));
    assert_eq!(tags.artist.as_deref(), Some("Massive Attack"));
    assert_eq!(tags.album.as_deref(), Some("Mezzanine"));
    assert_eq!(tags.album_artist.as_deref(), Some("Massive Attack"));
    assert_eq!(tags.genre.as_deref(), Some("Trip hop"));
    assert_eq!((tags.track, tags.disc), (Some(3), Some(1)), "\"3/11\" is track 3");
    assert_eq!(tags.date.as_deref().and_then(|d| d.get(..4)), Some("1998"));
    assert!((2_500..4_000).contains(&tags.duration), "duration {} ms", tags.duration);
    let cover = tags.artwork.expect("the cover inside the file");
    assert!(crate::meta::resize_art(Path::new(&cover), &work().join("tagged-cover.jpg"), 360).is_ok(), "the cover at {cover} opens as a picture");
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_browses_a_folder_the_way_it_browses_a_server() {
    // libVLC lists a file:// folder through the same path as an FTP or
    // UPnP one, so this checks ReVLC's side of browsing without a network.
    let dir = work().join(format!("browse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Season 1")).unwrap();
    std::fs::copy(pattern(), dir.join("Pilot episode.mp4")).unwrap();
    std::fs::copy(left_tone(), dir.join("Season 1").join("Theme.wav")).unwrap();
    let vlc = load(&["--no-audio"]);
    let url = crate::playlist_file::file_uri(dir.to_str().unwrap());
    let listed = vlc.browse(&url, 10_000).unwrap();
    let mut found: Vec<(String, bool)> = listed.iter().map(|e| (e.name.clone(), e.dir)).collect();
    found.sort();
    assert_eq!(found, [("Pilot episode.mp4".to_string(), false), ("Season 1".to_string(), true)]);
    // Each entry's address opens in turn: a folder lists, a file is one to play.
    let season = listed.iter().find(|e| e.dir).unwrap();
    let inside = vlc.browse(&season.uri, 10_000).unwrap();
    assert_eq!(inside.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Theme.wav"]);
    assert!(inside[0].uri.starts_with("file://") && inside[0].uri.ends_with("Theme.wav"), "{}", inside[0].uri);
    // Nothing there: an error to show, not an empty folder.
    assert!(vlc.browse(&format!("{url}/missing"), 5_000).is_err());
    // Looking for servers starts and stops without one being there.
    vlc.discovery_start();
    vlc.discovery_start();
    let _ = vlc.discovered();
    vlc.discovery_stop();
    assert_eq!(vlc.discovered(), []);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_lists_every_option_and_applies_changes_to_the_next_video() {
    use options::{Kind, Value};
    let (vlc, frames) = video_player();
    let list = vlc.instance().options().unwrap();
    assert!(list.len() > 500, "only {} options", list.len());
    let find = |name: &str| list.iter().find(|o| o.name == name).unwrap_or_else(|| panic!("no {name}"));
    let caching = find("network-caching");
    assert_eq!((caching.kind, caching.min, caching.max, &caching.default), (Kind::Int, Some(0.0), Some(60_000.0), &Value::Int(1000)));
    assert_eq!((caching.module.as_str(), caching.category), ("core", 4));
    assert!(find("avcodec-skip-frame").choices.iter().any(|(v, _)| *v == Value::Int(0)));
    assert!(find("demux").choices.iter().any(|(v, _)| *v == Value::Str("mp4".into())), "module options list the plugins");
    // One "Automatic" for a module left to libVLC, "" or "any" alike.
    for o in list.iter().filter(|o| o.kind == Kind::Module && [Value::Str(String::new()), Value::Str("any".into())].contains(&o.default)) {
        let automatic: Vec<_> = o.choices.iter().filter(|(v, label)| *v == o.default || label == "Automatic").collect();
        assert_eq!(automatic, [&(o.default.clone(), "Automatic".to_string())], "{}", o.name);
    }
    // The guard on the file's names lets every one that can be changed by.
    let refused: Vec<&str> = list.iter().map(|o| o.name.as_str()).filter(|n| crate::advanced::refused(n)).collect();
    assert_eq!(refused, Vec::<&str>::new());

    // Taken by the next video, and gone again after a reset.
    let instance = vlc.instance();
    assert!(!instance.set_option("no-such-option", &Value::Bool(true)));
    assert!(!instance.set_option("start-time", &Value::Str("ten".into())));
    assert!(instance.set_option("start-time", &Value::Float(10.0)));
    play(&vlc, &pattern());
    assert!(vlc.time() >= 9_500, "started at {}", vlc.time());
    assert!(instance.set_option("start-time", &find("start-time").default));
    play(&vlc, &pattern());
    assert!(vlc.time() < 5_000, "started at {}", vlc.time());

    // Filters asked for under Advanced stay in front of the Effects panel's.
    options::set_base_chain("video-filter", "sepia:");
    assert_eq!(options::with_base_chain("video-filter", "invert"), "sepia:invert");
    assert_eq!(options::with_base_chain("video-filter", ""), "sepia");
    options::set_base_chain("video-filter", "");
    assert_eq!(options::with_base_chain("video-filter", "invert"), "invert");

    // The next video takes them up, and drops them after a reset.
    let red = |base: &str| {
        options::set_base_chain("video-filter", base);
        play(&vlc, &halves());
        let (pixels, w, h) = frame(&frames, Duration::from_millis(500));
        pixels[(h / 2 * w + w / 4) as usize][0]
    };
    assert!(red("invert") < 60);
    assert!(red("") > 200);
}

/// A start with this advanced.json: what's left in it, the notice, and
/// whether the next start would be held against it.
fn start_with(json: &str) -> (serde_json::Value, String, bool) {
    let dir = work().join("advanced-start");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("advanced.json"), json).unwrap();
    let args = ["--no-audio".to_string()];
    assert!(crate::advanced::load_engine(&dir, None, &args, &[], &Default::default(), &[]).is_ok());
    // (Nothing left, no file.)
    let saved = std::fs::read(dir.join("advanced.json")).map_or(serde_json::Value::Null, |json| serde_json::from_slice(&json).unwrap());
    (saved, crate::advanced::take_notice().unwrap_or_default(), dir.join("advanced-starting.json").exists())
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_starts_without_the_advanced_settings_it_cannot_take() {
    // One it doesn't have, the start of a name, a value of another type.
    let (saved, notice, guarded) = start_with(r#"{"options":{"gain":2.0,"gone-option":1,"network-cachi":5,"http-proxy":true}}"#);
    assert_eq!(saved["options"], serde_json::json!({ "gain": 2.0 }));
    assert!(notice.contains("gone-option, http-proxy, network-cachi"), "{notice}");
    assert!(guarded && saved["suspended"] != true);

    let (saved, notice, guarded) = start_with(r#"{"options":{"gone-option":1}}"#);
    assert!(saved.is_null() && !notice.is_empty());
    assert!(!guarded, "a start without any isn't held against the next one");
}

/// libVLC's messages reach the Messages panel, formatted, and its debug
/// ones only while the panel asks for them.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_messages_reach_the_panel() {
    let read = |verbosity| {
        let messages = crate::messages::read("test", 0, verbosity);
        serde_json::to_value(messages).unwrap()["messages"].as_array().unwrap().clone()
    };
    let debug = |messages: &[serde_json::Value]| messages.iter().filter(|m| m["level"] == "debug").count();
    let vlc = load(&["--no-audio", "--vout=dummy"]);
    play(&vlc, &pattern());
    assert_eq!(debug(&read(1)), 0);
    vlc.stop();
    read(2);
    play(&vlc, &pattern());
    let messages = read(2);
    assert!(debug(&messages) > 20, "{messages:?}");
    // One with a formatted string in it.
    assert!(messages.iter().any(|m| m["text"].as_str().unwrap().contains("pattern.mp4")), "{messages:?}");
    assert!(messages.iter().all(|m| m["source"].as_str().unwrap().len() > 3));
    crate::messages::close("test");
    assert_eq!(debug(&read(1)), 0);
    // A file that isn't there is an error, which is always kept.
    let _ = vlc.open("/nowhere/at-all.mp4", &[], true, &[]);
    wait("the error", 10, || read(0).iter().any(|m| m["level"] == "error" && m["text"].as_str().unwrap().contains("at-all.mp4")).then_some(()));
}

/// A file the user plays along gives a second audio track; one a playlist
/// file asks for doesn't: libVLC only takes that from someone it trusts.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_only_the_users_options_are_trusted() {
    let film = media("one-track.mp4", &["-f", "lavfi", "-i", "color=c=red:size=320x180:rate=24", "-f", "lavfi", "-i", "sine=frequency=440", "-t", "20", "-c:v", "mpeg4", "-c:a", "aac"]);
    let sound = media("along.m4a", &["-f", "lavfi", "-i", "sine=frequency=880", "-t", "20", "-c:a", "aac", "-metadata", "title=Someone's song"]);
    let along = [format!(":input-slave={}", crate::playlist_file::file_uri(sound.to_str().unwrap()))];
    let vlc = load(&["--aout=dummy", "--vout=dummy"]);
    let tracks = |options: &[String], user_options: &[String]| {
        vlc.open(film.to_str().unwrap(), options, false, user_options).unwrap();
        wait("playback to start", 15, || (vlc.state() == State::Playing && vlc.time() > 500).then_some(()));
        vlc.audio_tracks().iter().filter(|t| t.id >= 0).count()
    };
    assert_eq!(tracks(&along, &[]), 1);
    assert_eq!(tracks(&[], &along), 2);
    // The film keeps its own name, not the other file's.
    assert_eq!(wait("the film's name", 5, || vlc.media_title()), "one-track.mp4");
    // As it does with one given for everything (a command-line option or VLC's setting).
    let all = load(&["--aout=dummy", "--vout=dummy", &format!("--input-slave={}", sound.to_str().unwrap())]);
    all.open(film.to_str().unwrap(), &[], false, &[]).unwrap();
    wait("both files' sound", 15, || (all.audio_tracks().iter().filter(|t| t.id >= 0).count() == 2).then_some(()));
    // By now libVLC has the other file's.
    wait("playback to go on", 15, || (all.time() > 500).then_some(()));
    assert_eq!(wait("the film's name again", 5, || all.media_title()), "one-track.mp4");
    drop(all);
    // Picked, it's heard too.
    let played = || vlc.stats().map_or(0, |s| s.played_abuffers);
    vlc.set_audio_track(vlc.audio_tracks().last().unwrap().id);
    std::thread::sleep(Duration::from_millis(700));
    let before = played();
    wait("the other file's sound", 5, || (played() > before + 20).then_some(()));
}

/// Every subtitle file next to a video is listed once when it's opened again,
/// and the remembered one is shown, or else what libVLC picks by itself. It
/// finds them by itself, drops the ones it's told about and has its own ideas
/// about languages, so the name rules alone don't say how it turns out.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_a_reopened_video_shows_the_subtitles_it_had() {
    let srt = "1\n00:00:00,000 --> 00:01:00,000\nSUBTITLE\n";
    let embedded = work().join("embedded.srt");
    std::fs::write(&embedded, srt).unwrap();
    let made = media("embedded-en.mkv", &[
        "-f", "lavfi", "-i", "color=c=red:size=320x180:rate=24", "-i", embedded.to_str().unwrap(), "-map", "0", "-map", "1",
        "-t", "20", "-c:v", "mpeg4", "-c:s", "srt", "-metadata:s:s:0", "language=eng",
    ]);
    // The user's languages: ReVLC's setting, by default the system's.
    for (languages, picked) in [("--sub-language=en", "English"), ("--sub-language=none", ""), ("--no-video-title-show", "German")] {
        let (shared, _, _, dir) = crate::tests::test_shared("subtitles-it");
        std::fs::create_dir_all(dir.join("elsewhere")).unwrap();
        let film = dir.join("Film.mkv");
        std::fs::copy(&made, &film).unwrap();
        // libVLC names a track after the language in the file's name.
        let file = |name: &str| {
            std::fs::write(dir.join(name), srt).unwrap();
            dir.join(name)
        };
        let engine = Arc::new(load(&["--no-audio", "--vout=dummy", languages]));
        let core = crate::tests::test_window(&shared, engine.clone());
        core.playlist().add(vec![crate::playlist::Item {
            uri: film.to_string_lossy().into_owned(), title: "Film".into(), options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None,
        }]);
        // Opens it, for the languages listed and the one shown.
        let open = |options: &[&str], listed: &str, shown: &str| {
            core.playlist().items[0].user_options = options.iter().map(|o| o.to_string()).collect();
            core.play_index(0).unwrap();
            let tracks = || engine.subtitle_tracks().into_iter().filter(|t| t.id >= 0).collect::<Vec<_>>();
            wait("the subtitle tracks", 15, || (engine.state() == State::Playing && tracks().len() >= listed.split(' ').count()).then_some(()));
            // Any listed twice would follow, and another pick.
            std::thread::sleep(Duration::from_millis(300));
            core.restore_tracks(true);
            std::thread::sleep(Duration::from_millis(100));
            let language = |name: &str| name.rsplit('[').next().unwrap().trim_end_matches(']').to_string();
            let mut names: Vec<_> = tracks().iter().map(|t| language(&t.name)).collect();
            names.sort();
            let now = tracks().iter().find(|t| t.id == engine.subtitle_track()).map(|t| language(&t.name)).unwrap_or_default();
            assert_eq!((names.join(" ").as_str(), now.as_str()), (listed, shown), "{languages} {options:?}");
        };
        use crate::SavedSubtitle::{Added, Already};
        let german = file("Film.de.srt");
        // Nothing remembered: up to libVLC.
        open(&[], "English German", picked);
        let uri = core.current_uri().unwrap();
        let add = |path: &Path| core.add_saved_subtitle(&uri, path, false).unwrap();
        assert!(add(&german) == Already);
        // The only file next to the film, against the embedded track.
        core.history().add_subtitle_file(&uri, &crate::playlist_file::file_uri(&german.to_string_lossy()));
        open(&[], "English German", "German");
        // The second of two.
        let french = file("Film.v2.fr.srt");
        assert!(add(&french) == Added);
        open(&[], "English French German", "French");
        // One in the folder with a name libVLC doesn't match, and one from another.
        assert!(add(&file("Something.es.srt")) == Added);
        open(&[], "English French German Spanish", "Spanish");
        assert!(add(&file("elsewhere/Film.it.srt")) == Added);
        open(&[], "English French German Italian Spanish", "Italian");
        // With options of the film's own that change what libVLC looks for.
        core.history().add_subtitle_file(&uri, &crate::playlist_file::file_uri(&french.to_string_lossy()));
        open(&[":no-sub-autodetect-file"], "English French German Italian Spanish", "French");
        open(&[":sub-autodetect-fuzzy=1"], "English French German Italian Spanish", "French");
        // And one that says which to show.
        open(&[":sub-track=0"], "English French German Italian Spanish", "English");
        // Turned off, or the embedded track picked.
        core.remember_track(crate::history::TrackKind::Subtitle, -1);
        open(&[], "English French German Italian Spanish", "");
        let english = engine.subtitle_tracks().into_iter().find(|t| t.name.contains("English")).unwrap();
        core.remember_track(crate::history::TrackKind::Subtitle, english.id);
        open(&[], "English French German Italian Spanish", "English");
        // The one to show is gone: up to libVLC again, with what's left.
        core.history().add_subtitle_file(&uri, &crate::playlist_file::file_uri(&french.to_string_lossy()));
        std::fs::remove_file(&french).unwrap();
        open(&[], "English German Italian Spanish", picked);
        engine.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A short video with two audio tracks and subtitles.
fn many_tracks() -> PathBuf {
    let srt = work().join("many.srt");
    std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:08,000\nHELLO THERE\n").unwrap();
    media("many.mkv", &[
        "-f", "lavfi", "-i", "color=c=black:size=320x180:rate=24", "-f", "lavfi", "-i", "sine=frequency=440", "-f", "lavfi", "-i", "sine=frequency=880",
        "-i", srt.to_str().unwrap(), "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-t", "6", "-c:v", "mpeg4", "-c:a", "aac", "-c:s", "srt",
    ])
}

/// Decodes all of `path` with FFmpeg, which must find nothing wrong with it.
fn decodes(path: &Path) {
    let ffmpeg = std::env::var("REVLC_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
    let out = std::process::Command::new(ffmpeg).args(["-v", "error", "-i"]).arg(path).args(["-map", "0:v?", "-map", "0:a?", "-f", "null", "-"]).output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{}: {}", path.display(), String::from_utf8_lossy(&out.stderr));
}

/// An empty folder with characters stream output chains give a meaning to.
fn odd_folder(name: &str) -> PathBuf {
    let dir = work().join(format!("{name}, it's {{ö}}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn job(profile: &str, folder: &Path) -> crate::convert::Work {
    crate::convert::Work {
        item: crate::playlist::Item::new(many_tracks().to_string_lossy()),
        profile: crate::convert::profiles::builtin().into_iter().find(|p| p.id == profile).unwrap().profile,
        all_audio: true,
        subtitle: None,
        folder: folder.into(),
        name: "made".into(),
    }
}

fn kinds(vlc: &Vlc, path: &Path) -> (i64, Vec<(&'static str, String)>) {
    let (length, tracks) = vlc.inspect(path.to_str().unwrap(), &[], 10_000, &|| false).unwrap();
    let mut kinds: Vec<_> = tracks.into_iter().map(|t| (t.kind, t.codec)).collect();
    kinds.sort();
    (length, kinds)
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_converts_and_draws_subtitles() {
    let (vlc, dir) = (load(&[]), odd_folder("convert"));
    let mut work = job("h264-aac-mp4", &dir);
    work.profile.video.subtitles = true;
    work.profile.video.width = 160;
    // More than the 250 pictures up to the encoder's second keyframe.
    work.profile.video.fps = 60.0;
    let mut times = Vec::new();
    let done = crate::convert::convert(&vlc, &work, &Default::default(), &mut |p| times.push(p.time)).unwrap();
    assert_eq!((done.output.as_path(), done.note), (dir.join("made.mp4").as_path(), None));
    decodes(&done.output);
    let (length, tracks) = kinds(&vlc, &done.output);
    assert!((5000..=6500).contains(&length), "{length} ms");
    assert_eq!(tracks.iter().map(|t| t.0).collect::<Vec<_>>(), ["audio", "video"]);
    assert_eq!((tracks[0].1.as_str(), tracks[1].1.as_str()), ("mp4a", "h264"));
    // White letters on black, in a picture half the size, from the start.
    let (player, frames) = video_player();
    let mut mov = work.clone();
    mov.profile.container = crate::convert::profiles::Container::Mov;
    let mov = crate::convert::convert(&vlc, &mov, &Default::default(), &mut |_| {}).unwrap();
    for made in [&done.output, &mov.output] {
        play(&player, made);
        let (_, w, _) = frame(&frames, Duration::from_millis(500));
        assert!(player.time() < 2000, "{}: no picture until {} ms", made.display(), player.time());
        assert_eq!(w, 160);
        // libVLC may read the first subtitle a moment after the first picture.
        wait("subtitles in the picture", 4, || frame(&frames, Duration::from_millis(100)).0.iter().any(|p| p[0] > 150).then_some(()));
        player.stop();
        frames.lock().unwrap().take();
    }
    // The next one with the same name doesn't replace it, and nothing else is left.
    crate::convert::convert(&vlc, &job("mp3", &dir), &Default::default(), &mut |_| {}).unwrap();
    let again = crate::convert::convert(&vlc, &work, &Default::default(), &mut |_| {}).unwrap();
    assert_eq!(again.output, dir.join("made (2).mp4"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_remuxes() {
    let (vlc, dir) = (load(&[]), odd_folder("remux"));
    let done = crate::convert::convert(&vlc, &job("keep-mp4", &dir), &Default::default(), &mut |_| {}).unwrap();
    decodes(&done.output);
    let (_, tracks) = kinds(&vlc, &done.output);
    assert_eq!(tracks.iter().map(|t| t.0).collect::<Vec<_>>(), ["audio", "audio", "text", "video"]);
    assert_eq!((tracks[0].1.as_str(), done.note), ("mp4a", None));
    // Matroska output has no subtitles, which is said.
    let done = crate::convert::convert(&vlc, &job("keep-mkv", &dir), &Default::default(), &mut |_| {}).unwrap();
    assert!(done.note.unwrap().contains("subtitles"));
    // A track the format can't hold fails the job rather than going missing.
    let mut work = job("keep-mp4", &dir);
    work.profile.container = crate::convert::profiles::Container::Webm;
    let failed = crate::convert::convert(&vlc, &work, &Default::default(), &mut |_| {});
    assert!(matches!(failed, Err(crate::convert::Failure::Error(_))), "{failed:?}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_records_until_a_seek_and_the_end() {
    // Only what plays is recorded, so the sound goes to a file, not nowhere.
    let sound = format!("--audiofile-file={}", work().join("record.wav").display());
    let player = load(&["--no-videotoolbox", "--aout=afile", &sound, "--audiofile-wav"][usize::from(!cfg!(target_os = "macos"))..]);
    player.set_gtk_surface(Frames::default());
    let source = media("record-sound.mp4", &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-f", "lavfi", "-i", "sine=440", "-t", "30", "-c:v", "mpeg4", "-g", "12", "-q:v", "3", "-c:a", "aac"]);
    let dir = odd_folder("record");
    let files = || std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();
    play(&player, &source);
    // A seek finishes the file first, and still goes where it was asked to.
    let recording = player.record_start(&dir).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(!recording.over(Duration::ZERO));
    player.set_time(26_000);
    assert!(recording.over(Duration::from_secs(5)));
    wait("the seek", 5, || (player.time() >= 25_000).then_some(()));
    let made = files();
    assert_eq!(made.len(), 1, "{made:?}");
    decodes(&made[0]);
    let (length, tracks) = kinds(&player, &made[0]);
    assert!((1500..=4500).contains(&length) && tracks.len() == 2, "{length} ms, {tracks:?}");
    // Again, to the end of the video.
    let recording = player.record_start(&dir).unwrap();
    assert!(recording.over(Duration::from_secs(15)));
    let made = files();
    assert_eq!(made.len(), 2, "{made:?}");
    made.iter().for_each(|file| decodes(file));
    player.stop();
    assert!(player.record_start(&dir).is_err());
}

/// Not just from the first line that comes up while recording, whether
/// subtitles are on already or turned on meanwhile.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_records_from_the_start_with_subtitles() {
    let (player, _frames) = video_player();
    let source = media("record-lines.mp4", &["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24", "-t", "30", "-c:v", "mpeg4", "-g", "12", "-q:v", "3"]);
    let lines = work().join("record-lines.srt");
    std::fs::write(&lines, "1\n00:00:05,000 --> 00:00:06,000\nONE\n\n2\n00:00:15,000 --> 00:00:16,000\nTWO\n").unwrap();
    let dir = odd_folder("record-lines");
    player.open(&source.to_string_lossy(), &[], true, &[format!(":sub-file={}", lines.display())]).unwrap();
    wait("the subtitles", 10, || (player.time() > 0 && player.subtitle_track() >= 0).then_some(()));
    let track = player.subtitle_track();
    for (n, from) in [1_000, 11_000].into_iter().enumerate() {
        player.set_time(from);
        wait("the seek", 5, || (player.time() >= from + 200).then_some(()));
        if n == 1 {
            player.set_subtitle_track(-1);
        }
        let recording = player.record_start(&dir).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        player.set_subtitle_track(track);
        wait("the line", 10, || (player.time() >= from + 5_000).then_some(()));
        player.record_stop();
        assert!(recording.over(Duration::from_secs(5)));
        let mut made: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        made.sort();
        assert_eq!(made.len(), n + 1, "{made:?}");
        let (length, tracks) = kinds(&player, &made[n]);
        assert!((3_500..=6_000).contains(&length) && tracks.len() == 2, "{length} ms, {tracks:?}");
        decodes(&made[n]);
    }
}

/// What's changed under Advanced is for watching: a job makes the same file.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_jobs_ignore_the_advanced_settings() {
    let load = |options: &str| {
        let dir = work().join("advanced-job");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("advanced.json"), format!(r#"{{"options":{options}}}"#)).unwrap();
        crate::advanced::load_engine(&dir, None, &["--no-audio".to_string()], &[], &Default::default(), &[]).unwrap()
    };
    let vlc = load(r#"{"start-time":4.0,"stop-time":5.0,"start-paused":true,"rate":3.0,"input-repeat":2,"video-filter":"invert","sout-x264-keyint":1}"#);
    vlc.set_gtk_surface(Frames::default());
    // They do hold for what's watched, or this shows nothing.
    vlc.open(many_tracks().to_str().unwrap(), &[], true, &[]).unwrap();
    wait("a paused start", 5, || (vlc.state() == State::Paused).then_some(()));
    vlc.stop();
    let dir = odd_folder("advanced");
    let done = crate::convert::convert(&vlc, &job("h264-mp4", &dir), &Default::default(), &mut |_| {});
    // Nothing is left of them for the other tests.
    drop(load("{}"));
    let (length, _) = kinds(&vlc, &done.unwrap().output);
    assert!((5000..=6500).contains(&length), "{length} ms");
}

/// libVLC shows a paused picture again every 80 ms, which had Linux drawing
/// the whole window each time.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_a_paused_picture_is_handed_over_once() {
    let (vlc, frames) = video_player();
    play(&vlc, &pattern());
    vlc.set_pause(true);
    wait("the pause", 5, || (vlc.state() == State::Paused).then_some(()));
    std::thread::sleep(Duration::from_millis(300));
    frames.lock().unwrap().take();
    std::thread::sleep(Duration::from_millis(500));
    assert!(frames.lock().unwrap().is_none(), "the same picture again");
    // What does change it still shows, paused or not.
    vlc.next_frame();
    wait("the next frame", 5, || frames.lock().unwrap().take());
    vlc.set_pause(false);
    wait("playing again", 5, || frames.lock().unwrap().take());
}

#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_raw_snapshots_have_the_pixels_of_a_png() {
    let (vlc, _frames) = video_player();
    play(&vlc, &pattern());
    vlc.set_pause(true);
    wait("the pause", 5, || (vlc.state() == State::Paused).then_some(()));
    std::thread::sleep(Duration::from_millis(300));
    let dir = work().join("raw-snapshot");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    vlc.snapshot(&dir, 0).unwrap();
    vlc.snapshot_raw(&dir);
    let file = |ext: &str| std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == ext)).unwrap();
    let png = image::open(file("png")).unwrap().to_rgb8();
    let raw = std::fs::read(file("ppm")).unwrap();
    assert_eq!((png.width(), png.height()), (320, 180));
    assert!(raw.starts_with(b"P6\n320 180\n255\n"));
    assert!(raw.ends_with(png.as_raw()), "the colours differ");
}

/// The number of the picture shown, which the film below has in its pixels.
fn picture_number(frames: &Frames) -> i64 {
    let shown = frames.lock().unwrap();
    shown.as_ref().map_or(0, |f| (0..10).filter(|bit| f.pixels[(8 * f.stride + (bit * 16 + 8) * 4) as usize] > 128).map(|bit| 1 << bit).sum())
}

/// Moving subtitles or sound earlier used to stop the picture for as long,
/// and moving them back left the clock ahead of it and slowed each seek.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_delays_leave_the_picture_and_the_clock_alone() {
    let film = media("numbered.mp4", &[
        "-f", "lavfi", "-i", "color=black:size=160x120:rate=25", "-t", "40", "-vf",
        "format=gray,geq=lum='if(mod(floor(N/pow(2,floor(X/16))),2),235,16)',format=yuv420p", "-c:v", "mpeg4", "-q:v", "2", "-g", "25",
    ]);
    let (vlc, frames) = video_player();
    play(&vlc, &film);
    // The longest a picture stood still, in ms, and how far the clock is from it.
    let watch = |secs: u64| {
        let (end, mut still, mut last) = (Instant::now() + Duration::from_secs(secs), 0, (picture_number(&frames), Instant::now()));
        let mut off = 0;
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
            let now = picture_number(&frames);
            still = still.max(last.1.elapsed().as_millis());
            if now != last.0 {
                last = (now, Instant::now());
            }
            off = vlc.time() - now * 40;
        }
        (still, off)
    };
    let fine = |what: &str, (still, off): (u128, i64)| assert!(still < 700 && off.abs() < 500, "{what}: the picture stood still for {still} ms, and the clock is {off} ms ahead");
    watch(1);
    vlc.set_subtitle_delay(-2500);
    fine("subtitles earlier", watch(4));
    vlc.set_subtitle_delay(0);
    fine("subtitles back", watch(1));
    vlc.set_time(25_000);
    fine("a seek after that", watch(2));
    vlc.set_audio_delay(-2000);
    fine("sound earlier", watch(4));
    assert!(vlc.subtitle_files().is_empty(), "what it does for that isn't listed");
}

/// A link that stops working part-way ends the film: libVLC must neither
/// hang on it nor ask for it over and over.
#[test]
#[ignore = "needs libVLC and FFmpeg; see the module docs"]
fn vlc_it_a_web_film_whose_link_expires_ends() {
    // libVLC reads these two in ways of its own.
    for name in ["noise.mkv", "noise.mp4"] {
        // Too much to be fetched ahead before the link expires.
        let film = media(name, &["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24,noise=alls=80:allf=t", "-t", "60", "-c:v", "mpeg4", "-b:v", "10M"]);
        let (expired, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let (over, count) = (expired.clone(), asked.clone());
        let refuse = move || {
            over.load(Ordering::Acquire).then(|| {
                count.fetch_add(1, Ordering::AcqRel);
                "403 Forbidden"
            })
        };
        let url = crate::container::source::tests::serve_unless(std::fs::read(film).unwrap(), true, usize::MAX, refuse).replace("video.mp4", name);
        let vlc = load(&["--no-audio", "--vout=dummy"]);
        play(&vlc, Path::new(&url));
        assert!(!crate::webcache::lost(&url));
        expired.store(true, Ordering::Release);
        vlc.set_time(48_000);
        // By itself, or as ReVLC has it end.
        let (mut stuck, mut ended) = (crate::refused::Stuck::default(), false);
        wait("the film to end", 15, || {
            if !ended && stuck.now(&vlc, &url) {
                Engine::give_up(&vlc);
                ended = true;
            }
            (vlc.state() == State::Ended).then_some(())
        });
        assert!(crate::webcache::lost(&url), "{name} ended as if it were over");
        let asked = asked.load(Ordering::Acquire);
        assert!(asked < 10, "{asked} requests for {name}");
    }
}
