//! Library metadata: titles, years and season/episode numbers worked out
//! from file and folder names, local poster files, and a cache of what
//! libVLC reads from the files themselves (tags, embedded artwork, duration).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::engine::MediaMeta;

/// What a file's name and folders say about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NameInfo {
    /// The movie title, or the episode title when there is one.
    pub title: String,
    pub year: Option<u32>,
    pub show: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

/// Release-name words that end a title ("Movie.2019.1080p.BluRay.x264").
const JUNK: &[&str] = &[
    "480p", "576p", "720p", "1080p", "1080i", "2160p", "4320p", "4k", "8k", "uhd", "bluray", "blu-ray", "brrip", "bdrip", "webrip",
    "web-dl", "webdl", "hdtv", "hdrip", "dvdrip", "remux", "x264", "x265", "h264", "h265", "hevc", "av1", "vp9", "10bit", "hdr10",
    "proper", "repack", "aac", "ac3", "dts", "ddp5", "atmos", "xvid", "amzn", "subbed", "dubbed",
];

/// Splits a name into words: dots and underscores count as spaces when
/// the name has no real spaces ("The.Matrix.1999" → "The Matrix 1999"), and
/// dots also around an episode's number or a release-name word in one that
/// has ("Dark S01E02.Lies.1080p").
fn words(name: &str) -> String {
    let dotted = |word: &str| word.split('.').any(|part| !part.is_empty() && (cut_junk(part).is_empty() || find_episode(part).is_some()));
    let spaced = |word: &str| if dotted(word) { word.replace('.', " ") } else { word.to_string() };
    let name: String = if name.contains(' ') { name.replace('_', " ").split(' ').map(spaced).collect::<Vec<_>>().join(" ") } else { name.replace(['.', '_'], " ") };
    // Drop [bracketed] tags such as release groups or hashes.
    let mut out = String::new();
    let mut depth = 0;
    for c in name.chars() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Trims separators and stray brackets from the ends of a title.
fn tidy(s: &str) -> String {
    s.trim_matches(|c: char| c.is_whitespace() || "-–—_.,:(".contains(c)).to_string()
}

/// Cuts `s` at the first release-name word.
fn cut_junk(s: &str) -> &str {
    let lower = s.to_ascii_lowercase();
    let mut pos = 0;
    for word in lower.split(' ') {
        let w = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        if JUNK.contains(&w) {
            return &s[..pos];
        }
        pos += word.len() + 1;
    }
    s
}

fn number(s: &str) -> Option<u32> {
    s.parse().ok()
}

/// Finds "S01E02", "s1e2", "S01 E02" or "1x02". Returns (start, end, season, episode).
fn find_episode(s: &str) -> Option<(usize, usize, u32, u32)> {
    let b = s.as_bytes();
    let digits = |from: usize, max: usize| {
        let n = b[from..].iter().take(max).take_while(|c| c.is_ascii_digit()).count();
        (n > 0).then(|| (number(&s[from..from + n]).unwrap_or(0), from + n))
    };
    for i in 0..b.len() {
        let boundary = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        if !boundary {
            continue;
        }
        if b[i].eq_ignore_ascii_case(&b's') {
            if let Some((season, mut j)) = digits(i + 1, 2) {
                if j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                if j < b.len()
                    && b[j].eq_ignore_ascii_case(&b'e')
                    && let Some((episode, end)) = digits(j + 1, 3)
                {
                    return Some((i, end, season, episode));
                }
            }
        } else if let Some((season, j)) = digits(i, 2)
            && j < b.len()
            && (b[j] == b'x' || b[j] == b'X')
            && let Some((episode, end)) = digits(j + 1, 3)
            && (end == b.len() || !b[end].is_ascii_alphanumeric())
        {
            return Some((i, end, season, episode));
        }
    }
    None
}

/// Finds a year (1900–2099) after the start of the title, optionally in
/// parentheses. Returns (start, year).
fn find_year(s: &str) -> Option<(usize, u32)> {
    let b = s.as_bytes();
    let mut found = None;
    for i in 1..b.len().saturating_sub(3) {
        let boundary_before = !b[i - 1].is_ascii_alphanumeric();
        let end = i + 4;
        let boundary_after = end == b.len() || !b[end].is_ascii_alphanumeric();
        if boundary_before && boundary_after && b[i..end].iter().all(u8::is_ascii_digit) {
            let year = number(&s[i..end])?;
            if (1900..2100).contains(&year) {
                // The last year wins: "2001 A Space Odyssey 1968".
                found = Some((i, year));
            }
        }
    }
    found
}

/// "Season 2", "Series 02", "S02" → 2.
fn season_folder(name: &str) -> Option<u32> {
    let lower = name.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("season")
        .or_else(|| lower.strip_prefix("series"))
        .or_else(|| lower.strip_prefix('s'))?;
    number(rest.trim_start_matches([' ', '.', '_', '-']))
}

/// "E05", "Episode 5", "Ep 5", or a leading "05 - " / "05. " → 5, plus what follows it.
fn find_episode_only(s: &str) -> Option<(u32, String)> {
    let lower = s.to_ascii_lowercase();
    for prefix in ["episode ", "ep ", "ep", "e"] {
        for (i, _) in lower.match_indices(prefix) {
            if i > 0 && lower.as_bytes()[i - 1].is_ascii_alphanumeric() {
                continue;
            }
            let rest = &s[i + prefix.len()..];
            let n = rest.bytes().take(3).take_while(u8::is_ascii_digit).count();
            if n > 0 && rest.as_bytes().get(n).is_none_or(|c| !c.is_ascii_alphanumeric()) {
                return Some((number(&rest[..n])?, tidy(&rest[n..])));
            }
        }
    }
    let n = s.bytes().take(3).take_while(u8::is_ascii_digit).count();
    let rest = &s[n..];
    if n > 0 && (rest.starts_with(" - ") || rest.starts_with(". ") || rest.starts_with(' ') || rest.is_empty()) {
        return Some((number(&s[..n])?, tidy(rest)));
    }
    None
}

/// A show or movie folder name without its year: "Dark (2017)" → "Dark".
fn folder_title(name: &str) -> String {
    let w = words(name);
    let w = cut_junk(&w);
    match find_year(w) {
        Some((i, _)) => tidy(&w[..i]),
        None => tidy(w),
    }
}

/// Works out a title, year and episode numbers from `path`'s name and folders.
pub fn parse_path(path: &Path) -> NameInfo {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = words(&stem);
    let parent = path.parent();
    let parent_name = parent.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
    let folder_season = parent_name.as_deref().and_then(season_folder);
    // "Show/Season 1/…" names the show in the grandparent folder.
    let folder_show = match folder_season {
        Some(_) => parent.and_then(Path::parent).and_then(|p| p.file_name()),
        None => None,
    }
    .map(|n| folder_title(&n.to_string_lossy()))
    .filter(|s| !s.is_empty());

    if let Some((start, end, season, episode)) = find_episode(&name) {
        // "Suits (2011) - S01E09": the year belongs to the show, not its name.
        let show = folder_title(&name[..start]);
        let show = if show.is_empty() { folder_show } else { Some(show) };
        let title = tidy(cut_junk(&name[end..]));
        return NameInfo { title, year: None, show, season: Some(season), episode: Some(episode) };
    }
    if let Some(season) = folder_season {
        let (episode, title) = match find_episode_only(&name) {
            Some((e, t)) => (Some(e), tidy(cut_junk(&t))),
            None => (None, tidy(cut_junk(&name))),
        };
        return NameInfo { title, year: None, show: folder_show, season: Some(season), episode };
    }
    let cut = cut_junk(&name);
    let (title, year) = match find_year(cut) {
        Some((i, year)) => (tidy(&cut[..i]), Some(year)),
        None => (tidy(cut), None),
    };
    // "Tears of Steel (2012)/Tears of Steel.mkv": the folder has the year.
    let year = year.or_else(|| {
        let folder = words(parent_name.as_deref()?);
        let (_, y) = find_year(&folder)?;
        (folder_title(&folder).eq_ignore_ascii_case(&title)).then_some(y)
    });
    // A name that is all release words ("h264_4k") keeps them, spaced like any other.
    let title = if title.is_empty() { tidy(&name) } else { title };
    NameInfo { title: if title.is_empty() { stem } else { title }, year, ..Default::default() }
}

/// Whether a title tag is just a release name ("Suits (2011) - S01E10") rather
/// than an episode or movie title.
pub fn is_release_name(title: &str) -> bool {
    find_episode(&words(title)).is_some()
}

/// A short title for a local file until it reports its own: "Show - S01E02 - Title",
/// "Movie (1999)", or the file name.
pub fn display_title(path: &Path) -> String {
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let info = parse_path(path);
    match (info.show, info.season, info.episode) {
        (Some(show), Some(s), Some(e)) if info.title.is_empty() => format!("{show} - S{s:02}E{e:02}"),
        (Some(show), Some(s), Some(e)) => format!("{show} - S{s:02}E{e:02} - {}", info.title),
        _ if info.title.is_empty() => file,
        _ => match info.year {
            Some(y) => format!("{} ({y})", info.title),
            // Unchanged names keep their extension, as before.
            None if path.file_stem().is_some_and(|s| s.to_string_lossy() == info.title) => file,
            None => info.title,
        },
    }
}

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png"];

/// Image files per folder, read once per library scan and indexed by lowercased stem,
/// along with cached artwork modification times to avoid repeated `stat()` syscalls.
#[derive(Clone, Default)]
pub struct Images {
    dirs: HashMap<PathBuf, HashMap<String, PathBuf>>,
    mtimes: HashMap<PathBuf, u64>,
}

impl Images {
    fn dir_map(&mut self, dir: &Path) -> &HashMap<String, PathBuf> {
        self.dirs.entry(dir.to_path_buf()).or_insert_with(|| {
            let mut map = HashMap::new();
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let fname = entry.file_name();
                    let Some(name_str) = fname.to_str() else { continue };
                    let Some((stem, ext)) = name_str.rsplit_once('.') else { continue };
                    if IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(ext)) && !stem.is_empty() {
                        map.entry(stem.to_lowercase()).or_insert_with(|| dir.join(&fname));
                    }
                }
            }
            map
        })
    }

    /// Cached modification time for an artwork source file, statting at most once per scan.
    pub fn art_mtime(&mut self, src: &Path) -> u64 {
        if let Some(&mt) = self.mtimes.get(src) {
            return mt;
        }
        let mt = modified(src);
        self.mtimes.insert(src.to_path_buf(), mt);
        mt
    }

    /// The first image named `<name>.<jpg|jpeg|png>` in `dir`, any case.
    /// Callers pass lowercased candidate stems.
    fn find_lower(&mut self, dir: &Path, names: &[&str]) -> Option<PathBuf> {
        let images = self.dir_map(dir);
        if images.is_empty() {
            return None;
        }
        names.iter().find_map(|&name| images.get(name).cloned())
    }

    /// A poster for one video: "<name>-poster.jpg" or "<name>.jpg" next to it.
    pub fn file_poster(&mut self, path: &Path) -> Option<PathBuf> {
        let dir = path.parent()?;
        let stem = path.file_stem()?;
        let images = self.dir_map(dir);
        if images.is_empty() {
            return None;
        }
        let stem_lower = stem.to_string_lossy().to_lowercase();
        let mut with_poster = String::with_capacity(stem_lower.len() + 7);
        with_poster.push_str(&stem_lower);
        with_poster.push_str("-poster");
        images.get(&with_poster).or_else(|| images.get(&stem_lower)).cloned()
    }

    /// A poster for a folder (a movie's folder, or a show), Kodi/Plex style.
    pub fn folder_poster(&mut self, dir: &Path) -> Option<PathBuf> {
        self.find_lower(dir, &["poster", "folder", "cover", "show", "movie"])
    }

    /// The poster for the show or folder `path` belongs to. Episodes in a
    /// season folder use the season's poster, then the show's.
    pub fn group_poster(&mut self, path: &Path) -> Option<PathBuf> {
        let dir = path.parent()?;
        match dir.file_name().and_then(|n| season_folder(&n.to_string_lossy())) {
            Some(season) => {
                let show = dir.parent()?;
                let padded = format!("season{season:02}-poster");
                let plain = format!("season{season}-poster");
                self.find_lower(show, &[padded.as_str(), plain.as_str()])
                    .or_else(|| self.folder_poster(dir))
                    .or_else(|| self.folder_poster(show))
            }
            None => self.folder_poster(dir),
        }
    }
}

impl Images {
    /// An album's cover: "cover.jpg", "folder.jpg" and the like next to its songs.
    pub fn album_cover(&mut self, path: &Path) -> Option<PathBuf> {
        self.find_lower(path.parent()?, &["cover", "folder", "front", "album", "albumart"])
    }
}

/// A song's track number and title from its file name: "03 - Song",
/// "03. Song", "1-03 Song" (disc 1) or just "Song".
pub fn parse_track_name(stem: &str) -> (Option<u32>, String) {
    let name = stem.trim();
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    // A disc number first: "1-03 Song".
    let (start, digits) = match name.as_bytes().get(digits) {
        Some(b'-') if digits == 1 && name.as_bytes().get(2).is_some_and(u8::is_ascii_digit) => {
            (2, name[2..].bytes().take_while(u8::is_ascii_digit).count())
        }
        _ => (0, digits),
    };
    let rest = &name[start + digits..];
    // "03 Song" counts with two digits; "7 Rings" and "24K Magic" are titles.
    let separated = rest.starts_with(" - ") || rest.starts_with(['.', '-', '_']) || (digits == 2 && rest.starts_with(' '));
    if digits == 0 || digits > 3 || !separated {
        return (None, name.to_string());
    }
    let title = tidy(rest);
    if title.is_empty() {
        return (None, name.to_string());
    }
    (number(&name[start..start + digits]), title)
}

pub fn modified(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| modified_in(&m))
}

pub fn modified_in(metadata: &std::fs::Metadata) -> u64 {
    metadata.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// Whether the file may have been replaced since `then` (seconds since 1970).
/// One put in another's place can keep its old modification time, so when it
/// was put there counts too.
pub fn replaced_since(path: &Path, then: u64) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    let put_there = std::os::unix::fs::MetadataExt::ctime(&metadata).max(0) as u64;
    #[cfg(not(unix))]
    let put_there =
        metadata.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    modified_in(&metadata).max(put_there) >= then
}

/// Where the resized copy of an artwork file is cached (named after the
/// source and its modification time, so edits make a new copy).
pub fn art_cache_path(thumbs: &Path, src: &Path) -> PathBuf {
    art_cache_path_with_mtime(thumbs, src, modified(src))
}

/// Same as [`art_cache_path`], reusing a known modification time.
pub fn art_cache_path_with_mtime(thumbs: &Path, src: &Path, mtime: u64) -> PathBuf {
    let mut h = DefaultHasher::new();
    src.hash(&mut h);
    mtime.hash(&mut h);
    thumbs.join(format!("art-{:016x}.jpg", h.finish()))
}

/// Per-refresh memoized artwork cache lookup: indexes `thumbs_dir` once and
/// stats each unique source artwork path at most once across the whole library.
pub struct ArtCache {
    thumbs: PathBuf,
    existing: std::collections::HashSet<std::ffi::OsString>,
    resolved: HashMap<PathBuf, (PathBuf, bool)>,
}

impl ArtCache {
    pub fn new(thumbs: PathBuf) -> Self {
        let mut existing = std::collections::HashSet::new();
        if let Ok(entries) = std::fs::read_dir(&thumbs) {
            for e in entries.flatten() {
                existing.insert(e.file_name());
            }
        }
        Self { thumbs, existing, resolved: HashMap::new() }
    }

    /// Returns `(cached_path, exists_on_disk)` for artwork source `src`, reusing
    /// `images`'s per-scan mtime cache so repeated refreshes avoid redundant `stat()` syscalls.
    pub fn resolve_with_images(&mut self, src: &Path, images: &mut Images) -> &(PathBuf, bool) {
        if !self.resolved.contains_key(src) {
            let out = art_cache_path_with_mtime(&self.thumbs, src, images.art_mtime(src));
            let exists = out.file_name().is_some_and(|name| self.existing.contains(name));
            self.resolved.insert(src.to_path_buf(), (out, exists));
        }
        &self.resolved[src]
    }
}

/// Result of checking [`MetaCache`] with a known file modification time.
pub enum CacheLookup<'a> {
    Hit(&'a MediaMeta),
    Stale,
    Miss,
}

/// Saves a copy of `src` at most `width` pixels wide as a JPEG.
pub fn resize_art(src: &Path, out: &Path, width: u32) -> Result<(), String> {
    let img = image::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let img = if img.width() > width { img.thumbnail(width, u32::MAX) } else { img };
    img.to_rgb8().save_with_format(out, image::ImageFormat::Jpeg).map_err(|e| e.to_string())
}

#[derive(Clone, Serialize, Deserialize)]
struct Cached {
    modified: u64,
    meta: MediaMeta,
}

/// What libVLC read from each library file, keyed by path and invalidated
/// when the file changes.
pub struct MetaCache {
    file: PathBuf,
    map: HashMap<String, Cached>,
    dirty: bool,
}

impl MetaCache {
    pub fn load(cache_dir: &Path) -> Self {
        let file = cache_dir.join("meta.json");
        let map = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { file, map, dirty: false }
    }

    /// Cached metadata, or `None` if the file is new or has changed.
    pub fn get(&self, path: &str) -> Option<&MediaMeta> {
        self.map.get(path).filter(|c| c.modified == modified(Path::new(path))).map(|c| &c.meta)
    }

    /// Looks up `path` with the modification time the scan read, which saves
    /// reading it again. When they differ, the file may have changed and been
    /// read again since the scan, so only then is the file's time checked.
    pub fn lookup_with_mtime(&self, path: &str, mtime: u64) -> CacheLookup<'_> {
        match self.map.get(path) {
            Some(c) if c.modified == mtime || c.modified == modified(Path::new(path)) => CacheLookup::Hit(&c.meta),
            Some(_) => CacheLookup::Stale,
            None => CacheLookup::Miss,
        }
    }

    /// Whether `path` was read before with a different `mtime`.
    pub fn is_stale_with_mtime(&self, path: &str, mtime: u64) -> bool {
        self.map.get(path).is_some_and(|c| c.modified != mtime)
    }

    pub fn insert(&mut self, path: &str, meta: MediaMeta) {
        self.map.insert(path.to_string(), Cached { modified: modified(Path::new(path)), meta });
        self.dirty = true;
    }

    /// Forgets files not in `keep`, returning them.
    pub fn retain(&mut self, keep: &std::collections::HashSet<&str>) -> Vec<String> {
        let gone: Vec<String> = self.map.keys().filter(|path| !keep.contains(path.as_str())).cloned().collect();
        for path in &gone {
            self.map.remove(path);
        }
        self.dirty |= !gone.is_empty();
        gone
    }

    /// Returns all cached embedded artwork paths currently referenced by entries.
    pub fn referenced_artwork(&self) -> std::collections::HashSet<PathBuf> {
        self.map.values().filter_map(|c| c.meta.artwork.as_ref().map(PathBuf::from)).collect()
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        // Stays dirty on failure, so the next save tries again.
        match crate::store::write_json(&self.file, &self.map, false) {
            Ok(()) => self.dirty = false,
            Err(e) => eprintln!("revlc: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(path: &str) -> NameInfo {
        parse_path(Path::new(path))
    }

    #[test]
    fn movies() {
        let m = parse("/m/The.Matrix.1999.1080p.BluRay.x264-GROUP.mkv");
        assert_eq!((m.title.as_str(), m.year), ("The Matrix", Some(1999)));
        let m = parse("/m/Tears of Steel (2012)/Tears of Steel.mkv");
        assert_eq!((m.title.as_str(), m.year), ("Tears of Steel", Some(2012)));
        let m = parse("/m/2001 A Space Odyssey (1968).mkv");
        assert_eq!((m.title.as_str(), m.year), ("2001 A Space Odyssey", Some(1968)));
        let m = parse("/m/Open movies/Big Buck Bunny.mp4");
        assert_eq!((m.title.as_str(), m.year, m.show), ("Big Buck Bunny", None, None));
        let m = parse("/m/[Group] Some_Film_720p.mp4");
        assert_eq!(m.title, "Some Film");
        // All release words: spaced like other names, not left as the raw file name.
        assert_eq!(parse("/m/h264_4k_copy1.mp4").title, "h264 4k copy1");
        assert_eq!(parse("/m/Test Jellyfin 8K AV1 10bit 100M.mp4").title, "Test Jellyfin");
    }

    #[test]
    fn episodes_from_file_names() {
        let e = parse("/tv/Dark.S01E02.Lies.1080p.WEB.mkv");
        assert_eq!(e, NameInfo { title: "Lies".into(), year: None, show: Some("Dark".into()), season: Some(1), episode: Some(2) });
        for (file, title) in [("Dark S01E02.1080p.WEB.mkv", ""), ("Dark - S01E02.All.Lies.1080p.WEB.mkv", "All Lies"), ("Dark - S01E02 - eps1.0_lies.mkv", "eps1.0 lies")] {
            let e = parse(&format!("/tv/{file}"));
            assert_eq!((e.show.as_deref(), e.season, e.episode, e.title.as_str()), (Some("Dark"), Some(1), Some(2), title), "{file}");
        }
        let e = parse("/tv/The Office - 2x05 - Halloween.avi");
        assert_eq!((e.show.as_deref(), e.season, e.episode, e.title.as_str()), (Some("The Office"), Some(2), Some(5), "Halloween"));
        let e = parse("/tv/Suits/Season 01/Suits (2011) - S01E09 - Undefeated (1080p BluRay x265 ImE).mkv");
        assert_eq!((e.show.as_deref(), e.season, e.episode, e.title.as_str()), (Some("Suits"), Some(1), Some(9), "Undefeated"));
        let e = parse("/tv/Dark (2017)/Season 1/S01E03.mkv");
        assert_eq!((e.show.as_deref(), e.season, e.episode, e.title.as_str()), (Some("Dark"), Some(1), Some(3), ""));
    }

    #[test]
    fn episodes_from_folders() {
        let e = parse("/tv/Planet Earth/Season 02/03 - Jungles.mkv");
        assert_eq!((e.show.as_deref(), e.season, e.episode, e.title.as_str()), (Some("Planet Earth"), Some(2), Some(3), "Jungles"));
        let e = parse("/tv/Show/Series 1/Episode 4.mkv");
        assert_eq!((e.season, e.episode), (Some(1), Some(4)));
    }

    #[test]
    fn release_names() {
        assert!(is_release_name("Suits (2011) - S01E10"));
        assert!(!is_release_name("Shelf Life"));
    }

    #[test]
    fn display_titles() {
        let t = |p: &str| display_title(Path::new(p));
        assert_eq!(t("/s/Suits (2011) - S01E10 - Shelf Life (1080p BluRay x265 ImE).mkv"), "Suits - S01E10 - Shelf Life");
        assert_eq!(t("/m/The.Matrix.1999.1080p.BluRay.x264.mkv"), "The Matrix (1999)");
        assert_eq!(t("/m/Big Buck Bunny.mp4"), "Big Buck Bunny.mp4");
    }

    #[test]
    fn track_names() {
        assert_eq!(parse_track_name("03 - Teardrop"), (Some(3), "Teardrop".into()));
        assert_eq!(parse_track_name("03. Teardrop"), (Some(3), "Teardrop".into()));
        assert_eq!(parse_track_name("03 Teardrop"), (Some(3), "Teardrop".into()));
        assert_eq!(parse_track_name("1-03 Teardrop"), (Some(3), "Teardrop".into()));
        assert_eq!(parse_track_name("112_Angel"), (Some(112), "Angel".into()));
        // Numbers that belong to the title.
        assert_eq!(parse_track_name("7 Rings"), (None, "7 Rings".into()));
        assert_eq!(parse_track_name("24K Magic"), (None, "24K Magic".into()));
        assert_eq!(parse_track_name("1979"), (None, "1979".into()));
        assert_eq!(parse_track_name("Teardrop"), (None, "Teardrop".into()));
        assert_eq!(parse_track_name("05"), (None, "05".into()));
    }

    #[test]
    fn season_folders() {
        assert_eq!(season_folder("Season 01"), Some(1));
        assert_eq!(season_folder("S2"), Some(2));
        assert_eq!(season_folder("Specials"), None);
        assert_eq!(season_folder("Sintel"), None);
    }
}
