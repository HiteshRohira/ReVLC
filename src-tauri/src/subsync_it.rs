//! Subtitles synced to what libVLC decodes, for each way a video is played:
//! from a disk, from the web as it loads, and as an HLS stream. Run like the
//! tests in vlc_it.rs.

use super::tests::{synthesize_audio_pcm, synthetic_dialogue};
use super::*;
use crate::test_media::{media, work};
use crate::vlc::Vlc;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

const LENGTH: i64 = 200_000;
/// How much later than the speech the subtitles are.
const LATE: i64 = 7_400;

fn player() -> MakePlayer {
    static VLC: OnceLock<Arc<dyn crate::engine::Engine>> = OnceLock::new();
    let vlc = VLC.get_or_init(|| {
        let args = ["--no-video-title-show", "--avcodec-hw=none"].map(String::from);
        Arc::new(Vlc::load(None, &args, &[], &[]).unwrap_or_else(|e| panic!("libVLC didn't load ({}): {}", e.stage, e.message)))
    });
    Arc::new(|| vlc.new_player(&crate::settings::Settings::default()).map_err(|e| e.message))
}

fn subtitles() -> PathBuf {
    let time = |ms: i64| format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let cues = synthetic_dialogue(2025, LENGTH);
    let text: String = cues.iter().enumerate().map(|(i, c)| format!("{}\n{} --> {}\nLine {i}\n\n", i + 1, time(c.start_ms + LATE), time(c.end_ms + LATE))).collect();
    let path = work().join("sync-late.srt");
    std::fs::write(&path, text).unwrap();
    path
}

/// A film with those subtitles inside, with its sound as `sound` says.
fn film(name: &str, sound: &[&str]) -> PathBuf {
    let pcm = work().join("sync-speech.pcm");
    if !pcm.exists() {
        let samples = synthesize_audio_pcm(&synthetic_dialogue(2025, LENGTH), LENGTH, 0.005);
        std::fs::write(&pcm, samples.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    }
    let subtitles = subtitles();
    let mut args = vec!["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24:duration=200", "-f", "s16le", "-ar", "8000", "-ac", "1", "-i", pcm.to_str().unwrap()];
    args.extend(["-i", subtitles.to_str().unwrap(), "-map", "0:v", "-map", "1:a", "-c:v", "mpeg4", "-q:v", "5"]);
    args.extend(sound);
    media(name, &args)
}

fn sync(uri: &str, subtitle: SubtitleSource, at: i64) -> Result<SyncEstimate, SyncError> {
    let playing = Playing { uri: uri.into(), options: Vec::new(), track: 0, now: Arc::new(move || (LENGTH, at)) };
    // One of its own: the tests run at once.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let scratch = work().join(format!("sync-scratch-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let req = SyncRequest { playing, subtitle, encoding_hint: String::new(), scratch: scratch.clone(), patience: Duration::from_secs(20) };
    let found = synchronize(&req, player(), &CancelToken::new());
    assert_eq!(std::fs::read_dir(&scratch).map_or(0, |d| d.count()), 0, "temporary files are left");
    let _ = std::fs::remove_dir(scratch);
    found
}

fn check(what: &str, found: Result<SyncEstimate, SyncError>) {
    let found = found.unwrap_or_else(|e| panic!("{what}: {e:?}"));
    eprintln!("{what}: {found:?}");
    assert!((found.offset_ms + LATE).abs() <= 80, "{what}: {found:?}");
}

#[test]
#[ignore = "needs libVLC and FFmpeg"]
fn subsync_it_syncs_files_of_every_kind() {
    let file = || SubtitleSource::External(subtitles());
    for (name, sound) in [
        ("sync.mkv", &["-c:a", "aac", "-ar", "48000", "-ac", "2"][..]),
        ("sync-44.mp4", &["-c:a", "aac", "-ar", "44100"]),
        ("sync-51.mkv", &["-c:a", "ac3", "-ar", "48000", "-ac", "6"]),
        ("sync-fragments.mp4", &["-c:a", "aac", "-ar", "48000", "-movflags", "frag_keyframe+empty_moov"]),
        ("sync.ts", &["-c:a", "aac", "-ar", "48000"]),
        ("sync.avi", &["-c:a", "mp3", "-ar", "44100"]),
        // Silence that's only zeros.
        ("sync-silent.mkv", &["-af", "volume=0:enable='between(t,2,5)'", "-c:a", "pcm_s16le", "-ar", "48000"]),
    ] {
        check(name, sync(film(name, sound).to_str().unwrap(), file(), 0));
    }
}

#[test]
#[ignore = "needs libVLC and FFmpeg"]
fn subsync_it_reads_subtitles_inside_the_video() {
    for (name, kind) in [("sync-srt.mkv", "srt"), ("sync-ass.mkv", "ass"), ("sync-text.mp4", "mov_text")] {
        let film = film(name, &["-map", "2:s", "-c:s", kind, "-c:a", "aac", "-ar", "48000"]);
        check(name, sync(film.to_str().unwrap(), SubtitleSource::Embedded { stream_index: 0 }, 0));
    }
}

#[test]
#[ignore = "needs libVLC and FFmpeg"]
fn subsync_it_syncs_a_web_video_from_the_cache() {
    for (name, sound) in [("sync.mkv", &["-c:a", "aac", "-ar", "48000", "-ac", "2"][..]), ("sync-44.mp4", &["-c:a", "aac", "-ar", "44100"]), ("sync.ts", &["-c:a", "aac", "-ar", "48000"]), ("sync.avi", &["-c:a", "mp3", "-ar", "44100"])] {
        let data = std::fs::read(film(name, sound)).unwrap();
        let url = crate::container::source::tests::serve(data, true).replace("video.mp4", name);
        let local = crate::webcache::wrap(&url).unwrap();
        // Plays it: one connection that reads on.
        let (host, path) = local.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let playing = std::net::TcpStream::connect(host).unwrap();
        write!(&playing, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-\r\n\r\n").unwrap();
        let reading = std::thread::spawn(move || std::io::copy(&mut &playing, &mut std::io::sink()));
        check(name, sync(&url, SubtitleSource::External(subtitles()), 20_000));
        let _ = reading.join();
    }
}

/// Serves the files of a folder.
fn serve_folder(folder: PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let n = stream.read(&mut request).unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..n]).into_owned();
            let name = text.split(' ').nth(1).unwrap_or_default().trim_start_matches('/');
            let body = std::fs::read(folder.join(name)).unwrap_or_default();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://{address}")
}

#[test]
#[ignore = "needs libVLC and FFmpeg"]
fn subsync_it_syncs_an_hls_stream() {
    let film = film("sync.mkv", &["-c:a", "aac", "-ar", "48000", "-ac", "2"]);
    for kind in ["mpegts", "fmp4"] {
        let folder = work().join(format!("sync-hls-{kind}"));
        std::fs::create_dir_all(&folder).unwrap();
        let ffmpeg = std::env::var("REVLC_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
        let made = std::process::Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i", film.to_str().unwrap(), "-map", "0:v", "-map", "0:a", "-c", "copy", "-tag:v", "mp4v", "-f", "hls", "-hls_time", "6", "-hls_playlist_type", "vod", "-hls_segment_type", kind])
            .arg("small.m3u8")
            .current_dir(&folder)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::write(folder.join("film.m3u8"), "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=\"1,2\"\nbig.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100000\nsmall.m3u8\n").unwrap();
        let url = format!("{}/film.m3u8", serve_folder(folder));
        check(kind, sync(&url, SubtitleSource::External(subtitles()), 60_000));
    }
}

#[test]
#[ignore = "needs libVLC and FFmpeg"]
fn subsync_it_syncs_what_a_torrent_has_so_far() {
    let film = std::fs::read(film("sync.mkv", &["-c:a", "aac", "-ar", "48000", "-ac", "2"])).unwrap();
    let (core, _mock, _ui, dir) = crate::tests::test_core("sync-torrent");
    std::fs::create_dir_all(dir.join("made")).unwrap();
    std::fs::write(dir.join("made/film.mkv"), &film).unwrap();
    let source = dir.join("film.torrent");
    tauri::async_runtime::block_on(async {
        let options = librqbit::CreateTorrentOptions { name: Some("Film"), piece_length: Some(65_536), ..Default::default() };
        let made = librqbit::create_torrent(&dir.join("made"), options, &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
        std::fs::write(&source, made.as_bytes().unwrap()).unwrap();
    });
    let torrents = core.extensions.torrents().unwrap();
    let add = || {
        let info = torrents.add(source.to_string_lossy().into_owned(), dir.join("downloads").to_string_lossy().into_owned(), false, torrents.owner("t.lua"));
        tauri::async_runtime::block_on(info).unwrap().files[0].clone()
    };
    let path = add().path;
    torrents.stopped("t.lua");
    // All but a stretch in the middle, which reads as zeros.
    let there: Vec<u8> = film.iter().enumerate().map(|(i, b)| if (film.len() * 7 / 10..film.len() * 9 / 10).contains(&i) { 0 } else { *b }).collect();
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, there).unwrap();
    let url = add().stream_url.unwrap();
    // It's looked through first.
    let end = Instant::now() + Duration::from_secs(20);
    let kept = loop {
        let parts = crate::extensions::torrent::kept(&url, LENGTH).map(|k| k.parts).unwrap_or_default();
        if !parts.is_empty() || Instant::now() > end {
            break parts;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(kept.len() == 2 && (130_000..145_000).contains(&kept[0].1), "{kept:?}");
    check("torrent", sync(&url, SubtitleSource::External(subtitles()), 20_000));
    let _ = std::fs::remove_dir_all(&dir);
}
