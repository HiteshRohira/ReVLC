//! Loading libVLC's plugins before the first video needs them.
//!
//! libVLC loads a plugin the first time it tries it, and opening a file tries
//! 60 to 110 of them, one after another, while the user waits. That's slowest
//! right after an install or update, when the system checks each new file as
//! it's first loaded. So on the first launch with new plugin files, the ones
//! that common files need are loaded in the background, until something is
//! opened. Launches after that load them as they're needed, which is quick.

use super::*;

/// Lets the window and Home come up first.
const DELAY: Duration = Duration::from_secs(1);

/// In the settings folder: the plugin files this was last done for.
const LOADED: &str = "plugins-loaded.json";

/// What opening common files tries, the ones nearly all need first. Ones that
/// aren't there (they differ per system) are skipped.
const PLUGINS: &[&str] = &[
    // Reading files.
    "libbluray", "dvdnav", "vdr", "filesystem", "prefetch", "cache_read", "inflate", "skiptags", "hds", "adf", "decomp",
    "playlist", "lua", "archive", "record", "taglib", "mp4", "mkv",
    // Decoding, for all of them.
    "avcodec", "videotoolbox", "dxva2", "d3d11va", "dav1d", "aom", "vpx", "png", "jpeg", "cdg", "spdif", "speex", "audiotoolboxmidi", "aes3",
    "araw", "vorbis", "mpg123", "opus", "g711", "flac", "faad", "theora", "lpcm", "rawvideo", "cvdsub", "svcdsub", "spudec",
    // Sound and picture.
    "auhal", "directsound", "mmdevice", "float_mixer", "integer_mixer", "scaletempo", "samplerate", "simple_channel_mixer",
    "trivial_channel_mixer", "tospdif", "dolby_surround_decoder", "ugly_resampler", "audio_format", "vout_macosx", "glconv_cvpx",
    "direct3d11", "direct3d11_filters", "freetype", "cvpx", "swscale", "yuvp", "scale", "i420_nv12",
    // Kinds of file.
    "avi", "asf", "es", "ts", "ps", "ogg", "wav", "flacsys", "packetizer_vc1", "packetizer_h264", "packetizer_flac",
    "packetizer_dirac", "packetizer_mpeg4video", "packetizer_hevc", "packetizer_mpeg4audio", "packetizer_mpegvideo", "packetizer_mlp",
    "packetizer_av1", "packetizer_a52", "packetizer_dts", "packetizer_mpegaudio", "subtitle", "subsdec", "libass", "nuv", "mpc", "tta",
    "caf", "sid", "sap", "diracsys", "live555", "dmxmus", "smf", "adaptive", "xml", "ttml", "webvtt", "voc", "image", "au", "pva",
    "directory_demux", "nsv", "rawvid", "mod", "gme", "xa", "aiff", "h26x", "ty", "mpgv", "mjpeg", "demux_cdg", "nsc", "rawdv",
];

/// What libVLC tries to open the empty file of `vlc_delay.rs`.
const FOR_DELAYS: &[&str] = &["demux_cdg", "demux_stl", "vobsub", "subtitle", "ts"];

impl Instance {
    /// Loads the plugins that taking back a delay needs, on a thread of its
    /// own. libVLC would on the one that reads what's playing, whose clock
    /// stands still meanwhile: for a second if the system checks them first.
    pub(super) fn load_for_delays(&self) {
        let Some(dir) = self.plugins.clone() else { return };
        let _ = std::thread::Builder::new().name("vlc-plugins".into()).spawn(move || load_plugins(&dir, FOR_DELAYS, || false));
    }

    /// Loads the plugins that common files need, on a thread of its own, if
    /// their files are new since the last launch. Only loads the files: libVLC
    /// still picks and starts them itself.
    pub fn warm_up(self: &Arc<Self>, settings: &Path) {
        let Some(dir) = self.plugins.clone() else { return };
        let Some(files) = files_id(&dir) else { return };
        let loaded = settings.join(LOADED);
        if std::fs::read(&loaded).is_ok_and(|b| serde_json::from_slice::<String>(&b).is_ok_and(|id| id == files)) {
            return;
        }
        // Before loading any, so it's done on one launch only: carrying on in
        // the next ones would have their first video wait for a plugin's check.
        if let Err(e) = crate::store::write_json(&loaded, &files, false) {
            return eprintln!("revlc: {e}");
        }
        // libVLC may be loading the same plugin meanwhile, which is safe:
        // the system loads each once, and has either wait for the other.
        let vlc = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("vlc-plugins".into()).spawn(move || {
            std::thread::sleep(DELAY);
            let span = crate::perf::Span::start("vlc_warm_up");
            let count = load_plugins(&dir, PLUGINS, || vlc.upgrade().is_none_or(|v| v.opened.load(Ordering::Relaxed)));
            span.end_with(serde_json::json!({ "plugins": count }));
        });
    }
}

/// Changes when an install or update replaces the plugin files, even with ones
/// that look the same: the system checks those again too. `None` without
/// libVLC's plugin cache, as it then loads every plugin at launch anyway.
fn files_id(dir: &Path) -> Option<String> {
    let cache = std::fs::metadata(dir.join("plugins.dat")).ok()?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::MetadataExt;
        format!("{} {} {}", cache.ino(), cache.ctime(), cache.ctime_nsec())
    };
    #[cfg(not(unix))]
    let file = format!("{:?} {:?}", cache.created().ok(), cache.modified().ok());
    Some(format!("{} {} {file}", env!("CARGO_PKG_VERSION"), dir.display()))
}

/// Every plugin file in `dir`, by name. Windows has them in folders by kind.
fn plugin_files(dir: &Path, found: &mut std::collections::HashMap<String, PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            plugin_files(&path, found);
        } else if path.extension().is_some_and(|e| e == std::env::consts::DLL_EXTENSION)
            && let Some(name) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("lib")?.strip_suffix("_plugin"))
        {
            found.insert(name.to_string(), path);
        }
    }
}

/// Loads these plugins and keeps them loaded, until `stop` says so: the system
/// loads one at a time, so a file being opened would wait for the rest too.
/// Returns how many it tried.
fn load_plugins(dir: &Path, names: &[&str], stop: impl Fn() -> bool) -> usize {
    let mut files = std::collections::HashMap::new();
    plugin_files(dir, &mut files);
    names.iter().filter_map(|name| files.get(*name)).take_while(|_| !stop()).inspect(|path| load_plugin(path)).count()
}

#[cfg(not(windows))]
fn load_plugin(path: &Path) {
    // SAFETY: libVLC's own plugins, which it loads the same way.
    let _ = unsafe { Library::new(path) }.map(std::mem::forget);
}

#[cfg(windows)]
fn load_plugin(path: &Path) {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
    // SAFETY: libVLC's own plugins, which it loads with the same flags.
    let _ = unsafe { Library::load_with_flags(path, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) }.map(std::mem::forget);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_loading_plugins_once_a_file_is_opened() {
        let dir = std::env::temp_dir().join(format!("revlc-warm-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("demux")).unwrap();
        for name in ["mp4", "mkv"] {
            std::fs::write(dir.join("demux").join(format!("lib{name}_plugin.{}", std::env::consts::DLL_EXTENSION)), "").unwrap();
        }
        let asked = std::cell::Cell::new(0);
        // Neither is a real plugin, which is fine; "absent" is skipped.
        let stop = || asked.replace(asked.get() + 1) == 1;
        assert_eq!(load_plugins(&dir, &["mp4", "absent", "mkv", "mp4"], stop), 1);
        assert_eq!(load_plugins(&dir, &["mp4", "absent", "mkv"], || false), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaced_plugin_files_count_as_new() {
        let dir = std::env::temp_dir().join(format!("revlc-warm-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(files_id(&dir), None, "no plugin cache");
        let cache = dir.join("plugins.dat");
        std::fs::write(&cache, "x").unwrap();
        let before = files_id(&dir).unwrap();
        assert_eq!(files_id(&dir).unwrap(), before);
        // An update puts a new file in its place.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(dir.join("new"), "x").unwrap();
        std::fs::rename(dir.join("new"), &cache).unwrap();
        assert_ne!(files_id(&dir).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
