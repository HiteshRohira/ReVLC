//! The subtitle files next to a video. libVLC finds and loads them by itself,
//! but doesn't say which track came from which file, so there's no picking
//! one of them (its "sub-file" option should do that, and instead drops the
//! file unless it's the first it found). A video with a remembered one is
//! opened without libVLC looking, and gets the same files added here.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// libVLC's sub-autodetect-path, in the video's folder.
const FOLDERS: &[&str] = &["Subtitles", "subtitles", "Subs", "subs"];

/// A folder on a network that's gone can take minutes to say so.
const PATIENCE: Duration = Duration::from_secs(2);

/// Whether libVLC looks for them and how loosely it matches names: the
/// settings, unless the options a video is opened with say otherwise.
pub fn detection<'a>((mut on, mut fuzzy): (bool, i64), options: impl Iterator<Item = &'a String>) -> (bool, i64) {
    for option in options {
        match option.as_str() {
            ":sub-autodetect-file" => on = true,
            ":no-sub-autodetect-file" => on = false,
            o => {
                if let Some(level) = o.strip_prefix(":sub-autodetect-fuzzy=").and_then(|n| n.parse().ok()) {
                    fuzzy = level;
                }
            }
        }
    }
    (on, fuzzy)
}

/// Whether libVLC's subtitle autodetection loads `subtitle` with `video` by
/// itself, by its rules: `fuzzy` 1 takes any subtitle file in the video's
/// folder, 2 one whose name contains the video's, 3 one that starts with it,
/// 4 only the same name. Names are compared ignoring case and punctuation,
/// without extensions.
pub fn autodetects(video: &Path, subtitle: &Path, fuzzy: i64) -> bool {
    level(video, subtitle).is_some_and(|level| fuzzy > 0 && level >= fuzzy)
}

/// How well `subtitle` matches, on that scale; `None` if libVLC never takes it.
fn level(video: &Path, subtitle: &Path) -> Option<i64> {
    // libVLC 3's SLAVE_SPU_EXTENSIONS: the files it looks for (not .mks).
    const AUTODETECTED: &[&str] = &[
        "aqt", "ass", "cdg", "dks", "idx", "jss", "mpl2", "mpsub", "pjs", "psb", "rt", "sami", "sbv", "scc", "smi", "srt",
        "ssa", "stl", "sub", "tt", "ttml", "usf", "vtt", "webvtt",
    ];
    let ext = subtitle.extension()?.to_string_lossy().to_lowercase();
    let (folder, parent) = (video.parent()?, subtitle.parent()?);
    let same_folder = parent == folder;
    let hidden = subtitle.file_name()?.to_string_lossy().starts_with('.');
    if hidden || !AUTODETECTED.contains(&ext.as_str()) || !(same_folder || FOLDERS.iter().any(|f| parent == folder.join(f))) {
        return None;
    }
    let name = |p: &Path| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        stem.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
    };
    let (video, subtitle) = (name(video), name(subtitle));
    if video.is_empty() {
        None
    } else if subtitle == video {
        Some(4)
    } else if subtitle.starts_with(&video) {
        Some(3)
    } else if subtitle.contains(&video) {
        Some(2)
    } else {
        same_folder.then_some(1)
    }
}

/// Whether two paths name the same file, as far as their text tells.
pub fn same(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(any(windows, target_os = "macos")) && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
}

/// The files libVLC would load with `video`, best match first, then by name;
/// `None` if the folder doesn't answer in time.
pub fn files(video: &Path, fuzzy: i64) -> Option<Vec<PathBuf>> {
    let (tx, rx) = mpsc::channel();
    let video = video.to_path_buf();
    let look = move || {
        let _ = tx.send(list(&video, fuzzy));
    };
    std::thread::Builder::new().name("subtitle files".into()).spawn(look).ok()?;
    rx.recv_timeout(PATIENCE).ok()
}

fn list(video: &Path, fuzzy: i64) -> Vec<PathBuf> {
    let Some(folder) = video.parent() else { return Vec::new() };
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for dir in std::iter::once(folder.to_path_buf()).chain(FOLDERS.iter().map(|f| folder.join(f))) {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        // "Subs" and "subs" are one folder on most Macs and PCs.
        let real = dir.canonicalize().unwrap_or(dir);
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        let files = entries.flatten().map(|e| e.path()).filter(|p| autodetects(video, p, fuzzy) && p.is_file());
        found.extend(files.map(|p| (level(video, &p), p)));
    }
    // VobSub's .sub holds the pictures for the .idx beside it.
    let index: Vec<_> = found.iter().filter(|(_, p)| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("idx"))).map(|(_, p)| p.with_extension("")).collect();
    found.retain(|(_, p)| !(p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sub")) && index.contains(&p.with_extension(""))));
    found.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.cmp(y)));
    found.into_iter().map(|(_, p)| p).collect()
}
