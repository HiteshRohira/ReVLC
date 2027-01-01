//! User settings. Defaults match VLC 3's (from its vlcrc), except the
//! preferred subtitle language, which follows the system languages.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::visualisation::Visualisation;

/// What the mouse wheel does over the video (VLC's "Mouse wheel vertical axis
/// control", and the horizontal one).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wheel {
    #[default]
    Volume,
    Seek,
    /// Up jumps back, and right too (VLC's "Position control reversed").
    SeekReversed,
    /// VLC's "Ignore".
    None,
}

/// The mouse button held to draw a gesture (VLC's "Trigger button").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GestureButton {
    #[default]
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    // General
    /// VLC "play-and-stop": stop after each item instead of playing the next.
    pub stop_after_each: bool,
    pub pause_when_minimized: bool,
    /// A video opened while a window is already playing one starts in a new
    /// window (Open, drag and drop, Finder or Explorer), instead of replacing
    /// it. Off by default.
    pub open_in_new_window: bool,
    pub seekbar_chapters: bool,
    /// Show a frame from the video above the seek bar while hovering or dragging.
    pub seekbar_preview: bool,
    pub wheel: Wheel,
    /// The same for scrolling sideways, on a trackpad or a tilting wheel.
    pub wheel_horizontal: Wheel,
    /// Hold a mouse button over the video and draw a gesture, as with VLC's
    /// "Mouse gestures control interface". Off by default.
    pub gestures: bool,
    pub gesture_button: GestureButton,
    /// Download and install new versions in the background.
    pub auto_update: bool,
    /// Send anonymous usage and playback-quality statistics.
    pub analytics: bool,

    // Video
    pub video: bool,
    pub start_fullscreen: bool,
    pub always_on_top: bool,
    /// -1 automatic, 0 off, 1 on.
    pub deinterlace: i64,
    pub deinterlace_mode: String,
    /// Empty means VLC's default: the Desktop on macOS, Pictures on Windows.
    pub snapshot_path: String,
    pub snapshot_prefix: String,
    pub snapshot_format: String,
    pub snapshot_sequential: bool,
    /// Where recordings go. Empty means Movies on macOS, Videos elsewhere.
    pub record_path: String,

    // Audio
    pub audio: bool,
    /// Empty means the system default output.
    pub audio_device: String,
    pub audio_language: String,
    pub time_stretch: bool,
    pub replay_gain: String,
    pub spdif: bool,
    /// Drawn while something without video plays.
    pub visualisation: Visualisation,

    // Subtitles & OSD
    /// `None` means "use the system languages".
    pub subtitle_language: Option<String>,
    pub sub_autodetect: bool,
    pub sub_autodetect_fuzzy: i64,
    /// Automatically align external subtitle timing to speech in local videos.
    pub sub_auto_sync: bool,
    pub sub_encoding: String,
    pub font: String,
    /// VLC's relative size: 0 auto, 20 smaller, 18 small, 16 normal, 12 large, 6 larger.
    pub font_size: i64,
    pub font_color: i64,
    pub font_opacity: i64,
    pub bold: bool,
    /// 0 none, 2 thin, 4 normal, 6 thick.
    pub outline_thickness: i64,
    pub outline_color: i64,
    pub background_opacity: i64,
    pub background_color: i64,
    pub shadow_opacity: i64,
    pub sub_margin: i64,
    pub show_title: bool,
    pub title_timeout: i64,
    pub title_position: i64,

    // Input & codecs
    pub hardware_decoding: bool,
    pub file_caching: i64,
    pub network_caching: i64,
    /// Keep what's been downloaded of video files played from the web, so
    /// seeking in them is quick (see `webcache`).
    pub web_cache: bool,
    pub skip_loop_filter: i64,

    /// Action id → key binding, only for bindings the user changed.
    pub shortcuts: BTreeMap<String, String>,
}

/// What snapshots' file names start with, unless another is chosen.
pub const SNAPSHOT_PREFIX: &str = "revlc-";

/// VLC's own, the default up to 0.2.17. Saving any setting wrote it down, so
/// a file with it says nothing about what the user wants.
const OLD_SNAPSHOT_PREFIX: &str = "vlcsnap-";

impl Default for Settings {
    fn default() -> Self {
        Self {
            stop_after_each: false,
            pause_when_minimized: false,
            open_in_new_window: false,
            seekbar_chapters: true,
            seekbar_preview: true,
            wheel: Wheel::Volume,
            wheel_horizontal: Wheel::Seek,
            gestures: false,
            gesture_button: GestureButton::Left,
            auto_update: true,
            analytics: true,

            video: true,
            start_fullscreen: false,
            always_on_top: false,
            deinterlace: -1,
            deinterlace_mode: "auto".into(),
            snapshot_path: String::new(),
            snapshot_prefix: SNAPSHOT_PREFIX.into(),
            snapshot_format: "png".into(),
            snapshot_sequential: false,
            record_path: String::new(),

            audio: true,
            audio_device: String::new(),
            audio_language: String::new(),
            time_stretch: true,
            replay_gain: "none".into(),
            spdif: false,
            visualisation: Visualisation::Off,

            subtitle_language: None,
            sub_autodetect: true,
            sub_autodetect_fuzzy: 3,
            sub_auto_sync: true,
            sub_encoding: String::new(),
            font: if cfg!(target_os = "macos") { "Helvetica Neue" } else { "Arial" }.into(),
            font_size: 0,
            font_color: 0xFFFFFF,
            font_opacity: 255,
            bold: false,
            outline_thickness: 4,
            outline_color: 0,
            background_opacity: 0,
            background_color: 0,
            shadow_opacity: 128,
            sub_margin: 0,
            show_title: false,
            title_timeout: 5000,
            // Top, so it doesn't cover subtitles.
            title_position: 4,

            hardware_decoding: true,
            file_caching: 1000,
            network_caching: 1000,
            web_cache: true,
            skip_loop_filter: 0,

            shortcuts: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// The saved settings, and what happened to the file if it couldn't be
    /// read. Then the settings are the defaults, except that analytics is
    /// off: whether the user had turned it off can't be known. They're saved
    /// at once, so the next launch doesn't turn it back on.
    pub fn load(data_dir: &Path) -> (Self, Option<crate::store::Damaged>) {
        let path = file(data_dir);
        let mut damaged = match crate::store::read_json::<serde_json::Value>(&path) {
            Ok(None) => return (Self::default(), None),
            Ok(Some(json @ serde_json::Value::Object(_))) => {
                let mut settings = Self::from_json(json);
                if settings.snapshot_prefix == OLD_SNAPSHOT_PREFIX {
                    settings.snapshot_prefix = SNAPSHOT_PREFIX.into();
                }
                return (settings, None);
            }
            // JSON, but not a settings object.
            Ok(Some(_)) => crate::store::set_aside(&path),
            Err(damaged) => damaged,
        };
        let settings = Self { analytics: false, ..Self::default() };
        if let Err(e) = settings.save(data_dir) {
            eprintln!("revlc: {e}");
            // With no file at all, the next launch would start as a fresh
            // install, analytics on. The damaged one keeps it off.
            if let Some(aside) = damaged.aside.take()
                && std::fs::rename(&aside, &path).is_err()
            {
                damaged.aside = Some(aside);
            }
        }
        (settings, Some(damaged))
    }

    /// A field that can't be read takes its default on its own, so one bad
    /// value (a hand edit, a type a later version changed) doesn't reset the
    /// rest, the analytics opt-out above all.
    fn from_json(json: serde_json::Value) -> Self {
        if let Ok(s) = serde_json::from_value(json.clone()) {
            return s;
        }
        let serde_json::Value::Object(fields) = json else { return Self::default() };
        let mut merged = serde_json::to_value(Self::default()).expect("settings serialize");
        for (key, value) in fields {
            let mut candidate = merged.clone();
            candidate[&key] = value;
            if serde_json::from_value::<Self>(candidate.clone()).is_ok() {
                merged = candidate;
            }
        }
        serde_json::from_value(merged).unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        crate::store::write_json(&file(data_dir), self, true)
    }

    /// Where user snapshots go.
    pub fn snapshot_dir(&self, desktop: Option<PathBuf>) -> Option<PathBuf> {
        if self.snapshot_path.is_empty() { desktop } else { Some(PathBuf::from(&self.snapshot_path)) }
    }
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_snapshot_name_is_replaced_and_a_chosen_one_kept() {
        let dir = std::env::temp_dir().join(format!("revlc-settings-prefix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (saved, loaded) in [("vlcsnap-", "revlc-"), ("holiday-", "holiday-"), ("", "")] {
            std::fs::write(file(&dir), serde_json::json!({ "snapshotPrefix": saved }).to_string()).unwrap();
            assert_eq!(Settings::load(&dir).0.snapshot_prefix, loaded);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_fields_take_vlc_defaults() {
        let s: Settings = serde_json::from_str(r#"{"fontSize": 12}"#).unwrap();
        assert_eq!(s.font_size, 12);
        assert_eq!(s.network_caching, 1000);
        assert_eq!(s.wheel, Wheel::Volume);
        let s: Settings = serde_json::from_str(r#"{"wheel": "seek"}"#).unwrap();
        assert_eq!(s.wheel, Wheel::Seek);
        // Added later: a file without them gets VLC's defaults.
        assert_eq!((s.wheel_horizontal, s.gestures, s.gesture_button), (Wheel::Seek, false, GestureButton::Left));
        assert!(s.sub_auto_sync);
        let s: Settings = serde_json::from_str(r#"{"wheelHorizontal": "seekreversed", "gestureButton": "right", "subAutoSync": false}"#).unwrap();
        assert_eq!((s.wheel_horizontal, s.gesture_button, s.sub_auto_sync), (Wheel::SeekReversed, GestureButton::Right, false));
    }
}
