//! The subtitle files next to a video. libVLC finds and loads them by itself,
//! but doesn't say which track came from which file, and drops the one its
//! "sub-file" option names unless that's the first it found. So to show one
//! that isn't its first choice, they're added here instead of by libVLC.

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
/// folder, 2 one whose name ends with the video's, 3 one with more after it,
/// 4 only the same name. Names are compared ignoring case and punctuation,
/// without extensions.
pub fn autodetects(video: &Path, subtitle: &Path, fuzzy: i64) -> bool {
    level(video, subtitle).is_some_and(|level| fuzzy > 0 && level >= fuzzy)
}

/// How well `subtitle` matches, on that scale, which is also the order libVLC
/// loads them in; `None` if it never takes it.
fn level(video: &Path, subtitle: &Path) -> Option<i64> {
    // libVLC 3's SLAVE_SPU_EXTENSIONS: the files it looks for (not .mks).
    const AUTODETECTED: &[&str] = &[
        "aqt", "ass", "cdg", "dks", "idx", "jss", "mpl2", "mpsub", "pjs", "psb", "rt", "sami", "sbv", "scc", "smi", "srt",
        "ssa", "stl", "sub", "tt", "ttml", "usf", "vtt", "webvtt",
    ];
    let ext = subtitle.extension()?.to_string_lossy().to_lowercase();
    let (folder, parent) = (video.parent()?, subtitle.parent()?);
    let same_folder = same(parent, folder);
    let hidden = subtitle.file_name()?.to_string_lossy().starts_with('.');
    if hidden || !AUTODETECTED.contains(&ext.as_str()) || !(same_folder || FOLDERS.iter().any(|f| same(parent, &folder.join(f)))) {
        return None;
    }
    let name = |p: &Path| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        stem.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
    };
    let (video, subtitle) = (name(video), name(subtitle));
    let at = if video.is_empty() { return None } else { subtitle.find(&video) };
    let level = match at.map(|at| &subtitle[at + video.len()..]) {
        Some("") if subtitle == video => 4,
        Some("") => 2,
        Some(_) => 3,
        None => 1,
    };
    // Karaoke graphics only go with their own song.
    let taken = if ext == "cdg" { level == 4 } else { level > 1 || same_folder };
    taken.then_some(level)
}

/// Whether two paths name the same file, as far as their text tells.
pub fn same(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(any(windows, target_os = "macos")) && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
}

/// The files libVLC could load with `video` and how well each matches, best
/// first; `None` if its folder can't be read, or doesn't answer in time.
/// Not with a lock held.
pub fn files(video: &Path) -> Option<Vec<(i64, PathBuf)>> {
    let (tx, rx) = mpsc::channel();
    let video = video.to_path_buf();
    let look = move || {
        let _ = tx.send(list(&video));
    };
    std::thread::Builder::new().name("subtitle files".into()).spawn(look).ok()?;
    rx.recv_timeout(PATIENCE).ok()?
}

fn list(video: &Path) -> Option<Vec<(i64, PathBuf)>> {
    let folder = video.parent()?;
    let mut entries = vec![std::fs::read_dir(folder).ok()?];
    // "Subs" and "subs" are one folder on most Macs and PCs.
    let mut seen = Vec::new();
    for dir in FOLDERS.iter().map(|f| folder.join(f)) {
        let real = dir.canonicalize().ok().filter(|real| !seen.contains(real));
        if let Some((real, list)) = real.and_then(|real| Some((real, std::fs::read_dir(&dir).ok()?))) {
            seen.push(real);
            entries.push(list);
        }
    }
    // The listing says which are files, but for links: asking about each
    // takes a round trip on a network drive.
    let is_file = |e: &std::fs::DirEntry, p: &Path| e.file_type().is_ok_and(|t| t.is_file()) || p.is_file();
    let paths = entries.into_iter().flatten().flatten().map(|e| (e.path(), e));
    let mut found: Vec<_> = paths.filter_map(|(p, e)| Some((level(video, &p)?, p, e))).filter(|(_, p, e)| is_file(e, p)).map(|(l, p, _)| (l, p)).collect();
    // VobSub's .sub holds the pictures for the .idx beside it.
    let with = |p: &Path, ext: &str| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
    let index: Vec<_> = found.iter().filter(|(_, p)| with(p, "idx")).map(|(_, p)| p.with_extension("")).collect();
    found.retain(|(_, p)| !(with(p, "sub") && index.iter().any(|i| same(i, &p.with_extension("")))));
    found.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.cmp(y)));
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_libvlc_would_in_its_order() {
        let dir = std::env::temp_dir().join(format!("revlc-beside-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Subs")).unwrap();
        for name in ["Film.v2.en.srt", "Film.en.srt", "Film.srt", "Film.dvd.IDX", "Film.DVD.sub", "Subs/Film.fr.srt", "Subs/Other.srt", "Other.srt", ".Film.srt", "Film.txt"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let found = files(&dir.join("Film.mkv")).unwrap();
        let names: Vec<_> = found.iter().map(|(level, p)| format!("{level} {}", p.file_name().unwrap().to_string_lossy())).collect();
        // Elsewhere case tells two files apart, and libVLC takes both for a pair.
        let ignores_case = cfg!(any(windows, target_os = "macos"));
        assert_eq!(names.iter().any(|n| n.contains("DVD.sub")), !ignores_case);
        let rest: Vec<_> = names.iter().filter(|n| !n.contains("DVD")).map(String::as_str).collect();
        assert_eq!(rest, ["4 Film.srt", "3 Film.dvd.IDX", "3 Film.en.srt", "3 Film.v2.en.srt", "3 Film.fr.srt", "1 Other.srt"]);
        let shouted = PathBuf::from(dir.to_string_lossy().to_uppercase()).join("Film.en.srt");
        assert_eq!(autodetects(&dir.join("Film.mkv"), &shouted, 3), ignores_case);
        assert_eq!(files(&dir.join("gone").join("Film.mkv")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
