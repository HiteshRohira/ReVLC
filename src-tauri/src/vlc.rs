//! Thin wrapper around libVLC 3, loaded at runtime.
//!
//! Everything libVLC-specific lives here so the rest of the app can move to
//! libVLC 4 later without changes.

use std::ffi::{CStr, CString, c_char, c_float, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use libloading::Library;

#[cfg(any(target_os = "linux", test))]
use crate::engine::PresentedFrame;
use crate::engine::{
    BrowseEntry, Chapter, Engine, EngineEvent, EqualizerInfo, EventKind, Found, Hold, LoadError, MediaInfo, MediaMeta,
    Navigate, Recording, State, Stats, StreamInfo, SubitemExpansion, Title, Track, TrackInfo, Tracks,
};
use crate::effects::{AUDIO_FILTERS, Effects, Logo, Marquee, StereoMode, VIDEO_FILTERS};
use crate::network::strip_credentials;
use crate::picture::Source;
use crate::settings::Settings;
use crate::visualisation::Visualisation;

#[path = "vlc_options.rs"]
pub mod options;

#[path = "vlc_log.rs"]
mod log;

#[path = "vlc_delay.rs"]
mod delay;

#[path = "vlc_warm.rs"]
mod warm;

type Inst = c_void;
type Player = c_void;
type Media = c_void;
type MediaList = c_void;
type EventManager = c_void;
type EventCallback = unsafe extern "C" fn(*const c_void, *mut c_void);
type LockCb = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> *mut c_void;
type UnlockCb = unsafe extern "C" fn(*mut c_void, *mut c_void, *const *mut c_void);
type DisplayCb = unsafe extern "C" fn(*mut c_void, *mut c_void);
type FormatCb = unsafe extern "C" fn(*mut *mut c_void, *mut c_char, *mut c_uint, *mut c_uint, *mut c_uint, *mut c_uint) -> c_uint;
/// Copies made with an older set of VLC's files lack what records.
const NO_RECORDER: &str = "Recording isn't available: a part of ReVLC is missing. Install ReVLC again to get it.";

type LogCb = unsafe extern "C" fn(*mut c_void, c_int, *const c_void, *const c_char, *mut c_void);
type CleanupCb = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
struct ChapterDescription {
    time_offset: i64,
    duration: i64,
    name: *mut c_char,
}

#[repr(C)]
struct TitleDescription {
    duration: i64,
    name: *mut c_char,
    flags: c_uint,
}

#[repr(C)]
struct AudioDevice {
    next: *mut AudioDevice,
    device: *mut c_char,
    description: *mut c_char,
}

/// libvlc_media_track_t.
#[repr(C)]
struct MediaTrack {
    codec: u32,
    original_fourcc: u32,
    id: c_int,
    kind: c_int,
    profile: c_int,
    level: c_int,
    /// Points at a libvlc_video_track_t for video tracks.
    details: *mut c_void,
    bitrate: c_uint,
    language: *mut c_char,
    description: *mut c_char,
}

/// The start of libvlc_video_track_t.
#[repr(C)]
struct VideoTrack {
    height: c_uint,
    width: c_uint,
    sar_num: c_uint,
    sar_den: c_uint,
    frame_rate_num: c_uint,
    frame_rate_den: c_uint,
    /// libvlc_video_orient_t; 4 and up are a quarter turn, width and height swapped.
    orientation: c_int,
}

#[repr(C)]
struct TrackDescription {
    id: c_int,
    name: *mut c_char,
    next: *mut TrackDescription,
}

/// libvlc_media_slave_t: a file played along with another.
#[repr(C)]
struct MediaSlave {
    uri: *mut c_char,
    /// libvlc_media_slave_type_t: 0 for subtitles.
    kind: c_int,
    priority: c_uint,
}

/// libvlc_media_stats_t.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)]
struct MediaStats {
    read_bytes: c_int,
    input_bitrate: c_float,
    demux_read_bytes: c_int,
    demux_bitrate: c_float,
    demux_corrupted: c_int,
    demux_discontinuity: c_int,
    decoded_video: c_int,
    decoded_audio: c_int,
    displayed_pictures: c_int,
    lost_pictures: c_int,
    played_abuffers: c_int,
    lost_abuffers: c_int,
    sent_packets: c_int,
    sent_bytes: c_int,
    send_bitrate: c_float,
}

/// libvlc_audio_track_t.
#[repr(C)]
struct AudioTrack {
    channels: c_uint,
    rate: c_uint,
}

/// libvlc_subtitle_track_t.
#[repr(C)]
struct SubtitleTrack {
    encoding: *mut c_char,
}

type Equalizer = c_void;
type Discoverer = c_void;

/// libvlc_media_discoverer_description_t.
#[repr(C)]
struct DiscovererDescription {
    name: *mut c_char,
    longname: *mut c_char,
    category: c_int,
}

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case, dead_code)]
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }

        impl Api {
            unsafe fn load(lib: &'static Library) -> Result<Self, libloading::Error> {
                unsafe {
                    Ok(Self { $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)* })
                }
            }
        }
    };
}

api! {
    libvlc_new: fn(c_int, *const *const c_char) -> *mut Inst;
    libvlc_errmsg: fn() -> *const c_char;
    libvlc_get_version: fn() -> *const c_char;
    libvlc_set_user_agent: fn(*mut Inst, *const c_char, *const c_char);
    libvlc_set_app_id: fn(*mut Inst, *const c_char, *const c_char, *const c_char);
    libvlc_free: fn(*mut c_void);
    libvlc_log_set: fn(*mut Inst, LogCb, *mut c_void);
    libvlc_log_get_context: fn(*const c_void, *mut *const c_char, *mut *const c_char, *mut c_uint);
    libvlc_log_get_object: fn(*const c_void, *mut *const c_char, *mut *const c_char, *mut usize);
    libvlc_media_new_path: fn(*mut Inst, *const c_char) -> *mut Media;
    libvlc_media_new_location: fn(*mut Inst, *const c_char) -> *mut Media;
    libvlc_media_release: fn(*mut Media);
    libvlc_media_add_option_flag: fn(*mut Media, *const c_char, c_uint);
    libvlc_media_subitems: fn(*mut Media) -> *mut MediaList;
    libvlc_media_slaves_get: fn(*mut Media, *mut *mut *mut MediaSlave) -> c_uint;
    libvlc_media_slaves_release: fn(*mut *mut MediaSlave, c_uint);
    libvlc_media_get_mrl: fn(*mut Media) -> *mut c_char;
    libvlc_media_list_lock: fn(*mut MediaList);
    libvlc_media_list_unlock: fn(*mut MediaList);
    libvlc_media_list_count: fn(*mut MediaList) -> c_int;
    libvlc_media_list_item_at_index: fn(*mut MediaList, c_int) -> *mut Media;
    libvlc_media_list_release: fn(*mut MediaList);
    libvlc_media_player_release: fn(*mut Player);
    libvlc_video_set_callbacks: fn(*mut Player, LockCb, Option<UnlockCb>, Option<DisplayCb>, *mut c_void);
    libvlc_video_set_format_callbacks: fn(*mut Player, FormatCb, Option<CleanupCb>);
    libvlc_media_get_meta: fn(*mut Media, c_int) -> *mut c_char;
    libvlc_media_player_new: fn(*mut Inst) -> *mut Player;
    libvlc_media_player_set_media: fn(*mut Player, *mut Media);
    libvlc_media_player_get_media: fn(*mut Player) -> *mut Media;
    libvlc_media_player_event_manager: fn(*mut Player) -> *mut EventManager;
    libvlc_event_attach: fn(*mut EventManager, c_int, EventCallback, *mut c_void) -> c_int;
    libvlc_media_player_play: fn(*mut Player) -> c_int;
    libvlc_media_player_set_pause: fn(*mut Player, c_int);
    libvlc_media_player_stop: fn(*mut Player);
    libvlc_media_player_set_nsobject: fn(*mut Player, *mut c_void);
    libvlc_media_player_set_hwnd: fn(*mut Player, *mut c_void);
    libvlc_media_player_get_length: fn(*mut Player) -> i64;
    libvlc_media_player_get_time: fn(*mut Player) -> i64;
    libvlc_media_player_set_time: fn(*mut Player, i64);
    libvlc_media_player_get_state: fn(*mut Player) -> c_int;
    libvlc_media_player_is_seekable: fn(*mut Player) -> c_int;
    libvlc_media_player_has_vout: fn(*mut Player) -> c_uint;
    libvlc_media_player_set_rate: fn(*mut Player, c_float) -> c_int;
    libvlc_media_player_get_rate: fn(*mut Player) -> c_float;
    libvlc_media_player_next_frame: fn(*mut Player);
    libvlc_media_player_set_video_title_display: fn(*mut Player, c_int, c_uint);
    libvlc_media_player_add_slave: fn(*mut Player, c_int, *const c_char, bool) -> c_int;
    libvlc_audio_get_volume: fn(*mut Player) -> c_int;
    libvlc_audio_set_volume: fn(*mut Player, c_int) -> c_int;
    libvlc_audio_get_mute: fn(*mut Player) -> c_int;
    libvlc_audio_set_mute: fn(*mut Player, c_int);
    libvlc_audio_get_track_description: fn(*mut Player) -> *mut TrackDescription;
    libvlc_audio_output_device_list_get: fn(*mut Inst, *const c_char) -> *mut AudioDevice;
    libvlc_audio_output_device_list_release: fn(*mut AudioDevice);
    libvlc_audio_output_device_set: fn(*mut Player, *const c_char, *const c_char);
    libvlc_audio_output_device_get: fn(*mut Player) -> *mut c_char;
    libvlc_audio_get_track: fn(*mut Player) -> c_int;
    libvlc_audio_set_track: fn(*mut Player, c_int) -> c_int;
    libvlc_audio_get_delay: fn(*mut Player) -> i64;
    libvlc_audio_set_delay: fn(*mut Player, i64) -> c_int;
    libvlc_video_get_spu_description: fn(*mut Player) -> *mut TrackDescription;
    libvlc_video_get_spu: fn(*mut Player) -> c_int;
    libvlc_video_set_spu: fn(*mut Player, c_int) -> c_int;
    libvlc_video_get_spu_delay: fn(*mut Player) -> i64;
    libvlc_video_set_spu_delay: fn(*mut Player, i64) -> c_int;
    libvlc_track_description_list_release: fn(*mut TrackDescription);
    libvlc_video_set_aspect_ratio: fn(*mut Player, *const c_char);
    libvlc_video_set_crop_geometry: fn(*mut Player, *const c_char);
    libvlc_video_set_deinterlace: fn(*mut Player, *const c_char);
    libvlc_video_take_snapshot: fn(*mut Player, c_uint, *const c_char, c_uint, c_uint) -> c_int;
    libvlc_video_set_key_input: fn(*mut Player, c_uint);
    libvlc_media_player_get_full_chapter_descriptions: fn(*mut Player, c_int, *mut *mut *mut ChapterDescription) -> c_int;
    libvlc_chapter_descriptions_release: fn(*mut *mut ChapterDescription, c_uint);
    libvlc_video_set_mouse_input: fn(*mut Player, c_uint);
    libvlc_media_player_get_full_title_descriptions: fn(*mut Player, *mut *mut *mut TitleDescription) -> c_int;
    libvlc_title_descriptions_release: fn(*mut *mut TitleDescription, c_uint);
    libvlc_media_player_get_title: fn(*mut Player) -> c_int;
    libvlc_media_player_set_title: fn(*mut Player, c_int);
    libvlc_media_player_get_chapter: fn(*mut Player) -> c_int;
    libvlc_media_player_set_chapter: fn(*mut Player, c_int);
    libvlc_media_player_navigate: fn(*mut Player, c_uint);
    libvlc_media_parse_with_options: fn(*mut Media, c_int, c_int) -> c_int;
    libvlc_media_get_parsed_status: fn(*mut Media) -> c_int;
    libvlc_media_parse_stop: fn(*mut Media);
    libvlc_media_get_duration: fn(*mut Media) -> i64;
    libvlc_media_tracks_get: fn(*mut Media, *mut *mut *mut MediaTrack) -> c_uint;
    libvlc_media_tracks_release: fn(*mut *mut MediaTrack, c_uint);
    libvlc_media_get_codec_description: fn(c_int, u32) -> *const c_char;
    libvlc_media_get_stats: fn(*mut Media, *mut MediaStats) -> c_int;
    libvlc_video_get_track_description: fn(*mut Player) -> *mut TrackDescription;
    libvlc_video_get_track: fn(*mut Player) -> c_int;
    libvlc_video_set_track: fn(*mut Player, c_int) -> c_int;
    libvlc_audio_get_channel: fn(*mut Player) -> c_int;
    libvlc_audio_set_channel: fn(*mut Player, c_int) -> c_int;
    libvlc_audio_equalizer_get_preset_count: fn() -> c_uint;
    libvlc_audio_equalizer_get_preset_name: fn(c_uint) -> *const c_char;
    libvlc_audio_equalizer_get_band_count: fn() -> c_uint;
    libvlc_audio_equalizer_get_band_frequency: fn(c_uint) -> c_float;
    libvlc_audio_equalizer_new: fn() -> *mut Equalizer;
    libvlc_audio_equalizer_new_from_preset: fn(c_uint) -> *mut Equalizer;
    libvlc_audio_equalizer_release: fn(*mut Equalizer);
    libvlc_audio_equalizer_set_preamp: fn(*mut Equalizer, c_float) -> c_int;
    libvlc_audio_equalizer_get_preamp: fn(*mut Equalizer) -> c_float;
    libvlc_audio_equalizer_set_amp_at_index: fn(*mut Equalizer, c_float, c_uint) -> c_int;
    libvlc_audio_equalizer_get_amp_at_index: fn(*mut Equalizer, c_uint) -> c_float;
    libvlc_media_player_set_equalizer: fn(*mut Player, *mut Equalizer) -> c_int;
    libvlc_video_set_adjust_int: fn(*mut Player, c_uint, c_int);
    libvlc_video_set_adjust_float: fn(*mut Player, c_uint, c_float);
    libvlc_video_set_logo_int: fn(*mut Player, c_uint, c_int);
    libvlc_video_set_logo_string: fn(*mut Player, c_uint, *const c_char);
    libvlc_video_set_marquee_int: fn(*mut Player, c_uint, c_int);
    libvlc_video_set_marquee_string: fn(*mut Player, c_uint, *const c_char);
    libvlc_video_set_scale: fn(*mut Player, c_float);
    libvlc_video_set_teletext: fn(*mut Player, c_int);
    libvlc_media_get_type: fn(*mut Media) -> c_int;
    libvlc_media_discoverer_list_get: fn(*mut Inst, c_int, *mut *mut *mut DiscovererDescription) -> usize;
    libvlc_media_discoverer_list_release: fn(*mut *mut DiscovererDescription, usize);
    libvlc_media_discoverer_new: fn(*mut Inst, *const c_char) -> *mut Discoverer;
    libvlc_media_discoverer_start: fn(*mut Discoverer) -> c_int;
    libvlc_media_discoverer_stop: fn(*mut Discoverer);
    libvlc_media_discoverer_release: fn(*mut Discoverer);
    libvlc_media_discoverer_media_list: fn(*mut Discoverer) -> *mut MediaList;
}

/// libvlc_media_option_t: an option the application chose, which libVLC
/// applies even if it's unsafe (like stream output). Options from playlist
/// files leave it out, so libVLC only applies the safe ones.
const OPTION_TRUSTED: c_uint = 0x2;
const OPTION_UNIQUE: c_uint = 0x100;

/// libVLC media player events we listen to (values from libvlc_events.h).
mod event {
    use super::EventKind;

    pub const MEDIA_CHANGED: i32 = 0x100;
    pub const OPENING: i32 = 0x102;
    pub const BUFFERING: i32 = 0x103;
    pub const PLAYING: i32 = 0x104;
    pub const PAUSED: i32 = 0x105;
    pub const STOPPED: i32 = 0x106;
    pub const END_REACHED: i32 = 0x109;
    pub const ERROR: i32 = 0x10a;
    pub const TIME_CHANGED: i32 = 0x10b;
    pub const SEEKABLE_CHANGED: i32 = 0x10d;
    pub const TITLE_CHANGED: i32 = 0x10f;
    pub const SNAPSHOT_TAKEN: i32 = 0x110;
    pub const LENGTH_CHANGED: i32 = 0x111;
    pub const VOUT: i32 = 0x112;
    pub const ES_ADDED: i32 = 0x114;
    pub const ES_DELETED: i32 = 0x115;
    pub const ES_SELECTED: i32 = 0x116;
    pub const MUTED: i32 = 0x119;
    pub const UNMUTED: i32 = 0x11a;
    pub const AUDIO_VOLUME: i32 = 0x11b;
    pub const AUDIO_DEVICE: i32 = 0x11c;
    pub const CHAPTER_CHANGED: i32 = 0x11d;

    pub const ALL: &[i32] = &[
        MEDIA_CHANGED, OPENING, BUFFERING, PLAYING, PAUSED, STOPPED, END_REACHED, ERROR,
        TIME_CHANGED, SEEKABLE_CHANGED, TITLE_CHANGED, SNAPSHOT_TAKEN, LENGTH_CHANGED, VOUT, ES_ADDED,
        ES_DELETED, ES_SELECTED, MUTED, UNMUTED, AUDIO_VOLUME, AUDIO_DEVICE, CHAPTER_CHANGED,
    ];

    pub fn to_kind(ty: i32) -> Option<EventKind> {
        Some(match ty {
            MEDIA_CHANGED => EventKind::MediaChanged,
            OPENING => EventKind::Opening,
            BUFFERING => EventKind::Buffering,
            PLAYING => EventKind::Playing,
            PAUSED => EventKind::Paused,
            STOPPED => EventKind::Stopped,
            END_REACHED => EventKind::EndReached,
            ERROR => EventKind::Error,
            TIME_CHANGED => EventKind::TimeChanged,
            SEEKABLE_CHANGED => EventKind::SeekableChanged,
            TITLE_CHANGED => EventKind::TitleChanged,
            SNAPSHOT_TAKEN => EventKind::SnapshotTaken,
            LENGTH_CHANGED => EventKind::LengthChanged,
            VOUT => EventKind::Vout,
            ES_ADDED => EventKind::EsAdded,
            ES_DELETED => EventKind::EsDeleted,
            ES_SELECTED => EventKind::EsSelected,
            MUTED => EventKind::Muted,
            UNMUTED => EventKind::Unmuted,
            AUDIO_VOLUME => EventKind::AudioVolume,
            AUDIO_DEVICE => EventKind::AudioDevice,
            CHAPTER_CHANGED => EventKind::ChapterChanged,
            _ => return None,
        })
    }
}

/// A codec's fourcc as text, like "h264" or "mp4a".
fn fourcc(code: u32) -> String {
    code.to_le_bytes().iter().map(|&b| if b.is_ascii_graphic() { b as char } else { ' ' }).collect::<String>().trim().to_string()
}

/// libvlc_meta_t, in order, with the names the dialog shows.
const META_FIELDS: [&str; 26] = [
    "Title", "Artist", "Genre", "Copyright", "Album", "Track number", "Description", "Rating", "Date", "Setting", "URL",
    "Language", "Now playing", "Publisher", "Encoded by", "Artwork URL", "Track ID", "Track total", "Director", "Season",
    "Episode", "Show name", "Actors", "Album artist", "Disc number", "Disc total",
];

/// libVLC reports bitrates in bytes per microsecond; VLC shows kb/s.
fn kbps(bytes_per_us: f32) -> f32 {
    bytes_per_us * 8000.0
}

/// Teletext, as libVLC names it: VBI pages (zvbi) or the "telx" decoder.
fn is_teletext(code: u32) -> bool {
    fourcc(code) == "telx"
}

/// Picks the teletext tracks out of `listed` (subtitle track ids, in
/// order). `text` is the media's text tracks in the same order, with
/// whether each is teletext. Their ids usually match, but not always: a
/// transport stream's first teletext track can be listed by its PID and
/// described by its index. So with as many of each, they're paired by position.
fn teletext_ids(text: &[(i32, bool)], listed: &[i32]) -> Vec<i32> {
    if text.len() == listed.len() {
        listed.iter().zip(text).filter(|(_, (_, teletext))| *teletext).map(|(&id, _)| id).collect()
    } else {
        text.iter().filter(|(id, teletext)| *teletext && listed.contains(id)).map(|(id, _)| *id).collect()
    }
}

/// Functions from libvlccore for changing VLC's configuration at runtime.
/// New inputs and video outputs read their options from it, so changes
/// apply to the next video without restarting libVLC.
struct CoreApi {
    put_int: unsafe extern "C" fn(*mut c_void, *const c_char, i64),
    put_psz: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
    /// var_Inherit, for a string, which the caller frees.
    inherit_psz: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *mut c_char) -> c_int,
    /// var_Type, var_Create and var_SetChecked. vlc_value_t is an 8-byte
    /// union passed by value, which the C ABIs pass like an i64.
    var_type: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    var_create: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_int,
    var_set: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, i64) -> c_int,
    /// var_GetChecked and var_AddCallback.
    var_get: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut i64) -> c_int,
    var_add_callback: unsafe extern "C" fn(*mut c_void, *const c_char, VarCallback, *mut c_void),
    /// vlc_list_children and vlc_list_release.
    list_children: unsafe extern "C" fn(*mut c_void) -> *mut VlcList,
    /// var_TriggerCallback.
    var_trigger: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int>,
    list_release: unsafe extern "C" fn(*mut VlcList),
    /// demux_vaControl and vlc_object_get_name, which the caller frees.
    reread: Option<(DemuxControl, unsafe extern "C" fn(*mut c_void) -> *mut c_char)>,
    /// Finds a plugin's module by name; null without it.
    module_find: Option<unsafe extern "C" fn(*const c_char) -> *mut c_void>,
    input_control: Option<delay::InputControl>,
    /// var_Change, for a number.
    var_change: Option<unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut i64, *mut i64) -> c_int>,
    /// libVLC's clock, in µs.
    mdate: Option<unsafe extern "C" fn() -> i64>,
    input_stop: Option<unsafe extern "C" fn(*mut c_void)>,
    /// block_Alloc and input_DecoderDecode.
    blocks: Option<(unsafe extern "C" fn(usize) -> *mut Block, unsafe extern "C" fn(*mut c_void, *mut Block, bool))>,
    /// For the list of every option, if this libVLC can give it.
    options: Option<options::OptionsApi>,
}

/// vlc_callback_t: the object, the variable, its old and new value, and our data.
type VarCallback = unsafe extern "C" fn(*mut c_void, *const c_char, i64, i64, *mut c_void) -> c_int;

/// vlc_list_t: `count` held objects, one per 8-byte vlc_value_t.
#[repr(C)]
struct VlcList {
    kind: c_int,
    count: c_int,
    values: *mut *mut c_void,
}

/// The start of a block_t, the same in every libVLC 3.0.
#[repr(C)]
struct Block {
    next: *mut Block,
    buffer: *mut u8,
    len: usize,
    start: *mut u8,
    size: usize,
    flags: u32,
    samples: c_uint,
    pts: i64,
    dts: i64,
}

/// The start of a decoder_t, the same in every libVLC 3.0: the object
/// (VLC_COMMON_MEMBERS), its plugin and that one's data, and what it's for.
#[repr(C)]
struct Decoder {
    object: [*const c_void; 5],
    module: [*const c_void; 2],
    category: c_int,
}

/// VLC variable types (VLC_VAR_*).
const VAR_BOOL: c_int = 0x20;
const VAR_INTEGER: c_int = 0x30;
const VAR_STRING: c_int = 0x40;
const VAR_FLOAT: c_int = 0x50;
const VAR_COORDS: c_int = 0xA0;

/// A value for a VLC object variable.
enum Var<'a> {
    Int(i64),
    Float(f32),
    Bool(bool),
    Str(&'a CStr),
    /// A spot of the video, in its own pixels.
    Coords(i32, i32),
}

/// What the recording callback reads; freed after the player (see [`Drop`]).
struct RecordSlot {
    instance: Arc<Instance>,
    recording: Mutex<Option<Arc<Recording>>>,
    /// What writes the subtitles that have been begun (see [`Self::begin_subtitles`]).
    begun: Mutex<Vec<usize>>,
}

impl RecordSlot {
    /// libVLC holds back a recording's first 30 s or 20 MB, or all of a
    /// shorter one, then has it start where the last of its tracks does. For
    /// subtitles that's their next line, so everything before it would be
    /// lost. With something blank from long before, they've started already.
    /// Blank ones aren't written: they're from before the recording.
    ///
    /// Only for the thread that reads the file, which adds and removes tracks.
    fn begin_subtitles(&self, input: *mut c_void) {
        const SUBTITLES: c_int = 3; // SPU_ES
        const KEY: u32 = 2; // BLOCK_FLAG_TYPE_I: a track starts at its first one.
        let core = &self.instance.core;
        let Some(((alloc, decode), (_, name))) = core.blocks.zip(core.reread) else { return };
        let mut begun = self.begun.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::cell::RefCell::new(Vec::new());
        self.instance.each_child_of(input, "decoder", |decoder| unsafe {
            // Subtitles are only shown by one, and written by the other.
            let kind = name(decoder);
            let writes = !kind.is_null() && CStr::from_ptr(kind).to_bytes() == b"copy";
            (self.instance.api.libvlc_free)(kind.cast());
            if !writes || (*(decoder as *const Decoder)).category != SUBTITLES {
                return;
            }
            now.borrow_mut().push(decoder as usize);
            if !begun.contains(&(decoder as usize)) {
                let block = alloc(1);
                if !block.is_null() {
                    *(*block).buffer = 0;
                    (*block).flags |= KEY;
                    (*block).pts = 1;
                    (*block).dts = 1;
                    decode(decoder, block, false);
                }
            }
        });
        *begun = now.into_inner();
    }

    /// The recording's writers are gone, and the next one's can get their addresses.
    fn forget_begun(&self) {
        self.begun.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// A value for `VlcEngine::set_config`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ConfigValue {
    Int(i64),
    Bool(bool),
    Str(String),
}

/// Maps engine-agnostic [`Settings`] to libVLC 3's raw config keys.
pub(crate) fn vlc_config(settings: &Settings, system_languages: &[String]) -> Vec<(&'static str, ConfigValue)> {
    use ConfigValue::*;
    let sub_language = settings.subtitle_language.clone().unwrap_or_else(|| system_languages.join(","));
    // Left empty, libVLC would use its own, which names another app.
    let snapshot_prefix = if settings.snapshot_prefix.is_empty() { crate::settings::SNAPSHOT_PREFIX } else { &settings.snapshot_prefix };
    vec![
        ("play-and-stop", Bool(settings.stop_after_each)),
        ("video", Bool(settings.video)),
        ("deinterlace", Int(settings.deinterlace)),
        ("deinterlace-mode", Str(settings.deinterlace_mode.clone())),
        ("snapshot-prefix", Str(snapshot_prefix.into())),
        ("snapshot-format", Str(settings.snapshot_format.clone())),
        ("snapshot-sequential", Bool(settings.snapshot_sequential)),
        ("audio", Bool(settings.audio)),
        ("audio-language", Str(settings.audio_language.clone())),
        ("audio-time-stretch", Bool(settings.time_stretch)),
        ("audio-replay-gain-mode", Str(settings.replay_gain.clone())),
        ("spdif", Bool(settings.spdif)),
        ("sub-language", Str(sub_language)),
        ("sub-autodetect-file", Bool(settings.sub_autodetect)),
        ("sub-autodetect-fuzzy", Int(settings.sub_autodetect_fuzzy)),
        ("subsdec-encoding", Str(settings.sub_encoding.clone())),
        ("freetype-font", Str(settings.font.clone())),
        ("freetype-rel-fontsize", Int(settings.font_size)),
        ("freetype-color", Int(settings.font_color)),
        ("freetype-opacity", Int(settings.font_opacity)),
        ("freetype-bold", Bool(settings.bold)),
        ("freetype-outline-thickness", Int(settings.outline_thickness)),
        ("freetype-outline-color", Int(settings.outline_color)),
        ("freetype-background-opacity", Int(settings.background_opacity)),
        ("freetype-background-color", Int(settings.background_color)),
        ("freetype-shadow-opacity", Int(settings.shadow_opacity)),
        ("sub-margin", Int(settings.sub_margin)),
        ("video-title-show", Bool(settings.show_title)),
        ("video-title-timeout", Int(settings.title_timeout)),
        ("video-title-position", Int(settings.title_position)),
        if cfg!(target_os = "macos") {
            ("videotoolbox", Bool(settings.hardware_decoding))
        } else {
            ("avcodec-hw", Str(if settings.hardware_decoding { "any" } else { "none" }.into()))
        },
        ("file-caching", Int(settings.file_caching)),
        ("network-caching", Int(settings.network_caching)),
        ("avcodec-skiploopfilter", Int(settings.skip_loop_filter)),
    ]
}

/// A number as VLC's option parser reads it: no exponent, trailing zeros trimmed.
fn vlc_number(v: f32, int: bool) -> String {
    if int {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// VLC's "video-filter" chain for these effects, like
/// "transform{type=90}:adjust:sharpen{sigma=0.5}".
pub(crate) fn video_chain(effects: &Effects) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ty) = effects.transform.vlc_type() {
        parts.push(format!("transform{{type={ty}}}"));
    }
    // libVLC's colour adjustments live in the same chain.
    if effects.adjust.enabled {
        parts.push("adjust".into());
    }
    for spec in VIDEO_FILTERS {
        let Some(f) = effects.enabled_filter(spec) else { continue };
        let mut options: Vec<String> = spec.params.iter().map(|p| format!("{}={}", p.key, vlc_number(f.value(p), p.int))).collect();
        if !spec.fixed.is_empty() {
            options.insert(0, spec.fixed.to_string());
        }
        parts.push(if options.is_empty() { spec.module.to_string() } else { format!("{}{{{}}}", spec.module, options.join(",")) });
    }
    parts.join(":")
}

/// VLC's "audio-filter" chain, the equaliser first.
pub(crate) fn audio_chain(effects: &Effects) -> String {
    let eq = effects.equalizer.enabled.then_some("equalizer");
    let rest = AUDIO_FILTERS.iter().filter(|s| effects.enabled_filter(s).is_some()).map(|s| s.module);
    eq.into_iter().chain(rest).collect::<Vec<_>>().join(":")
}

/// libVLC's audio output module on this platform. On Windows, libVLC 3's
/// default (mmdevice) puts every player in the process into one Windows
/// audio session, so each window's volume and mute would change the others'.
/// DirectSound sets them on each player's own buffer, on the same curve.
const AUDIO_MODULE: &str = if cfg!(target_os = "macos") { "auhal" } else if cfg!(windows) { "directsound" } else { "pulse" };

/// The name libVLC lists [`AUDIO_MODULE`]'s devices under: its
/// "<name>-audio-device" option. DirectSound's is "directx-audio-device".
const AUDIO_DEVICES: &str = if cfg!(windows) { "directx" } else { AUDIO_MODULE };

pub type Vlc = VlcEngine;

/// The libVLC library and its one instance, shared by every player window
/// (each window has its own [`VlcEngine`], a media player made from it).
pub struct Instance {
    api: Api,
    core: CoreApi,
    inst: *mut Inst,
    pub version: String,
    /// The opening frame of each file thumbnailed; `None` when it's too plain
    /// to recognise. See [`VlcEngine::thumbnail_at`].
    openings: Mutex<std::collections::HashMap<OpeningKey, Option<Opening>>>,
    /// A lock per opening frame being made, so preview workers starting
    /// together on a file wait for one instead of each decoding the same
    /// frame, without waiting on other files.
    making_opening: Mutex<std::collections::HashMap<OpeningKey, Arc<Mutex<()>>>>,
    /// Command-line options libVLC wouldn't start with (see [`Instance::load`]).
    pub rejected_args: Vec<String>,
    /// Running network discoveries: each one's name and its libVLC object.
    discoverers: Mutex<Vec<(String, usize)>>,
    /// The folder of projectM's presets, if there is one.
    presets: Option<CString>,
    /// The plugins that come with ReVLC. `None` for the system's libVLC.
    plugins: Option<PathBuf>,
    /// A player has opened something, so `warm_up` is to stop.
    opened: AtomicBool,
}

// libVLC's instance API is thread-safe.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

/// A filter chain as ReVLC set it, and with the user's own filters.
struct SetChain {
    own: String,
    full: String,
}

/// One window's media player, made on the shared [`Instance`].
pub struct VlcEngine {
    instance: Arc<Instance>,
    mp: *mut Player,
    /// See [`Engine::unreached`].
    unreached: Arc<AtomicU64>,
    /// Hardware decoding turned off; see [`VlcEngine::play_media`].
    software_decoding: AtomicBool,
    /// The filter chains last set, by option name (see [`VlcEngine::set_chain`]).
    chains: Mutex<std::collections::HashMap<&'static str, SetChain>>,
    /// Last applied adjust/logo state, to skip unchanged libVLC FFI calls.
    last_adjust: Mutex<Option<crate::effects::Adjust>>,
    last_logo: Mutex<Option<crate::effects::Logo>>,
    /// Percentage of the input cache filled, from the last Buffering event.
    buffering: Arc<AtomicU32>,
    /// Another file plays along with this one (":input-slave").
    along: AtomicBool,
    /// This one's title, once it's been read by itself: libVLC reports the
    /// other file's for both.
    title_alone: Mutex<Arc<OnceLock<String>>>,
    /// Bumped whenever this player gets new media, and sent with each event,
    /// so a late event from the previous media can be told apart. Bumped once
    /// the previous media has stopped: libVLC sends events from the input's
    /// thread, which stopping joins, so nothing from it can carry the new value.
    generation: Arc<AtomicU64>,
    /// What the event callback reads; freed after the player (see [`Drop`]).
    subscription: AtomicPtr<Subscription>,
    /// What the callback on the input reads, once something was recorded.
    record_slot: std::sync::OnceLock<usize>,
    /// The media generation that callback was last added for.
    record_input: Mutex<Option<u64>>,
    /// What follows the delays, once one was set.
    delays: std::sync::OnceLock<Box<delay::Delays>>,
    clock: Arc<delay::Clock>,
    /// Set from asking for a recording until asking for its end.
    recording: AtomicBool,
    /// The volume each new media is set to between libVLC getting it and
    /// playing it, negative for none: PulseAudio gives a volume set then to
    /// the new stream, which it otherwise starts at the one it last had.
    start_volume: AtomicI32,
    /// The teletext page last asked for, and the media generation it was for.
    teletext_page: Mutex<Option<(u64, i32)>>,
    /// This player's teletext background. libVLC keeps it in the shared
    /// instance's options and a decoder reads it when it starts, so it's put
    /// back there before this player can start one.
    teletext_transparent: AtomicBool,
    /// What the video callbacks draw with (see [`VlcEngine::set_gtk_surface`]),
    /// freed once the player is released.
    #[cfg(any(target_os = "linux", test))]
    gtk_output: AtomicPtr<GtkOutput>,
    /// True after [`VlcEngine::stop`] clears the player's media reference,
    /// because `libvlc_media_player_set_media(mp, NULL)` resets libVLC's
    /// reported state from `Stopped` back to `NothingSpecial` (`Idle`).
    stopped: AtomicBool,
    /// Held for writing while libVLC closes what was open (see [`Engine::hold`]).
    closing: std::sync::RwLock<()>,
    /// The chosen output device was missing when last looked for.
    output_missing: AtomicBool,
    visual: vlc_visual::Visual,
    sound: vlc_sound::Sound,
}

// libVLC's media player API is thread-safe.
unsafe impl Send for VlcEngine {}
unsafe impl Sync for VlcEngine {}

impl std::ops::Deref for VlcEngine {
    type Target = Instance;
    fn deref(&self) -> &Instance {
        &self.instance
    }
}

/// Where a player's events go. Emptied by [`VlcEngine::shutdown`], which ends
/// the thread reading them, while the callback may still run until the
/// player is released.
struct Subscription {
    instance: Arc<Instance>,
    mp: *mut Player,
    tx: Mutex<Option<Sender<EngineEvent>>>,
    buffering: Arc<AtomicU32>,
    clock: Arc<delay::Clock>,
    generation: Arc<AtomicU64>,
    /// The subtitle tracks chosen again, and the media generation they're of
    /// (see [`Instance::reread_subtitle_files`]).
    rechosen: Mutex<(u64, Vec<c_int>)>,
}

/// Sets `VLC_PLUGIN_PATH` and `VLC_DATA_PATH` for `resource_dir` before any
/// background threads start, so libVLC can load on a worker thread without
/// mutating the process environment concurrently.
pub fn prepare_env(resource_dir: Option<&Path>) {
    let dirs = candidate_dirs(resource_dir);
    if let Some(dir) = dirs.iter().find(|d| lib_dir(d).join(lib_names().1).exists()) {
        // SAFETY: called once at startup on the main thread before spawning workers.
        unsafe {
            std::env::set_var("VLC_PLUGIN_PATH", dir.join("plugins"));
            std::env::set_var("VLC_DATA_PATH", dir.join("share"));
        }
    }
}

/// Directories where we look for libVLC: `lib/`, `plugins/` and `share/`,
/// or on Windows VLC's own layout (the DLLs, `plugins/` and `lua/` together).
///
/// On Windows the resource directory can come as an extended-length
/// `\\?\C:\...` path. libVLC finds its plugins from the path libvlccore.dll
/// was loaded from, and Windows 10's msvcrt can't stat files under that
/// prefix, so libvlc_new finds no modules and fails. Paths are loaded in
/// their ordinary form.
fn candidate_dirs(resource_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("REVLC_VLC_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(res) = resource_dir {
        dirs.push(res.join("vlc"));
    }
    #[cfg(target_os = "macos")]
    dirs.push(PathBuf::from("/Applications/VLC.app/Contents/MacOS"));
    dirs.iter().map(|d| dunce::simplified(d).to_path_buf()).collect()
}

/// Where the libVLC libraries are inside a libVLC directory. On Windows,
/// libVLC finds its plugins and data next to libvlccore.dll: it reads
/// `VLC_PLUGIN_PATH` from the C runtime's copy of the environment, which
/// doesn't see variables we set after startup.
fn lib_dir(dir: &Path) -> PathBuf {
    if cfg!(windows) { dir.to_path_buf() } else { dir.join("lib") }
}

fn lib_names() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("libvlccore.dylib", "libvlc.dylib")
    } else if cfg!(windows) {
        ("libvlccore.dll", "libvlc.dll")
    } else {
        ("libvlccore.so.9", "libvlc.so.5")
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// A local path for libvlc_media_new_path. On Windows, libVLC only
/// recognises absolute paths written with backslashes.
fn path_cstr(path: &str) -> CString {
    if cfg!(windows) { cstr(&path.replace('/', "\\")) } else { cstr(path) }
}

fn opt_cstr(s: Option<&str>) -> Option<CString> {
    s.filter(|s| !s.is_empty()).map(cstr)
}

impl VlcEngine {
    /// Loads libVLC 3 with initial [`Settings`] applied before player creation.
    pub fn load_with_settings(
        resource_dir: Option<&Path>,
        extra_args: &[String],
        user_args: &[String],
        settings: &Settings,
        system_languages: &[String],
    ) -> Result<Self, LoadError> {
        let config = vlc_config(settings, system_languages);
        crate::webcache::set_vlc_args(extra_args.iter().chain(user_args));
        let engine = Self::load(resource_dir, extra_args, user_args, &config)?;
        let sp = crate::perf::Span::start("vlc_apply_player_settings");
        engine.apply_player_settings(settings);
        sp.end();
        Ok(engine)
    }

    /// Loads libVLC and makes one player on it; see [`Instance::load`].
    pub(crate) fn load(
        resource_dir: Option<&Path>,
        extra_args: &[String],
        user_args: &[String],
        config: &[(&str, ConfigValue)],
    ) -> Result<Self, LoadError> {
        Self::new(Instance::load(resource_dir, extra_args, user_args, config)?)
    }

    /// Creates a media player on the shared libVLC instance.
    pub fn new(instance: Arc<Instance>) -> Result<Self, LoadError> {
        let sp_mp = crate::perf::Span::start("vlc_media_player_new");
        let api = &instance.api;
        unsafe {
            let mp = (api.libvlc_media_player_new)(instance.inst);
            sp_mp.end();
            if mp.is_null() {
                return Err(LoadError::new("player", format!("The playback engine couldn't start a player: {}", errmsg(api))));
            }
            // The web UI handles all keyboard and mouse input.
            (api.libvlc_video_set_key_input)(mp, 0);
            (api.libvlc_video_set_mouse_input)(mp, 0);
            let unreached = Arc::<AtomicU64>::default();
            log::count_unreached(&instance, mp, &unreached);
            Ok(Self {
                instance,
                mp,
                unreached,
                software_decoding: AtomicBool::new(false),
                // The player takes the user's own when it's made.
                chains: Mutex::new(["video-filter", "audio-filter"].map(|o| (o, SetChain { own: String::new(), full: options::with_base_chain(o, "") })).into()),
                last_adjust: Mutex::default(),
                last_logo: Mutex::default(),
                buffering: Arc::default(),
                along: AtomicBool::new(false),
                title_alone: Mutex::default(),
                generation: Arc::default(),
                subscription: AtomicPtr::new(std::ptr::null_mut()),
                record_slot: std::sync::OnceLock::new(),
                record_input: Mutex::default(),
                delays: std::sync::OnceLock::new(),
                clock: Arc::default(),
                recording: AtomicBool::new(false),
                start_volume: AtomicI32::new(-1),
                teletext_page: Mutex::default(),
                // VLC's default (vbi-opaque off).
                teletext_transparent: AtomicBool::new(true),
                #[cfg(any(target_os = "linux", test))]
                gtk_output: AtomicPtr::new(std::ptr::null_mut()),
                stopped: AtomicBool::new(false),
                closing: Default::default(),
                output_missing: AtomicBool::new(false),
                visual: Default::default(),
                sound: Default::default(),
            })
        }
    }

    /// Another player on the same libVLC instance, with `settings` applied.
    pub fn sibling(&self, settings: &Settings) -> Result<Self, LoadError> {
        let player = Self::new(self.instance.clone())?;
        player.apply_player_settings(settings);
        Ok(player)
    }

    /// The settings a player keeps its own copy of, rather than reading the
    /// instance's options.
    fn apply_player_settings(&self, settings: &Settings) {
        self.set_hardware_decoding(settings.hardware_decoding);
        crate::webcache::set_enabled(settings.web_cache);
        self.choose_visualisation(settings.visualisation);
        // libVLC's player has its own title-display default; apply ours.
        self.set_title_display(settings.show_title, settings.title_position, settings.title_timeout);
        if !settings.audio_device.is_empty() {
            self.set_audio_device(&self.audio_device_id(&settings.audio_device));
        }
    }

    /// Stops playback and ends the event stream, so the thread reading it
    /// finishes. The player itself is released when this is dropped. Call
    /// it from a thread that may wait for libVLC (not the main thread).
    pub fn shutdown(&self) {
        self.stop();
        #[cfg(windows)]
        unsafe {
            (self.api.libvlc_media_player_set_hwnd)(self.mp, std::ptr::null_mut());
        }
        let sub = self.subscription.load(Ordering::Acquire);
        if !sub.is_null() {
            // SAFETY: freed only in `drop`, after the player (and so the callback) is gone.
            *unsafe { &*sub }.tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// Puts this player's teletext background into the instance's options,
    /// where the next teletext decoder reads it.
    fn put_teletext_background(&self) {
        let transparent = self.teletext_transparent.load(Ordering::Relaxed);
        self.set_config("vbi-opaque", &ConfigValue::Bool(!transparent));
    }
}

impl Instance {

    /// `extra_args` are passed to libVLC as command-line options; so are
    /// `user_args`, unless libVLC rejects them (an unknown option makes it
    /// fail to start), in which case it starts without them and they're kept
    /// in [`VlcEngine::rejected_args`]. `config` is applied before the media player
    /// is created, because the player copies some options (title display,
    /// deinterlacing) when it's made.
    pub(crate) fn load(
        resource_dir: Option<&Path>,
        extra_args: &[String],
        user_args: &[String],
        config: &[(&str, ConfigValue)],
    ) -> Result<Arc<Self>, LoadError> {
        let dirs = candidate_dirs(resource_dir);
        let dir = dirs.iter().find(|d| lib_dir(d).join(lib_names().1).exists());
        if dir.is_none() && !cfg!(target_os = "linux") {
            return Err(LoadError::new(
                "not_found",
                format!(
                    "The playback engine wasn't found. Looked in: {}",
                    dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        let location = dir.map_or_else(|| "the system library path".into(), |d| d.display().to_string());

        // SAFETY: called once during startup, before libVLC starts its threads.
        // Skip mutating env if `prepare_env` already set the exact paths on the
        // main thread (so background preloading never races with AppKit/Tauri).
        // System VLC on Linux knows its distro's plugin and data paths.
        if let Some(dir) = dir {
            let plugins = dir.join("plugins");
            let share = dir.join("share");
            if std::env::var_os("VLC_PLUGIN_PATH").as_deref() != Some(plugins.as_os_str()) {
                unsafe { std::env::set_var("VLC_PLUGIN_PATH", &plugins); }
            }
            if std::env::var_os("VLC_DATA_PATH").as_deref() != Some(share.as_os_str()) {
                unsafe { std::env::set_var("VLC_DATA_PATH", &share); }
            }
        }

        let (core_name, lib_name) = lib_names();
        let load = |name: &str| -> Result<&'static Library, LoadError> {
            let path = dir.map_or_else(|| PathBuf::from(name), |d| lib_dir(d).join(name));
            // SAFETY: loading libVLC runs its initialisers, which are safe to run.
            let lib = unsafe { Library::new(&path) }
                .map_err(|e| LoadError::new("load", format!("Couldn't load {}: {e}", path.display())))?;
            Ok(Box::leak(Box::new(lib)))
        };
        let sp_dl = crate::perf::Span::start("vlc_dlopen");
        // libvlc.dylib refers to libvlccore through @rpath, so load the core first.
        let core_lib = load(core_name)?;
        let lib = load(lib_name)?;
        let missing = |e: libloading::Error| LoadError::new("symbol", format!("The playback engine is missing a part: {e}"));
        let api = unsafe { Api::load(lib) }.map_err(missing)?;
        let core = unsafe {
            CoreApi {
                put_int: *core_lib.get(b"config_PutInt\0").map_err(missing)?,
                put_psz: *core_lib.get(b"config_PutPsz\0").map_err(missing)?,
                inherit_psz: *core_lib.get(b"var_Inherit\0").map_err(missing)?,
                var_type: *core_lib.get(b"var_Type\0").map_err(missing)?,
                var_create: *core_lib.get(b"var_Create\0").map_err(missing)?,
                var_set: *core_lib.get(b"var_SetChecked\0").map_err(missing)?,
                var_get: *core_lib.get(b"var_GetChecked\0").map_err(missing)?,
                var_add_callback: *core_lib.get(b"var_AddCallback\0").map_err(missing)?,
                var_trigger: core_lib.get(b"var_TriggerCallback\0").ok().map(|f| *f),
                list_children: *core_lib.get(b"vlc_list_children\0").map_err(missing)?,
                list_release: *core_lib.get(b"vlc_list_release\0").map_err(missing)?,
                reread: core_lib.get(b"demux_vaControl\0").ok().zip(core_lib.get(b"vlc_object_get_name\0").ok()).map(|(c, n)| (*c, *n)),
                module_find: core_lib.get(b"module_find\0").ok().map(|f| *f),
                input_control: core_lib.get(b"input_Control\0").ok().map(|f| *f),
                var_change: core_lib.get(b"var_Change\0").ok().map(|f| *f),
                mdate: core_lib.get(b"mdate\0").ok().map(|f| *f),
                input_stop: core_lib.get(b"input_Stop\0").ok().map(|f| *f),
                blocks: core_lib.get(b"block_Alloc\0").ok().zip(core_lib.get(b"input_DecoderDecode\0").ok()).map(|(a, d)| (*a, *d)),
                options: options::OptionsApi::load(core_lib, &CStr::from_ptr((api.libvlc_get_version)()).to_string_lossy()),
            }
        };
        sp_dl.end();

        // The "macosx" output draws subtitles as an overlay. The default
        // layer-based output tries to blend them into hardware-decoded
        // frames, which fails for 10-bit video, so subtitles never show.
        let vout: &[&str] = if cfg!(target_os = "macos") { &["--vout=macosx"] } else { &[] };
        // See AUDIO_MODULE. Elsewhere libVLC's default output is the one listed.
        let aout: &[&str] = if cfg!(windows) { &["--aout=directsound"] } else { &[] };
        // When a prebuilt `plugins.dat` cache ships alongside the bundled
        // plugins, skip scanning hundreds of plugin files on every launch.
        let has_plugins_cache = dir.is_some_and(|d| d.join("plugins").join("plugins.dat").metadata().is_ok_and(|m| m.len() > 0));
        let plugins_scan: &[&str] = if has_plugins_cache { &["--no-plugins-scan"] } else { &[] };
        // ReVLC shows its own notices. libVLC's on-video messages (such as
        // the snapshot path) would only duplicate them.
        let args: Vec<CString> = ["--no-snapshot-preview", "--no-osd"]
            .iter()
            .chain(plugins_scan)
            .chain(vout)
            .chain(aout)
            .map(|a| a.to_string())
            .chain(extra_args.iter().cloned())
            .map(|a| cstr(&a))
            .collect();
        let with_user: Vec<CString> = args.iter().cloned().chain(user_args.iter().map(|a| cstr(a))).collect();
        let argv = |args: &[CString]| -> Vec<*const c_char> { args.iter().map(|a| a.as_ptr()).collect() };
        let version = unsafe { CStr::from_ptr((api.libvlc_get_version)()) }.to_string_lossy().into_owned();
        // `put_config` relies on how libVLC 3 lays out its instance.
        if !version.starts_with("3.") {
            return Err(LoadError::new("version", format!("ReVLC needs version 3 of the playback engine, but {location} has version {version}")));
        }
        unsafe {
            let sp_new = crate::perf::Span::start("vlc_libvlc_new");
            let mut rejected_args = Vec::new();
            let full = argv(&with_user);
            let mut inst = (api.libvlc_new)(full.len() as c_int, full.as_ptr());
            if inst.is_null() && !user_args.is_empty() {
                eprintln!("revlc: libVLC rejected {}: {}", user_args.join(" "), errmsg(&api));
                rejected_args = user_args.to_vec();
                let base = argv(&args);
                inst = (api.libvlc_new)(base.len() as c_int, base.as_ptr());
            }
            sp_new.end();
            if inst.is_null() {
                return Err(LoadError::new(
                    "init",
                    format!("The playback engine loaded from {location} but couldn't start: {}", errmsg(&api)),
                ));
            }
            if crate::messages::echo(extra_args.iter().chain(user_args.iter().filter(|_| rejected_args.is_empty()))) {
                log::install(&api, &core, inst);
            }
            let sp_cfg = crate::perf::Span::start("vlc_put_config");
            for (name, value) in config {
                put_config(&core, inst, name, value);
            }
            sp_cfg.end();
            // Before the player makes its audio output, which names itself
            // after this: otherwise the volume mixer lists "VLC media player".
            // Streams keep VLC's own HTTP user agent, which some servers expect.
            let vlc_version = version.split_whitespace().next().unwrap_or("3");
            let (name, agent) = (cstr("ReVLC"), cstr(&format!("VLC/{vlc_version} LibVLC/{vlc_version}")));
            (api.libvlc_set_user_agent)(inst, name.as_ptr(), agent.as_ptr());
            let (id, ver, icon) = (cstr("app.revlc"), cstr(env!("CARGO_PKG_VERSION")), cstr("revlc"));
            (api.libvlc_set_app_id)(inst, id.as_ptr(), ver.as_ptr(), icon.as_ptr());
            Ok(Arc::new(Self {
                api,
                core,
                inst,
                version,
                rejected_args,
                openings: Default::default(),
                making_opening: Default::default(),
                discoverers: Default::default(),
                presets: vlc_visual::preset_dir(dir.map(PathBuf::as_path)),
                plugins: dir.map(|d| d.join("plugins")),
                opened: Default::default(),
            }))
        }
    }

    /// Audio outputs as (id, name). The id "" is the system default.
    pub fn audio_devices(&self) -> Vec<(String, String)> {
        self.devices_of(AUDIO_DEVICES)
    }

    /// The device to play to for the saved audio device `saved`. On Windows,
    /// one saved before 0.2.13 has libVLC's mmdevice id: it becomes the
    /// DirectSound device with the same name, or the system default if
    /// there's none. Elsewhere, and for ids already listed, `saved` itself.
    pub fn audio_device_id(&self, saved: &str) -> String {
        if !cfg!(windows) || saved.is_empty() {
            return saved.to_string();
        }
        let devices = self.audio_devices();
        if devices.iter().any(|(id, _)| id == saved) {
            return saved.to_string();
        }
        let name = self.devices_of("mmdevice").into_iter().find(|(id, _)| id == saved).map(|(_, name)| name);
        name.and_then(|name| devices.into_iter().find(|(_, n)| *n == name)).map(|(id, _)| id).unwrap_or_default()
    }

    /// The (id, name) of each device listed under `module`'s
    /// "<module>-audio-device" option.
    fn devices_of(&self, module: &str) -> Vec<(String, String)> {
        let module = cstr(module);
        let mut out = Vec::new();
        unsafe {
            let list = (self.api.libvlc_audio_output_device_list_get)(self.inst, module.as_ptr());
            let mut node = list;
            while !node.is_null() {
                let s = |p: *mut c_char| if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() };
                out.push((s((*node).device), s((*node).description)));
                node = (*node).next;
            }
            if !list.is_null() {
                (self.api.libvlc_audio_output_device_list_release)(list);
            }
        }
        out
    }

    /// Changes a VLC option (same names as the command line, without "--"),
    /// for every player. Takes effect for the next video; reopen the current
    /// one to apply now.
    pub fn set_config(&self, name: &str, value: &ConfigValue) {
        put_config(&self.core, self.inst, name, value);
    }
}

impl VlcEngine {
    /// Switches the audio output; "" means the system default.
    pub fn set_audio_device(&self, id: &str) {
        let c = cstr(id);
        unsafe { (self.api.libvlc_audio_output_device_set)(self.mp, std::ptr::null(), c.as_ptr()) }
    }

    /// Whether playback has to be put on `id` again: it's on another
    /// device, or `id` was gone and is back. Choosing the device in use
    /// restarts it, which drops the second of sound prepared for it, except
    /// with PulseAudio, where the user can also have moved the stream.
    fn output_strayed(&self, id: &str) -> bool {
        let was_missing = self.output_missing.load(Ordering::Acquire);
        self.watch_output(id);
        if cfg!(target_os = "linux") || (was_missing && !self.output_missing.load(Ordering::Acquire)) {
            return true;
        }
        unsafe {
            let current = (self.api.libvlc_audio_output_device_get)(self.mp);
            if current.is_null() {
                return true;
            }
            let same = CStr::from_ptr(current).to_bytes() == id.as_bytes();
            (self.api.libvlc_free)(current.cast());
            !same
        }
    }

    fn watch_output(&self, id: &str) {
        let there = self.audio_devices().iter().any(|(listed, _)| listed == id);
        self.output_missing.store(!there, Ordering::Release);
    }

    /// Turns hardware decoding on or off, from the next video.
    pub fn set_hardware_decoding(&self, on: bool) {
        // Linux composites CPU frames through GTK so transparent controls
        // remain visible. Hardware surfaces cannot be passed to this output.
        self.software_decoding.store(!on || cfg!(target_os = "linux"), Ordering::Relaxed);
    }

    /// Shows the media title on the video when playback starts. `position`
    /// uses VLC's codes (0 center, 1 left, 2 right, 4 top, 8 bottom, sums for corners).
    pub fn set_title_display(&self, show: bool, position: i64, timeout_ms: i64) {
        let pos = match (show, position) {
            (false, _) => -1,
            (_, 1) => 1,
            (_, 2) => 2,
            (_, 4) => 3,
            (_, 5) => 4,
            (_, 6) => 5,
            (_, 8) => 6,
            (_, 9) => 7,
            (_, 10) => 8,
            _ => 0,
        };
        unsafe { (self.api.libvlc_media_player_set_video_title_display)(self.mp, pos, timeout_ms.max(0) as c_uint) }
    }

    /// Sends every player event to `tx`, with the media generation it
    /// belongs to (see [`VlcEngine::generation`]). The callback runs on a libVLC
    /// thread, so it must not call back into libVLC.
    pub fn subscribe(&self, tx: Sender<EngineEvent>) {
        unsafe extern "C" fn on_event(ev: *const c_void, data: *mut c_void) {
            unsafe {
                let ty = *(ev as *const c_int);
                let Some(kind) = event::to_kind(ty) else { return };
                // libvlc_event_t: int type, void *p_obj, then the union, whose
                // first member is `float new_cache` for Buffering and
                // `libvlc_time_t new_time` for TimeChanged; for EsSelected it's
                // the track's type (0 audio, 1 video, 2 text) and its id, -1 for none.
                let union = (ev as *const u8).add(2 * size_of::<*const c_void>());
                let sub = &*(data as *const Subscription);
                if ty == event::BUFFERING {
                    sub.buffering.store((*(union as *const c_float)).to_bits(), Ordering::Relaxed);
                }
                if ty == event::ES_SELECTED
                    && let [2, id] = *(union as *const [c_int; 2])
                    && id >= 0
                {
                    sub.instance.reread_subtitle_files(sub.mp, id, || {
                        let generation = sub.generation.load(Ordering::Acquire);
                        let mut rechosen = sub.rechosen.lock().unwrap_or_else(|e| e.into_inner());
                        if rechosen.0 != generation {
                            *rechosen = (generation, Vec::new());
                        }
                        let first = !rechosen.1.contains(&id);
                        if first {
                            rechosen.1.push(id);
                        }
                        first
                    });
                }
                if let Some(tx) = sub.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    let _ = tx.send(EngineEvent {
                        kind,
                        generation: sub.generation.load(Ordering::Acquire),
                        at: Instant::now(),
                        cache: f32::from_bits(sub.buffering.load(Ordering::Relaxed)),
                        time: if ty == event::TIME_CHANGED { (*(union as *const i64) - sub.clock.ahead() / 1000).max(0) } else { -1 },
                        plays: ty == event::ES_SELECTED && {
                            let [track, id] = *(union as *const [c_int; 2]);
                            matches!(track, 0 | 1) && id >= 0
                        },
                    });
                }
            }
        }
        let sub = Box::into_raw(Box::new(Subscription {
            instance: self.instance.clone(),
            mp: self.mp,
            tx: Mutex::new(Some(tx)),
            buffering: self.buffering.clone(),
            clock: self.clock.clone(),
            generation: self.generation.clone(),
            rechosen: Mutex::default(),
        }));
        // Subscribed once per player, right after it's made.
        let previous = self.subscription.swap(sub, Ordering::AcqRel);
        debug_assert!(previous.is_null(), "a player subscribes once");
        unsafe {
            let em = (self.api.libvlc_media_player_event_manager)(self.mp);
            for &ty in event::ALL {
                (self.api.libvlc_event_attach)(em, ty, on_event, sub as *mut c_void);
            }
        }
    }

    /// Has what's open now count as failed, as an error of libVLC's does.
    pub fn fail(&self) {
        let sub = self.subscription.load(Ordering::Acquire);
        if let Some(sub) = unsafe { sub.as_ref() }
            && let Some(tx) = sub.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        {
            let _ = tx.send(EngineEvent { kind: EventKind::Error, generation: self.generation(), at: Instant::now(), cache: 0.0, time: -1, plays: false });
        }
    }

    /// Sets the native view libVLC draws into (an `NSView*` on macOS).
    #[cfg(target_os = "macos")]
    pub fn set_nsview(&self, view: *mut c_void) {
        unsafe { (self.api.libvlc_media_player_set_nsobject)(self.mp, view) }
    }

    /// Sets the window libVLC draws into (an `HWND` on Windows).
    #[cfg(windows)]
    pub fn set_hwnd(&self, hwnd: *mut c_void) {
        self.set_visual_window(hwnd);
        unsafe { (self.api.libvlc_media_player_set_hwnd)(self.mp, hwnd) }
    }

    #[cfg(any(target_os = "linux", test))]
    pub fn set_gtk_surface(&self, frames: std::sync::Arc<std::sync::Mutex<Option<PresentedFrame>>>) {
        // Attach once, before media can be opened. The output lives as long
        // as the player: it's freed after libVLC releases it (see `Drop`).
        let visible = Some(VideoSizes {
            mp: self.mp,
            get_media: self.api.libvlc_media_player_get_media,
            tracks_get: self.api.libvlc_media_tracks_get,
            tracks_release: self.api.libvlc_media_tracks_release,
            media_release: self.api.libvlc_media_release,
        });
        let output = Box::into_raw(Box::new(GtkOutput { frame: std::cell::UnsafeCell::new(None), frames, visible }));
        let old = self.gtk_output.swap(output, Ordering::AcqRel);
        assert!(old.is_null(), "a player's video output is set once");
        unsafe {
            (self.api.libvlc_video_set_callbacks)(self.mp, gtk_lock, None, Some(gtk_display), output.cast());
            (self.api.libvlc_video_set_format_callbacks)(self.mp, gtk_format, None);
        }
    }

    /// Identifies the media the player has: changes each time it opens one.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Whether a file plays along with everything: "--input-slave" on the
    /// command line, or VLC's setting, which can change at any time.
    fn plays_all_along(&self) -> bool {
        unsafe {
            let mut file = std::ptr::null_mut();
            // As libVLC looks it up for what it opens.
            (self.core.inherit_psz)(self.mp.cast(), c"input-slave".as_ptr(), VAR_STRING, &mut file);
            let set = !file.is_null() && *file != 0;
            (self.api.libvlc_free)(file.cast());
            set
        }
    }

    /// Opens a local path or a URL and starts playback. `options` are
    /// per-media libVLC options such as ":network-caching=1000"; unless
    /// `trusted`, libVLC ignores the unsafe ones (use for playlist files).
    /// `user_options`, which the user gave, are always trusted, and come
    /// after the others, so they win.
    pub fn open(&self, uri: &str, options: &[String], trusted: bool, user_options: &[String]) -> Result<(), String> {
        self.instance.opened.store(true, Ordering::Relaxed);
        self.buffering.store(0, Ordering::Relaxed);
        // Before the flag, so the last one's title isn't taken for this one's.
        let title = Arc::new(OnceLock::new());
        *self.title_alone.lock().unwrap_or_else(|e| e.into_inner()) = title.clone();
        let along = user_options.iter().any(|o| o.starts_with(":input-slave=")) || self.plays_all_along();
        self.along.store(along, Ordering::Release);
        // A video file on the web plays through the local cache, unless its
        // options set HTTP details (a referrer, say) only libVLC would send.
        let plain = options.iter().chain(user_options).all(|o| !crate::webcache::is_http_option(o));
        let cached = plain.then(|| crate::webcache::wrap(uri)).flatten();
        // An audio file on the web can be behind more redirects than libVLC follows.
        let followed = (plain && cached.is_none()).then(|| crate::webcache::follow(uri)).flatten();
        let location = cached.as_deref().or(followed.as_deref()).unwrap_or(uri);
        let c = if location.contains("://") { cstr(location) } else { path_cstr(location) };
        let visual = self.visual_start(location);
        unsafe {
            let media = if location.contains("://") {
                (self.api.libvlc_media_new_location)(self.inst, c.as_ptr())
            } else {
                (self.api.libvlc_media_new_path)(self.inst, c.as_ptr())
            };
            if media.is_null() {
                return Err(format!("could not open {}: {}", strip_credentials(uri), errmsg(&self.api)));
            }
            let flags = if trusted { OPTION_TRUSTED | OPTION_UNIQUE } else { OPTION_UNIQUE };
            // A connection to the cache that ends early (the network dropped
            // for longer than the cache waits) picks up where it was, rather
            // than reading as the end of the video.
            if cached.is_some() {
                let o = cstr(":http-reconnect");
                (self.api.libvlc_media_add_option_flag)(media, o.as_ptr(), OPTION_TRUSTED | OPTION_UNIQUE);
            }
            for opt in options {
                let o = cstr(opt);
                (self.api.libvlc_media_add_option_flag)(media, o.as_ptr(), flags);
            }
            for opt in user_options {
                let o = cstr(opt);
                (self.api.libvlc_media_add_option_flag)(media, o.as_ptr(), OPTION_TRUSTED | OPTION_UNIQUE);
            }
            let result = self.play_media(media, visual);
            (self.api.libvlc_media_release)(media);
            if result != 0 {
                return Err(format!("could not play {}: {}", strip_credentials(uri), errmsg(&self.api)));
            }
        }
        if along && !uri.contains("://") {
            let (instance, path) = (self.instance.clone(), uri.to_string());
            std::thread::spawn(move || {
                if let Some(t) = instance.parse(&path, 5000).ok().and_then(|meta| meta.title) {
                    let _ = title.set(t);
                }
            });
        }
        Ok(())
    }

    unsafe fn play_media(&self, media: *mut Media, visual: vlc_visual::Start) -> c_int {
        unsafe {
            // Attaching the video view gives the player its own "avcodec-hw",
            // which hides the configured one from decoders. An option on the
            // media comes before the player's.
            if self.software_decoding.load(Ordering::Relaxed) {
                let o = cstr(":avcodec-hw=none");
                (self.api.libvlc_media_add_option_flag)(media, o.as_ptr(), OPTION_TRUSTED | OPTION_UNIQUE);
            }
            self.free_visual_window(visual);
            self.refresh_chains();
            {
                let _closing = self.closing();
                (self.api.libvlc_media_player_set_media)(self.mp, media);
            }
            self.reset_visualisation(visual);
            self.stopped.store(false, Ordering::Release);
            self.generation.fetch_add(1, Ordering::AcqRel);
            *self.last_adjust.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.last_logo.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let volume = self.start_volume.load(Ordering::Relaxed);
            if volume >= 0 {
                (self.api.libvlc_audio_set_volume)(self.mp, volume.clamp(0, 200));
            }
            let result = (self.api.libvlc_media_player_play)(self.mp);
            if result != 0 {
                self.visual.switching.store(false, Ordering::Release);
            }
            result
        }
    }

    /// Calls `f` with the items the current media expanded into (each
    /// retained, so `f` must release them). Web pages handled by VLC's Lua
    /// scripts, and remote playlists, end without playing anything and
    /// leave the real streams as subitems.
    fn with_subitems<T>(&self, f: impl FnOnce(Vec<*mut Media>) -> T) -> T {
        unsafe {
            let mut subs = Vec::new();
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if !media.is_null() {
                let list = (self.api.libvlc_media_subitems)(media);
                (self.api.libvlc_media_release)(media);
                if !list.is_null() {
                    (self.api.libvlc_media_list_lock)(list);
                    for i in 0..(self.api.libvlc_media_list_count)(list) {
                        let sub = (self.api.libvlc_media_list_item_at_index)(list, i);
                        if !sub.is_null() {
                            subs.push(sub);
                        }
                    }
                    (self.api.libvlc_media_list_unlock)(list);
                    (self.api.libvlc_media_list_release)(list);
                }
            }
            f(subs)
        }
    }

    /// The locations and titles of what the current media expanded into.
    pub fn subitems(&self) -> Vec<(String, Option<String>)> {
        self.with_subitems(|subs| {
            subs.into_iter()
                .map(|sub| unsafe {
                    let raw = (self.api.libvlc_media_get_mrl)(sub);
                    let mrl = if raw.is_null() { String::new() } else { CStr::from_ptr(raw).to_string_lossy().into_owned() };
                    if !raw.is_null() {
                        (self.api.libvlc_free)(raw as *mut c_void);
                    }
                    let raw = (self.api.libvlc_media_get_meta)(sub, 0);
                    let title = (!raw.is_null()).then(|| CStr::from_ptr(raw).to_string_lossy().trim().to_string());
                    if !raw.is_null() {
                        (self.api.libvlc_free)(raw as *mut c_void);
                    }
                    (self.api.libvlc_media_release)(sub);
                    (mrl, title.filter(|t| !t.is_empty()))
                })
                .filter(|(mrl, _)| !mrl.is_empty())
                .collect()
        })
    }

    /// Plays the single item the current media expanded into, as is (with
    /// any options the script gave it). Returns whether there was one.
    pub fn play_subitem(&self) -> bool {
        self.with_subitems(|subs| unsafe {
            let result = match subs.as_slice() {
                [sub] => {
                    self.buffering.store(0, Ordering::Relaxed);
                    self.play_media(*sub, Default::default()) == 0
                }
                _ => false,
            };
            for sub in subs {
                (self.api.libvlc_media_release)(sub);
            }
            result
        })
    }

    pub fn set_pause(&self, pause: bool) {
        unsafe { (self.api.libvlc_media_player_set_pause)(self.mp, pause as c_int) }
    }

    /// Held while libVLC closes what's open.
    fn closing(&self) -> std::sync::RwLockWriteGuard<'_, ()> {
        self.closing.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.visual.switching.store(false, Ordering::Release);
        unsafe {
            let _closing = self.closing();
            (self.api.libvlc_media_player_stop)(self.mp);
            // Release the stopped player's reference to the last media object immediately.
            (self.api.libvlc_media_player_set_media)(self.mp, std::ptr::null_mut());
        }
        // Events from what was playing no longer count.
        self.generation.fetch_add(1, Ordering::AcqRel);
        *self.last_adjust.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.last_logo.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// How full the input cache is, 0–100. Drops after opening and seeking,
    /// and reaches 100 once libVLC has enough data to play.
    pub fn buffering(&self) -> f32 {
        f32::from_bits(self.buffering.load(Ordering::Relaxed))
    }

    pub fn state(&self) -> State {
        match unsafe { (self.api.libvlc_media_player_get_state)(self.mp) } {
            1 => State::Opening,
            2 => State::Buffering,
            3 => State::Playing,
            4 => State::Paused,
            // Between a video and a song: neither stopped nor idle.
            0 | 5 if self.visual.switching.load(Ordering::Acquire) => State::Opening,
            5 => State::Stopped,
            6 => State::Ended,
            7 => State::Error,
            _ if self.stopped.load(Ordering::Acquire) => State::Stopped,
            _ => State::Idle,
        }
    }

    /// Current time in milliseconds.
    pub fn time(&self) -> i64 {
        unsafe { (self.api.libvlc_media_player_get_time)(self.mp) }.max(0)
    }

    pub fn set_time(&self, ms: i64) {
        self.record_stop();
        unsafe { (self.api.libvlc_media_player_set_time)(self.mp, ms.max(0)) }
    }

    /// Duration in milliseconds (0 when unknown, e.g. live streams).
    pub fn length(&self) -> i64 {
        unsafe { (self.api.libvlc_media_player_get_length)(self.mp) }.max(0)
    }

    pub fn seekable(&self) -> bool {
        unsafe { (self.api.libvlc_media_player_is_seekable)(self.mp) != 0 }
    }

    /// Whether the media's own video is showing (a visualisation isn't).
    pub fn has_video(&self) -> bool {
        unsafe { (self.api.libvlc_media_player_has_vout)(self.mp) > 0 && !self.visual_output() }
    }

    /// The codecs, size and frame rate of what's playing.
    pub fn stream_info(&self) -> StreamInfo {
        let mut info = StreamInfo::default();
        unsafe {
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if media.is_null() {
                return info;
            }
            let mut tracks: *mut *mut MediaTrack = std::ptr::null_mut();
            let count = (self.api.libvlc_media_tracks_get)(media, &mut tracks);
            for i in 0..count as usize {
                let track = &**tracks.add(i);
                match track.kind {
                    0 if info.audio_codec.is_none() => info.audio_codec = Some(fourcc(track.codec)),
                    1 if info.video_codec.is_none() => {
                        info.video_codec = Some(fourcc(track.codec));
                        if !track.details.is_null() {
                            let video = &*(track.details as *const VideoTrack);
                            info.width = video.width;
                            info.height = video.height;
                            if video.frame_rate_den > 0 {
                                info.fps = video.frame_rate_num as f32 / video.frame_rate_den as f32;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if count > 0 {
                (self.api.libvlc_media_tracks_release)(tracks, count);
            }
            (self.api.libvlc_media_release)(media);
        }
        info
    }

    pub fn rate(&self) -> f32 {
        unsafe { (self.api.libvlc_media_player_get_rate)(self.mp) }
    }

    pub fn set_rate(&self, rate: f32) {
        unsafe { (self.api.libvlc_media_player_set_rate)(self.mp, rate.clamp(0.25, 4.0)) };
    }

    pub fn next_frame(&self) {
        unsafe { (self.api.libvlc_media_player_next_frame)(self.mp) }
    }

    /// Volume in percent (0–200).
    pub fn volume(&self) -> i32 {
        unsafe { (self.api.libvlc_audio_get_volume)(self.mp) }
    }

    pub fn set_volume(&self, volume: i32) {
        unsafe { (self.api.libvlc_audio_set_volume)(self.mp, volume.clamp(0, 200)) };
    }

    pub fn muted(&self) -> bool {
        unsafe { (self.api.libvlc_audio_get_mute)(self.mp) == 1 }
    }

    pub fn set_muted(&self, muted: bool) {
        unsafe { (self.api.libvlc_audio_set_mute)(self.mp, muted as c_int) }
    }

    fn tracks(&self, list: *mut TrackDescription) -> Vec<Track> {
        let mut tracks = Vec::new();
        let mut node = list;
        unsafe {
            while !node.is_null() {
                let name = if (*node).name.is_null() {
                    format!("Track {}", (*node).id)
                } else {
                    CStr::from_ptr((*node).name).to_string_lossy().into_owned()
                };
                tracks.push(Track { id: (*node).id, name });
                node = (*node).next;
            }
            if !list.is_null() {
                (self.api.libvlc_track_description_list_release)(list);
            }
        }
        tracks
    }

    pub fn audio_tracks(&self) -> Vec<Track> {
        self.tracks(unsafe { (self.api.libvlc_audio_get_track_description)(self.mp) })
    }

    pub fn audio_track(&self) -> i32 {
        unsafe { (self.api.libvlc_audio_get_track)(self.mp) }
    }

    pub fn set_audio_track(&self, id: i32) {
        unsafe { (self.api.libvlc_audio_set_track)(self.mp, id) };
        // libVLC takes an MP4 playing along for finished while none of its
        // tracks is on, and only a seek has it read again.
        if id >= 0 && self.along.load(Ordering::Relaxed) {
            self.set_time(self.time());
        }
    }

    pub fn subtitle_tracks(&self) -> Vec<Track> {
        self.tracks(unsafe { (self.api.libvlc_video_get_spu_description)(self.mp) })
    }

    pub fn subtitle_track(&self) -> i32 {
        unsafe { (self.api.libvlc_video_get_spu)(self.mp) }
    }

    pub fn set_subtitle_track(&self, id: i32) {
        unsafe { (self.api.libvlc_video_set_spu)(self.mp, id) };
    }

    /// Loads an external subtitle file or URL, selecting it if `select`.
    pub fn add_subtitle(&self, uri: &str, select: bool) -> Result<(), String> {
        let c = cstr(uri);
        match unsafe { (self.api.libvlc_media_player_add_slave)(self.mp, 0, c.as_ptr(), select) } {
            0 => Ok(()),
            _ => Err(format!("could not load subtitles from {}", strip_credentials(uri))),
        }
    }

    /// The subtitle files loaded with what's playing, as URIs: libVLC lists
    /// those it found and those added, without the ones it couldn't load.
    pub fn subtitle_files(&self) -> Vec<String> {
        let mut files = Vec::new();
        unsafe {
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if media.is_null() {
                return files;
            }
            let mut slaves: *mut *mut MediaSlave = std::ptr::null_mut();
            let count = (self.api.libvlc_media_slaves_get)(media, &mut slaves);
            for i in 0..count as usize {
                let slave = &**slaves.add(i);
                if slave.kind == 0 && !slave.uri.is_null() {
                    let uri = CStr::from_ptr(slave.uri).to_string_lossy();
                    if !delay::is_empty_file(&uri) {
                        files.push(uri.into_owned());
                    }
                }
            }
            if count > 0 {
                (self.api.libvlc_media_slaves_release)(slaves, count);
            }
            (self.api.libvlc_media_release)(media);
        }
        files
    }

    /// Has the picture play on when a delay is set (see `vlc_delay.rs`).
    fn follow_delays(&self) {
        let delays = self.delays.get_or_init(|| Box::new(delay::Delays::new(self.instance.clone(), self.clock.clone())));
        self.each_child("input", |input| delays.follow(input, self.generation()));
    }

    /// Audio delay in milliseconds.
    pub fn audio_delay(&self) -> i64 {
        (unsafe { (self.api.libvlc_audio_get_delay)(self.mp) }) / 1000
    }

    pub fn set_audio_delay(&self, ms: i64) {
        self.follow_delays();
        unsafe { (self.api.libvlc_audio_set_delay)(self.mp, ms.saturating_mul(1000)) };
    }

    /// Subtitle delay in milliseconds.
    pub fn subtitle_delay(&self) -> i64 {
        (unsafe { (self.api.libvlc_video_get_spu_delay)(self.mp) }) / 1000
    }

    pub fn set_subtitle_delay(&self, ms: i64) {
        self.follow_delays();
        unsafe { (self.api.libvlc_video_set_spu_delay)(self.mp, ms.saturating_mul(1000)) };
    }

    /// Forces an aspect ratio such as "16:9"; `None` restores the default.
    pub fn set_aspect_ratio(&self, ratio: Option<&str>) {
        let c = opt_cstr(ratio);
        let ptr = c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        unsafe { (self.api.libvlc_video_set_aspect_ratio)(self.mp, ptr) }
    }

    /// Crops to a ratio ("16:9") or geometry ("WxH+X+Y"); `None` removes the crop.
    pub fn set_crop(&self, geometry: Option<&str>) {
        let c = opt_cstr(geometry);
        let ptr = c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        unsafe { (self.api.libvlc_video_set_crop_geometry)(self.mp, ptr) }
    }

    /// Deinterlace mode such as "yadif"; `None` turns it off.
    pub fn set_deinterlace(&self, mode: Option<&str>) {
        let c = opt_cstr(mode);
        let ptr = c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        unsafe { (self.api.libvlc_video_set_deinterlace)(self.mp, ptr) }
    }

    /// Saves a snapshot of the current frame. `path` is a directory (VLC
    /// picks the name) or a file; `width` 0 keeps the video's size.
    pub fn snapshot(&self, path: &Path, width: u32) -> Result<(), String> {
        let c = cstr(&path.to_string_lossy());
        match unsafe { (self.api.libvlc_video_take_snapshot)(self.mp, 0, c.as_ptr(), width, 0) } {
            0 => Ok(()),
            _ => Err("could not take a snapshot".into()),
        }
    }

    /// Saves the current frame in the folder `dir` uncompressed, under the
    /// name a snapshot would get. libVLC's own call always writes a PNG,
    /// which takes one core most of the time a snapshot takes.
    pub fn snapshot_raw(&self, dir: &Path) {
        let Some(trigger) = self.core.var_trigger else { return };
        let dir = cstr(&dir.to_string_lossy());
        let taken = std::cell::Cell::new(false);
        self.each_child("video output", |vout| {
            if taken.replace(true) {
                return;
            }
            // What libvlc_video_take_snapshot does, with another format.
            self.set_var(vout, "snapshot-width", &Var::Int(0));
            self.set_var(vout, "snapshot-height", &Var::Int(0));
            self.set_var(vout, "snapshot-path", &Var::Str(&dir));
            self.set_var(vout, "snapshot-format", &Var::Str(c"ppm"));
            unsafe { trigger(vout, c"video-snapshot".as_ptr()) };
        });
    }

    /// Chapters of the current title (empty when the media has none).
    pub fn chapters(&self) -> Vec<Chapter> {
        let mut list: *mut *mut ChapterDescription = std::ptr::null_mut();
        unsafe {
            let n = (self.api.libvlc_media_player_get_full_chapter_descriptions)(self.mp, -1, &mut list);
            if n <= 0 || list.is_null() {
                return Vec::new();
            }
            let chapters = (0..n as usize)
                .map(|i| {
                    let c = &**list.add(i);
                    let name = if c.name.is_null() {
                        format!("Chapter {}", i + 1)
                    } else {
                        CStr::from_ptr(c.name).to_string_lossy().into_owned()
                    };
                    Chapter { start: c.time_offset, duration: c.duration, name }
                })
                .collect();
            (self.api.libvlc_chapter_descriptions_release)(list, n as c_uint);
            chapters
        }
    }

    /// Titles of the current media (DVD and Blu-ray titles; one for files).
    pub fn titles(&self) -> Vec<Title> {
        let mut list: *mut *mut TitleDescription = std::ptr::null_mut();
        unsafe {
            let n = (self.api.libvlc_media_player_get_full_title_descriptions)(self.mp, &mut list);
            if n <= 0 || list.is_null() {
                return Vec::new();
            }
            let titles = (0..n as usize)
                .map(|i| {
                    let t = &**list.add(i);
                    // libvlc_title_menu; 0x02 is libvlc_title_interactive.
                    let menu = t.flags & 0x01 != 0;
                    let name = if t.name.is_null() {
                        if menu { "Menu".to_string() } else { format!("Title {}", i + 1) }
                    } else {
                        CStr::from_ptr(t.name).to_string_lossy().into_owned()
                    };
                    Title { duration: t.duration, name, menu }
                })
                .collect();
            (self.api.libvlc_title_descriptions_release)(list, n as c_uint);
            titles
        }
    }

    /// Index of the current title, or -1.
    pub fn title(&self) -> i32 {
        unsafe { (self.api.libvlc_media_player_get_title)(self.mp) }
    }

    pub fn set_title(&self, index: i32) {
        self.record_stop();
        unsafe { (self.api.libvlc_media_player_set_title)(self.mp, index) }
    }

    /// Index of the current chapter, or -1.
    pub fn chapter(&self) -> i32 {
        unsafe { (self.api.libvlc_media_player_get_chapter)(self.mp) }
    }

    pub fn set_chapter(&self, index: i32) {
        self.record_stop();
        unsafe { (self.api.libvlc_media_player_set_chapter)(self.mp, index) }
    }

    /// Moves around a DVD or Blu-ray menu.
    pub fn navigate(&self, action: Navigate) {
        unsafe { (self.api.libvlc_media_player_navigate)(self.mp, action as c_uint) }
    }

}

impl Instance {
    /// Reads a local file's tags, embedded artwork and duration. Blocks for
    /// up to `timeout_ms`; doesn't touch playback.
    pub fn parse(&self, path: &str, timeout_ms: i32) -> Result<MediaMeta, String> {
        use std::time::{Duration, Instant};
        // libvlc_meta_t values.
        const TITLE: c_int = 0;
        const ARTIST: c_int = 1;
        const GENRE: c_int = 2;
        const ALBUM: c_int = 4;
        const TRACK_NUMBER: c_int = 5;
        const ALBUM_ARTIST: c_int = 23;
        const DISC_NUMBER: c_int = 24;
        const DATE: c_int = 8;
        const ARTWORK_URL: c_int = 15;
        const SEASON: c_int = 19;
        const EPISODE: c_int = 20;
        const SHOW_NAME: c_int = 21;
        // libvlc_media_fetch_local (parsing local files is implied).
        const FLAGS: c_int = 0x02;
        const PARSED_DONE: c_int = 4;

        let c = path_cstr(path);
        unsafe {
            let media = (self.api.libvlc_media_new_path)(self.inst, c.as_ptr());
            if media.is_null() {
                return Err(format!("could not open {path}"));
            }
            if (self.api.libvlc_media_parse_with_options)(media, FLAGS, timeout_ms) != 0 {
                (self.api.libvlc_media_release)(media);
                return Err(format!("could not parse {path}"));
            }
            let start = Instant::now();
            let limit = Duration::from_millis(timeout_ms as u64 + 500);
            let mut status = 0;
            while start.elapsed() < limit {
                status = (self.api.libvlc_media_get_parsed_status)(media);
                if status != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let meta = |ty: c_int| {
                let raw = (self.api.libvlc_media_get_meta)(media, ty);
                if raw.is_null() {
                    return None;
                }
                let s = CStr::from_ptr(raw).to_string_lossy().trim().to_string();
                (self.api.libvlc_free)(raw as *mut c_void);
                Some(s).filter(|s| !s.is_empty())
            };
            // "3/12" is track 3 of 12.
            let number = |ty: c_int| meta(ty).and_then(|s| s.split('/').next().and_then(|n| n.trim().parse::<u32>().ok()));
            let result = if status == PARSED_DONE {
                let artwork = meta(ARTWORK_URL)
                    .and_then(|url| crate::playlist_file::file_uri_path(&url))
                    .filter(|p| Path::new(p).is_file());
                Ok(MediaMeta {
                    title: meta(TITLE),
                    show: meta(SHOW_NAME),
                    season: number(SEASON),
                    episode: number(EPISODE),
                    date: meta(DATE),
                    artwork,
                    duration: (self.api.libvlc_media_get_duration)(media).max(0),
                    artist: meta(ARTIST),
                    album: meta(ALBUM),
                    album_artist: meta(ALBUM_ARTIST),
                    genre: meta(GENRE),
                    track: number(TRACK_NUMBER),
                    disc: number(DISC_NUMBER),
                })
            } else {
                Err(format!("could not parse {path}"))
            };
            (self.api.libvlc_media_release)(media);
            result
        }
    }
}

impl VlcEngine {
    /// The title reported by the current media (e.g. a stream's title).
    pub fn media_title(&self) -> Option<String> {
        // For what an address expands into too: libVLC plays the other file
        // along with that as well.
        if self.along.load(Ordering::Acquire) {
            return self.title_alone.lock().unwrap_or_else(|e| e.into_inner()).get().cloned();
        }
        unsafe {
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if media.is_null() {
                return None;
            }
            let raw = (self.api.libvlc_media_get_meta)(media, 0);
            (self.api.libvlc_media_release)(media);
            if raw.is_null() {
                return None;
            }
            let title = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.api.libvlc_free)(raw as *mut c_void);
            Some(crate::disc::name_of(&title).unwrap_or(title)).filter(|t| !t.trim().is_empty())
        }
    }
}

/// Browsing servers and folders, and finding servers on the local network.
impl Vlc {
    /// A media's location and title; missing ones come back empty.
    unsafe fn location_and_title(&self, media: *mut Media) -> (String, String) {
        unsafe {
            let take = |raw: *mut c_char| {
                if raw.is_null() {
                    return String::new();
                }
                let s = CStr::from_ptr(raw).to_string_lossy().trim().to_string();
                (self.api.libvlc_free)(raw as *mut c_void);
                s
            };
            (take((self.api.libvlc_media_get_mrl)(media)), take((self.api.libvlc_media_get_meta)(media, 0)))
        }
    }

    /// The media in `list` as (location, title, is a folder).
    unsafe fn list_entries(&self, list: *mut MediaList) -> Vec<(String, String, bool)> {
        // libvlc_media_type_t.
        const DIRECTORY: c_int = 2;
        let mut out = Vec::new();
        unsafe {
            (self.api.libvlc_media_list_lock)(list);
            for i in 0..(self.api.libvlc_media_list_count)(list) {
                let media = (self.api.libvlc_media_list_item_at_index)(list, i);
                if media.is_null() {
                    continue;
                }
                let (uri, title) = self.location_and_title(media);
                let dir = (self.api.libvlc_media_get_type)(media) == DIRECTORY;
                (self.api.libvlc_media_release)(media);
                if !uri.is_empty() {
                    out.push((uri, title, dir));
                }
            }
            (self.api.libvlc_media_list_unlock)(list);
        }
        out
    }

    /// Lists what's inside a folder on a server (`ftp://`, `sftp://`,
    /// `nfs://`, `upnp://`, and `smb://` where libVLC has it), or a local
    /// folder given as a `file://` URL. Blocks for up to `timeout_ms`;
    /// doesn't touch playback.
    pub fn browse(&self, url: &str, timeout_ms: i32) -> Result<Vec<BrowseEntry>, String> {
        use std::time::{Duration, Instant};
        // libvlc_media_parse_network.
        const FLAGS: c_int = 0x01;
        const PARSED_TIMEOUT: c_int = 3;
        const PARSED_DONE: c_int = 4;

        let c = cstr(url);
        unsafe {
            let media = (self.api.libvlc_media_new_location)(self.inst, c.as_ptr());
            if media.is_null() {
                return Err("That address couldn't be opened".into());
            }
            if (self.api.libvlc_media_parse_with_options)(media, FLAGS, timeout_ms) != 0 {
                (self.api.libvlc_media_release)(media);
                return Err("That address couldn't be opened".into());
            }
            let start = Instant::now();
            let limit = Duration::from_millis(timeout_ms as u64 + 500);
            let mut status = 0;
            while start.elapsed() < limit {
                status = (self.api.libvlc_media_get_parsed_status)(media);
                if status != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let list = (self.api.libvlc_media_subitems)(media);
            let entries = if list.is_null() {
                Vec::new()
            } else {
                let entries = self.list_entries(list);
                (self.api.libvlc_media_list_release)(list);
                entries
            };
            (self.api.libvlc_media_release)(media);
            if status != PARSED_DONE && entries.is_empty() {
                return Err(if status == PARSED_TIMEOUT || status == 0 {
                    "The server took too long to answer".to_string()
                } else {
                    "Couldn't open that folder. Check the address, and the user name and password if it needs them".to_string()
                });
            }
            Ok(entries
                .into_iter()
                .map(|(uri, title, dir)| {
                    // Without a title of its own, libVLC reports the location.
                    let name = if title.is_empty() || title.contains("://") { crate::playlist::title_for(&uri) } else { title };
                    BrowseEntry { uri, name, dir }
                })
                .collect())
        }
    }

    /// Starts looking for servers on the local network: Bonjour, UPnP, SAP
    /// and whatever else this libVLC has. Does nothing if already looking.
    /// Returns whether it is now.
    pub fn discovery_start(&self) -> bool {
        // libvlc_media_discoverer_lan.
        const LAN: c_int = 1;
        let mut running = self.discoverers.lock().unwrap_or_else(|e| e.into_inner());
        if !running.is_empty() {
            return true;
        }
        unsafe {
            let mut services: *mut *mut DiscovererDescription = std::ptr::null_mut();
            let count = (self.api.libvlc_media_discoverer_list_get)(self.inst, LAN, &mut services);
            if services.is_null() {
                return false;
            }
            for i in 0..count {
                let service = *services.add(i);
                if service.is_null() || (*service).name.is_null() {
                    continue;
                }
                let label = if (*service).longname.is_null() { (*service).name } else { (*service).longname };
                let label = CStr::from_ptr(label).to_string_lossy().into_owned();
                let discoverer = (self.api.libvlc_media_discoverer_new)(self.inst, (*service).name);
                if discoverer.is_null() {
                    continue;
                }
                if (self.api.libvlc_media_discoverer_start)(discoverer) == 0 {
                    running.push((label, discoverer as usize));
                } else {
                    (self.api.libvlc_media_discoverer_release)(discoverer);
                }
            }
            (self.api.libvlc_media_discoverer_list_release)(services, count);
        }
        !running.is_empty()
    }

    pub fn discovery_stop(&self) {
        let running = std::mem::take(&mut *self.discoverers.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, discoverer) in running {
            unsafe {
                (self.api.libvlc_media_discoverer_stop)(discoverer as *mut Discoverer);
                (self.api.libvlc_media_discoverer_release)(discoverer as *mut Discoverer);
            }
        }
    }

    /// What the running discoveries have found so far.
    pub fn discovered(&self) -> Vec<Found> {
        let running = self.discoverers.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = Vec::new();
        for (source, discoverer) in running.iter() {
            unsafe {
                let list = (self.api.libvlc_media_discoverer_media_list)(*discoverer as *mut Discoverer);
                if list.is_null() {
                    continue;
                }
                for (uri, title, dir) in self.list_entries(list) {
                    let name = if title.is_empty() { crate::playlist::title_for(&uri) } else { title };
                    if !found.iter().any(|f: &Found| f.uri == uri) {
                        found.push(Found { uri, name, dir, source: source.clone() });
                    }
                }
                (self.api.libvlc_media_list_release)(list);
            }
        }
        found
    }
}

/// Video tracks, stereo mode, equaliser, video effects, zoom, teletext,
/// media information and statistics.
impl Vlc {
    pub fn video_tracks(&self) -> Vec<Track> {
        self.tracks(unsafe { (self.api.libvlc_video_get_track_description)(self.mp) })
    }

    pub fn video_track(&self) -> i32 {
        unsafe { (self.api.libvlc_video_get_track)(self.mp) }
    }

    pub fn set_video_track(&self, id: i32) {
        unsafe { (self.api.libvlc_video_set_track)(self.mp, id) };
        // Paused, libVLC doesn't decode the new track, so no picture shows
        // until playback resumes. A seek to where it is shows one.
        let at = unsafe { (self.api.libvlc_media_player_get_time)(self.mp) };
        if id >= 0 && at >= 0 && self.seekable() && self.state() == State::Paused {
            self.set_time(at);
        }
    }

    /// Sets the stereo mode code (see [`crate::effects::StereoMode`]).
    /// Fails while there's no audio output, i.e. nothing is playing.
    pub fn set_stereo_mode(&self, code: i32) -> bool {
        unsafe { (self.api.libvlc_audio_set_channel)(self.mp, code) == 0 }
    }

    pub fn stereo_mode(&self) -> i32 {
        unsafe { (self.api.libvlc_audio_get_channel)(self.mp) }
    }

    /// The equaliser presets' names, in libVLC's order.
    pub fn equalizer_presets(&self) -> Vec<String> {
        unsafe {
            (0..(self.api.libvlc_audio_equalizer_get_preset_count)())
                .map(|i| {
                    let name = (self.api.libvlc_audio_equalizer_get_preset_name)(i);
                    if name.is_null() { format!("Preset {}", i + 1) } else { CStr::from_ptr(name).to_string_lossy().into_owned() }
                })
                .collect()
        }
    }

    /// Each equaliser band's centre frequency, in Hz.
    pub fn equalizer_bands(&self) -> Vec<f32> {
        unsafe { (0..(self.api.libvlc_audio_equalizer_get_band_count)()).map(|i| (self.api.libvlc_audio_equalizer_get_band_frequency)(i)).collect() }
    }

    /// A preset's preamp and band values in dB, or `None` if there's no such preset.
    pub fn equalizer_preset(&self, index: u32) -> Option<(f32, Vec<f32>)> {
        unsafe {
            let eq = (self.api.libvlc_audio_equalizer_new_from_preset)(index);
            if eq.is_null() {
                return None;
            }
            let preamp = (self.api.libvlc_audio_equalizer_get_preamp)(eq);
            let bands = (0..(self.api.libvlc_audio_equalizer_get_band_count)())
                .map(|i| (self.api.libvlc_audio_equalizer_get_amp_at_index)(eq, i))
                .collect();
            (self.api.libvlc_audio_equalizer_release)(eq);
            Some((preamp, bands))
        }
    }

    /// Turns the equaliser on with these values (dB), or off with `None`.
    /// The player keeps them for every media it plays after this.
    pub fn set_equalizer(&self, values: Option<(f32, &[f32])>) {
        unsafe {
            let Some((preamp, bands)) = values else {
                (self.api.libvlc_media_player_set_equalizer)(self.mp, std::ptr::null_mut());
                return;
            };
            let eq = (self.api.libvlc_audio_equalizer_new)();
            if eq.is_null() {
                return;
            }
            (self.api.libvlc_audio_equalizer_set_preamp)(eq, preamp);
            for (i, &amp) in bands.iter().enumerate() {
                (self.api.libvlc_audio_equalizer_set_amp_at_index)(eq, amp, i as c_uint);
            }
            // libVLC copies the values, so the equaliser can go now.
            (self.api.libvlc_media_player_set_equalizer)(self.mp, eq);
            (self.api.libvlc_audio_equalizer_release)(eq);
        }
    }

    /// Applies colour adjustments, live. Values go first, so the filter
    /// starts with them rather than flashing its defaults.
    pub fn set_adjust(&self, adjust: &crate::effects::Adjust) {
        // libvlc_video_adjust_option_t.
        const ENABLE: c_uint = 0;
        const CONTRAST: c_uint = 1;
        const BRIGHTNESS: c_uint = 2;
        const HUE: c_uint = 3;
        const SATURATION: c_uint = 4;
        const GAMMA: c_uint = 5;
        let prev = {
            let mut last = self.last_adjust.lock().unwrap_or_else(|e| e.into_inner());
            let prev = last.clone();
            if prev.as_ref() == Some(adjust) {
                return;
            }
            *last = Some(adjust.clone());
            prev
        };
        unsafe {
            let set = |opt, v: f32| (self.api.libvlc_video_set_adjust_float)(self.mp, opt, v);
            match prev {
                Some(p) => {
                    if p.contrast != adjust.contrast { set(CONTRAST, adjust.contrast); }
                    if p.brightness != adjust.brightness { set(BRIGHTNESS, adjust.brightness); }
                    if p.hue != adjust.hue { set(HUE, adjust.hue); }
                    if p.saturation != adjust.saturation { set(SATURATION, adjust.saturation); }
                    if p.gamma != adjust.gamma { set(GAMMA, adjust.gamma); }
                    if p.enabled != adjust.enabled {
                        (self.api.libvlc_video_set_adjust_int)(self.mp, ENABLE, adjust.enabled as c_int);
                    }
                }
                None => {
                    set(CONTRAST, adjust.contrast);
                    set(BRIGHTNESS, adjust.brightness);
                    set(HUE, adjust.hue);
                    set(SATURATION, adjust.saturation);
                    set(GAMMA, adjust.gamma);
                    (self.api.libvlc_video_set_adjust_int)(self.mp, ENABLE, adjust.enabled as c_int);
                }
            }
        }
    }

    pub fn set_logo(&self, logo: &crate::effects::Logo) {
        // libvlc_video_logo_option_t.
        const ENABLE: c_uint = 0;
        const FILE: c_uint = 1;
        const OPACITY: c_uint = 6;
        const POSITION: c_uint = 7;
        let prev = {
            let mut last = self.last_logo.lock().unwrap_or_else(|e| e.into_inner());
            let prev = last.clone();
            if prev.as_ref() == Some(logo) {
                return;
            }
            *last = Some(logo.clone());
            prev
        };
        let active = logo.enabled && !logo.file.is_empty();
        unsafe {
            match prev {
                Some(p) => {
                    let prev_active = p.enabled && !p.file.is_empty();
                    if p.file != logo.file || (!prev_active && active) {
                        let file = cstr(&logo.file);
                        (self.api.libvlc_video_set_logo_string)(self.mp, FILE, file.as_ptr());
                    }
                    if p.opacity != logo.opacity {
                        (self.api.libvlc_video_set_logo_int)(self.mp, OPACITY, logo.opacity);
                    }
                    if p.position != logo.position {
                        (self.api.libvlc_video_set_logo_int)(self.mp, POSITION, logo.position);
                    }
                    if prev_active != active {
                        (self.api.libvlc_video_set_logo_int)(self.mp, ENABLE, active as c_int);
                    }
                }
                None => {
                    let file = cstr(&logo.file);
                    (self.api.libvlc_video_set_logo_string)(self.mp, FILE, file.as_ptr());
                    (self.api.libvlc_video_set_logo_int)(self.mp, OPACITY, logo.opacity);
                    (self.api.libvlc_video_set_logo_int)(self.mp, POSITION, logo.position);
                    (self.api.libvlc_video_set_logo_int)(self.mp, ENABLE, active as c_int);
                }
            }
        }
    }

    pub fn set_marquee(&self, marquee: &crate::effects::Marquee) {
        // libvlc_video_marquee_option_t.
        const ENABLE: c_uint = 0;
        const TEXT: c_uint = 1;
        const COLOR: c_uint = 2;
        const OPACITY: c_uint = 3;
        const POSITION: c_uint = 4;
        const SIZE: c_uint = 6;
        const TIMEOUT: c_uint = 7;
        let text = cstr(&marquee.text);
        unsafe {
            let set = |opt, v: i32| (self.api.libvlc_video_set_marquee_int)(self.mp, opt, v);
            (self.api.libvlc_video_set_marquee_string)(self.mp, TEXT, text.as_ptr());
            set(COLOR, marquee.color);
            set(OPACITY, marquee.opacity);
            set(POSITION, marquee.position);
            set(SIZE, marquee.size);
            set(TIMEOUT, marquee.timeout);
            set(ENABLE, (marquee.enabled && !marquee.text.trim().is_empty()) as c_int);
        }
    }

    /// Zooms the video: 0 fits the window, 1 shows it at its own size.
    pub fn set_zoom(&self, factor: f32) {
        unsafe { (self.api.libvlc_video_set_scale)(self.mp, factor.max(0.0)) }
    }

    /// Shows a teletext page (1–999, 100 being the index), sends a
    /// coloured key (libvlc_teletext_key_t), or with 0 turns teletext off.
    pub fn set_teletext(&self, page: i32) {
        unsafe { (self.api.libvlc_video_set_teletext)(self.mp, page) }
    }

    /// Calls `f` with the current media and its tracks; `None` with no media.
    fn with_tracks<T>(&self, f: impl FnOnce(*mut Media, &[&MediaTrack]) -> T) -> Option<T> {
        unsafe {
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if media.is_null() {
                return None;
            }
            let result = self.with_tracks_of(media, |tracks| f(media, tracks));
            (self.api.libvlc_media_release)(media);
            Some(result)
        }
    }

    unsafe fn with_tracks_of<T>(&self, media: *mut Media, f: impl FnOnce(&[&MediaTrack]) -> T) -> T {
        unsafe {
            let mut list: *mut *mut MediaTrack = std::ptr::null_mut();
            let count = (self.api.libvlc_media_tracks_get)(media, &mut list);
            let tracks: Vec<&MediaTrack> = (0..count as usize).map(|i| &**list.add(i)).collect();
            let result = f(&tracks);
            if count > 0 {
                (self.api.libvlc_media_tracks_release)(list, count);
            }
            result
        }
    }

    /// The ids, as in [`Vlc::subtitle_tracks`], of the subtitle tracks that hold teletext.
    pub fn teletext_tracks(&self) -> Vec<i32> {
        let text: Vec<(i32, bool)> = self
            .with_tracks(|_, tracks| tracks.iter().filter(|t| t.kind == 2).map(|t| (t.id, is_teletext(t.codec))).collect())
            .unwrap_or_default();
        let listed: Vec<i32> = self.subtitle_tracks().into_iter().map(|t| t.id).filter(|&id| id >= 0).collect();
        teletext_ids(&text, &listed)
    }

    /// Whether a teletext track is selected. (libVLC can't say which page is
    /// on screen: libvlc_video_get_teletext is only the page asked for last.)
    pub fn teletext_on(&self) -> bool {
        self.teletext_tracks().contains(&self.subtitle_track())
    }

    /// Tags and per-track codec details of what's playing.
    pub fn media_info(&self) -> Option<MediaInfo> {
        let text = |p: *mut c_char| unsafe {
            (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().trim().to_string()).filter(|s| !s.is_empty())
        };
        self.with_tracks(|media, tracks| unsafe {
            let mut info = MediaInfo::default();
            let mrl = (self.api.libvlc_media_get_mrl)(media);
            info.location = text(mrl).map(|l| crate::webcache::original(&l).unwrap_or(l)).unwrap_or_default();
            if !mrl.is_null() {
                (self.api.libvlc_free)(mrl as *mut c_void);
            }
            for (i, name) in META_FIELDS.iter().enumerate() {
                let raw = (self.api.libvlc_media_get_meta)(media, i as c_int);
                if let Some(value) = text(raw) {
                    info.meta.push((name, value));
                }
                if !raw.is_null() {
                    (self.api.libvlc_free)(raw as *mut c_void);
                }
            }
            info.tracks = tracks.iter().map(|t| self.track_info(t)).collect();
            info
        })
    }

    fn track_info(&self, t: &MediaTrack) -> TrackInfo {
        let text = |p: *mut c_char| unsafe {
            (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().trim().to_string()).filter(|s| !s.is_empty())
        };
        unsafe {
            let codec_name = (self.api.libvlc_media_get_codec_description)(t.kind, t.codec);
            let mut track = TrackInfo {
                kind: match t.kind {
                    0 => "audio",
                    1 => "video",
                    2 => "text",
                    _ => "unknown",
                },
                id: t.id,
                codec: fourcc(t.codec),
                codec_name: (!codec_name.is_null()).then(|| CStr::from_ptr(codec_name).to_string_lossy().into_owned()).filter(|s| !s.is_empty()),
                language: text(t.language),
                description: text(t.description),
                bitrate: t.bitrate,
                ..Default::default()
            };
            if !t.details.is_null() {
                match t.kind {
                    0 => {
                        let a = &*(t.details as *const AudioTrack);
                        (track.channels, track.rate) = (a.channels, a.rate);
                    }
                    1 => {
                        let v = &*(t.details as *const VideoTrack);
                        (track.width, track.height) = (v.width, v.height);
                        if v.frame_rate_den > 0 {
                            track.fps = v.frame_rate_num as f32 / v.frame_rate_den as f32;
                        }
                        if v.sar_num > 0 && v.sar_den > 0 {
                            track.sar = Some(format!("{}:{}", v.sar_num, v.sar_den));
                        }
                    }
                    2 => track.encoding = text((*(t.details as *const SubtitleTrack)).encoding),
                    _ => {}
                }
            }
            track
        }
    }

    /// The length in ms (0 when unknown) and tracks of a file or URL that
    /// isn't playing. A device or a page is opened to look, so not for those.
    /// Gives up as soon as `stop` says so.
    pub fn inspect(&self, uri: &str, options: &[String], timeout_ms: i32, stop: &dyn Fn() -> bool) -> Result<(i64, Vec<TrackInfo>), String> {
        // libvlc_media_parse_network, and libvlc_media_parsed_status_done.
        const NETWORK: c_int = 0x01;
        const DONE: c_int = 4;
        let remote = uri.contains("://");
        let c = if remote { cstr(uri) } else { path_cstr(uri) };
        unsafe {
            let media = if remote { (self.api.libvlc_media_new_location)(self.inst, c.as_ptr()) } else { (self.api.libvlc_media_new_path)(self.inst, c.as_ptr()) };
            if media.is_null() {
                return Err(format!("could not open {}", strip_credentials(uri)));
            }
            for opt in options {
                (self.api.libvlc_media_add_option_flag)(media, cstr(opt).as_ptr(), OPTION_TRUSTED | OPTION_UNIQUE);
            }
            let mut status = 0;
            if (self.api.libvlc_media_parse_with_options)(media, NETWORK, timeout_ms) == 0 {
                let end = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64 + 500);
                while status == 0 && std::time::Instant::now() < end {
                    if stop() {
                        (self.api.libvlc_media_parse_stop)(media);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    status = (self.api.libvlc_media_get_parsed_status)(media);
                }
            }
            let tracks = self.with_tracks_of(media, |tracks| tracks.iter().map(|t| self.track_info(t)).collect::<Vec<_>>());
            let length = (self.api.libvlc_media_get_duration)(media).max(0);
            (self.api.libvlc_media_release)(media);
            if status == DONE { Ok((length, tracks)) } else { Err(format!("could not read {}", strip_credentials(uri))) }
        }
    }

    /// Playback statistics of what's playing.
    pub fn stats(&self) -> Option<Stats> {
        unsafe {
            let media = (self.api.libvlc_media_player_get_media)(self.mp);
            if media.is_null() {
                return None;
            }
            let mut s = MediaStats::default();
            let ok = (self.api.libvlc_media_get_stats)(media, &mut s) != 0;
            (self.api.libvlc_media_release)(media);
            ok.then(|| Stats {
                read_bytes: s.read_bytes as i64,
                input_bitrate: kbps(s.input_bitrate),
                demux_read_bytes: s.demux_read_bytes as i64,
                demux_bitrate: kbps(s.demux_bitrate),
                demux_corrupted: s.demux_corrupted as i64,
                demux_discontinuity: s.demux_discontinuity as i64,
                decoded_video: s.decoded_video as i64,
                decoded_audio: s.decoded_audio as i64,
                displayed_pictures: s.displayed_pictures as i64,
                lost_pictures: s.lost_pictures as i64,
                played_abuffers: s.played_abuffers as i64,
                lost_abuffers: s.lost_abuffers as i64,
            })
        }
    }
}

/// Video and audio filters beyond what libVLC's API offers. libVLC 3's
/// media player is a VLC object, and its audio output and video outputs
/// are its children, so filters are set the way libVLC sets its own
/// (adjust, logo, equaliser): as variables on the player, which new outputs
/// inherit, and on the outputs that exist, which apply them at once.
impl Instance {
    /// Sets an object variable, creating it if the object doesn't have it.
    fn set_var(&self, obj: *mut c_void, name: &str, value: &Var) {
        let n = cstr(name);
        let (ty, bits) = match value {
            Var::Int(v) => (VAR_INTEGER, *v),
            Var::Float(v) => (VAR_FLOAT, v.to_bits() as i64),
            Var::Bool(v) => (VAR_BOOL, *v as i64),
            Var::Str(v) => (VAR_STRING, v.as_ptr() as i64),
            // Two int32_t in the union, x first; every platform here is little-endian.
            Var::Coords(x, y) => (VAR_COORDS, *x as u32 as i64 | (*y as i64) << 32),
        };
        unsafe {
            if (self.core.var_type)(obj, n.as_ptr()) == 0 {
                (self.core.var_create)(obj, n.as_ptr(), ty);
            }
            (self.core.var_set)(obj, n.as_ptr(), ty, bits);
        }
    }

    fn each_child_of(&self, parent: *mut c_void, kind: &str, f: impl Fn(*mut c_void)) {
        unsafe {
            let list = (self.core.list_children)(parent);
            if list.is_null() {
                return;
            }
            for i in 0..(*list).count.max(0) as usize {
                let obj = *(*list).values.add(i);
                // vlc_object_t starts with `const char *object_type`.
                let ty = *(obj as *const *const c_char);
                if !ty.is_null() && CStr::from_ptr(ty).to_bytes() == kind.as_bytes() {
                    f(obj);
                }
            }
            (self.core.list_release)(list);
        }
    }

    /// Shows the line being spoken when subtitle track `id` is turned on or a
    /// file is added, by having the subtitle files read again from seven
    /// seconds back (lines are rarely up for longer). Only they go back: the
    /// picture and sound play on. libVLC itself sends a track just what comes
    /// next, and a new file from its start: too many lines at once, so it
    /// drops the current one. A track inside the video can't be read again
    /// by itself, so its next line is the first to show. While paused
    /// nothing is read: the line shows once playback goes on.
    ///
    /// Only for the thread that reads them, which is the one to report the choice.
    /// `first`: whether the track hasn't been chosen again yet, which is
    /// reported here too, so that it can't go on without end.
    fn reread_subtitle_files(&self, mp: *mut Player, id: c_int, first: impl Fn() -> bool) {
        let Some((control, name)) = self.core.reread else { return };
        self.each_child_of(mp, "input", |input| {
            let mut now = 0;
            unsafe { (self.core.var_get)(input, c"time".as_ptr(), VAR_INTEGER, &mut now) };
            if now <= 0 {
                return;
            }
            let reread = |demux| unsafe {
                let kind = name(demux);
                if kind.is_null() {
                    // Chosen by its language while still being opened: again once it's open.
                    if first() {
                        self.set_var(input, "spu-es", &Var::Int(-1));
                        self.set_var(input, "spu-es", &Var::Int(id as i64));
                    }
                } else if matches!(CStr::from_ptr(kind).to_bytes(), b"subtitle" | b"webvtt" | b"ttml") {
                    // The time in µs, precisely.
                    const SET_TIME: c_int = 0x304;
                    demux_control(control, demux, SET_TIME, [(now - 7_000_000).max(0), 1]);
                }
                (self.api.libvlc_free)(kind.cast());
            };
            self.each_child_of(input, "input source", |source| self.each_child_of(source, "demux", reread));
        });
    }
}

type DemuxControl = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;

/// demux_vaControl(demux, `what`, up to two arguments). Rust can't make a
/// va_list, so this is one as each platform's calling convention has it: a
/// pointer to the arguments, or a struct that says they're all on the stack,
/// which C updates as it takes them.
unsafe fn demux_control(control: DemuxControl, demux: *mut c_void, what: c_int, mut args: [i64; 2]) -> c_int {
    let at = args.as_mut_ptr() as u64;
    let mut list: [u64; 4] = if cfg!(target_arch = "x86_64") { [48 | 176 << 32, at, 0, 0] } else { [at, 0, 0, 0] };
    let plain = cfg!(any(windows, all(target_vendor = "apple", target_arch = "aarch64")));
    unsafe { control(demux, what, if plain { args.as_mut_ptr().cast() } else { list.as_mut_ptr().cast() }) }
}

impl Vlc {
    /// Calls `f` with each of the player's child objects of `kind`
    /// ("audio output", "video output" or "input"), held for the call.
    fn each_child(&self, kind: &str, f: impl Fn(*mut c_void)) {
        self.each_child_of(self.mp, kind, f);
    }

    /// Whether this libVLC comes with the plugins that record. Yes, if it
    /// can't be asked. They're named after their files or without the prefix.
    fn has_recorder(&self) -> bool {
        self.core.options.as_ref().is_none_or(|api| {
            api.has_plugin(&[c"record", c"stream_out_record"], c"sout stream") && api.has_plugin(&[c"file", c"access_output_file"], c"sout access")
        })
    }

    /// Records what's playing, as VLC's Record button does; see [`Engine::record_start`].
    pub fn record_start(&self, dir: &Path) -> Result<Arc<Recording>, String> {
        // INPUT_EVENT_DEAD, _ES and _RECORD, sent as "intf-event".
        const DEAD: i64 = 1;
        const TRACK: i64 = 8;
        const RECORD: i64 = 10;
        unsafe extern "C" fn on_input(input: *mut c_void, _: *const c_char, _: i64, event: i64, data: *mut c_void) -> c_int {
            // vlc_value_t is a union, and only its int is set.
            let event = event as i32 as i64;
            if event == DEAD || event == RECORD || event == TRACK {
                // SAFETY: the slot outlives the player, and so its inputs.
                let slot = unsafe { &*(data as *const RecordSlot) };
                let mut on = 0;
                if event != DEAD {
                    unsafe { (slot.instance.core.var_get)(input, c"record".as_ptr(), VAR_BOOL, &mut on) };
                }
                if on & 0xff != 0 {
                    slot.begin_subtitles(input);
                } else if event != TRACK {
                    slot.forget_begun();
                }
                if event == TRACK {
                    return 0;
                }
                if let Some(recording) = slot.recording.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    recording.report(on & 0xff != 0);
                }
            }
            0
        }
        if !self.has_recorder() {
            return Err(NO_RECORDER.into());
        }
        let slot = *self.record_slot.get_or_init(|| {
            Box::into_raw(Box::new(RecordSlot { instance: self.instance.clone(), recording: Mutex::default(), begun: Mutex::default() })) as usize
        }) as *mut RecordSlot;
        let recording = Arc::<Recording>::default();
        let path = cstr(&dir.to_string_lossy());
        let mut added = self.record_input.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.generation();
        let new = *added != Some(generation);
        let found = std::cell::Cell::new(false);
        self.each_child("input", |input| {
            if found.replace(true) {
                return;
            }
            // SAFETY: freed only in `drop`, after the player's inputs are gone.
            *unsafe { &*slot }.recording.lock().unwrap_or_else(|e| e.into_inner()) = Some(recording.clone());
            unsafe { &*slot }.forget_begun();
            if new {
                unsafe { (self.core.var_add_callback)(input, c"intf-event".as_ptr(), on_input, slot as *mut c_void) };
            }
            self.set_var(input, "input-record-path", &Var::Str(&path));
            self.set_var(input, "record", &Var::Bool(true));
        });
        if !found.get() {
            return Err("nothing is playing".into());
        }
        *added = Some(generation);
        self.recording.store(true, Ordering::Release);
        Ok(recording)
    }

    /// Ends a recording, if there is one. libVLC does what it's asked in
    /// order, so a seek right after this comes once the file is complete
    /// (it ignores seeks while it records).
    pub fn record_stop(&self) {
        if self.recording.swap(false, Ordering::AcqRel) {
            self.each_child("input", |input| self.set_var(input, "record", &Var::Bool(false)));
        }
    }

    /// Points at the pixel `(x, y)` of the video, and with `click` clicks
    /// it. What plays a DVD or Blu-ray follows these two variables of the
    /// video output, which VLC's own window sets when the mouse is over it
    /// (vout_SendDisplayEventMouse). ReVLC's web view covers that window, so
    /// libVLC never sees the mouse, and its public API has no call for this.
    pub fn menu_pointer(&self, x: i32, y: i32, click: bool) {
        self.each_child("video output", |vout| {
            self.set_var(vout, "mouse-moved", &Var::Coords(x, y));
            if click {
                self.set_var(vout, "mouse-clicked", &Var::Coords(x, y));
            }
        });
    }

    /// The shape of the video track that's playing.
    pub fn source(&self) -> Option<Source> {
        let current = self.video_track();
        self.with_tracks(|_, tracks| {
            // SAFETY: a video track's details are a libvlc_video_track_t.
            let video = |t: &&MediaTrack| (t.kind == 1 && !t.details.is_null()).then(|| (t.id, unsafe { &*(t.details as *const VideoTrack) }));
            let sized: Vec<_> = tracks.iter().filter_map(video).filter(|(_, v)| v.width > 0 && v.height > 0).collect();
            let (_, v) = sized.iter().find(|(id, _)| *id == current).or(sized.first())?;
            let sar = if v.sar_num > 0 && v.sar_den > 0 { v.sar_num as f64 / v.sar_den as f64 } else { 1.0 };
            Some(Source { width: v.width, height: v.height, sar, orientation: v.orientation })
        })
        .flatten()
    }

    /// Sets the "video-filter" chain, like "transform{type=90}:sharpen".
    /// Skips re-setting when the chain string is identical to avoid tearing
    /// down and rebuilding active libVLC video filters on every slider tick.
    pub fn set_video_filters(&self, chain: &str) {
        let Some(c) = self.set_chain_if_changed("video-filter", chain) else { return };
        self.set_var(self.mp, "video-filter", &Var::Str(&c));
        self.each_child("video output", |vout| self.set_var(vout, "video-filter", &Var::Str(&c)));
    }

    /// Updates the remembered chain and returns `Some(CString)` only when the
    /// effective `full` string changed from what was last applied.
    fn set_chain_if_changed(&self, option: &'static str, chain: &str) -> Option<CString> {
        let full = options::with_base_chain(option, chain);
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        if chains.get(option).is_some_and(|prev| prev.full == full) {
            return None;
        }
        let c = cstr(&full);
        chains.insert(option, SetChain { own: chain.to_string(), full });
        Some(c)
    }

    /// ReVLC's own `chain` for `option` with the user's filters from
    /// Advanced in front, remembered for [`Self::refresh_chains`].
    fn set_chain(&self, option: &'static str, chain: &str) -> CString {
        let full = options::with_base_chain(option, chain);
        let c = cstr(&full);
        self.chains.lock().unwrap_or_else(|e| e.into_inner()).insert(option, SetChain { own: chain.to_string(), full });
        c
    }

    /// Takes up filters changed under Advanced since the chains were set:
    /// the player's own chains would hide them from the next video.
    fn refresh_chains(&self) {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        for (option, set) in chains.iter_mut() {
            let full = options::with_base_chain(option, &set.own);
            if full != set.full {
                let c = cstr(&full);
                self.set_var(self.mp, option, &Var::Str(&c));
                // The last video's outputs can be used again for the next.
                for output in ["video output", "audio output"] {
                    self.each_child(output, |o| self.set_var(o, option, &Var::Str(&c)));
                }
                set.full = full;
            }
        }
    }

    /// Sets the audio filters' settings, then the "audio-filter" chain. Most
    /// filters follow setting changes as they play; with `restart` the
    /// chain is rebuilt so they all start again from the settings.
    pub fn set_audio_filters(&self, chain: &str, params: &[crate::effects::AudioParam], restart: bool) {
        let c = self.set_chain("audio-filter", chain);
        let empty = cstr("");
        let apply = |obj: *mut c_void| {
            for p in params {
                let value = if p.int { Var::Int(p.value.round() as i64) } else { Var::Float(p.value) };
                self.set_var(obj, p.name, &value);
            }
            if restart {
                self.set_var(obj, "audio-filter", &Var::Str(&empty));
            }
            self.set_var(obj, "audio-filter", &Var::Str(&c));
        };
        apply(self.mp);
        self.each_child("audio output", apply);
    }
}

fn put_config(core: &CoreApi, inst: *mut Inst, name: &str, value: &ConfigValue) {
    let n = cstr(name);
    unsafe {
        // libvlc_instance_t starts with a pointer to libVLC's root object.
        // True of every libVLC 3, which `Vlc::load` insists on.
        let obj = *(inst as *mut *mut c_void);
        match value {
            ConfigValue::Int(v) => (core.put_int)(obj, n.as_ptr(), *v),
            ConfigValue::Bool(v) => (core.put_int)(obj, n.as_ptr(), *v as i64),
            ConfigValue::Str(v) => {
                let c = cstr(v);
                (core.put_psz)(obj, n.as_ptr(), c.as_ptr())
            }
        }
    }
}

/// Zeroed memory aligned the way libVLC wants picture planes.
struct FrameBuf {
    ptr: *mut u8,
    layout: std::alloc::Layout,
}

impl FrameBuf {
    const ALIGN: usize = 32;

    fn new(len: usize) -> Option<Self> {
        let layout = std::alloc::Layout::from_size_align(len, Self::ALIGN).ok().filter(|l| l.size() > 0)?;
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        // Lazily: a FrameBuf made from a null pointer would free it when dropped.
        (!ptr.is_null()).then(|| Self { ptr, layout })
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.layout.size()) }
    }
}

impl Drop for VlcEngine {
    fn drop(&mut self) {
        unsafe {
            // Stops it and waits for its threads, so no event is sent after this.
            (self.api.libvlc_media_player_release)(self.mp);
            let sub = *self.subscription.get_mut();
            if !sub.is_null() {
                drop(Box::from_raw(sub));
            }
            if let Some(slot) = self.record_slot.take() {
                drop(Box::from_raw(slot as *mut RecordSlot));
            }
            // Its video thread has stopped, so nothing draws with it now.
            #[cfg(any(target_os = "linux", test))]
            {
                let output = *self.gtk_output.get_mut();
                if !output.is_null() {
                    drop(Box::from_raw(output));
                }
            }
        }
    }
}

impl Drop for FrameBuf {
    fn drop(&mut self) {
        unsafe { std::alloc::dealloc(self.ptr, self.layout) }
    }
}

/// A frame captured by [`Vlc::thumbnail`], in VLC's RV32 (BGRX) layout.
/// The video output thread fills in `frame` while the thumbnailing thread
/// only watches `frames`, so the frame sits in a cell of its own.
struct Grab {
    frame: std::cell::UnsafeCell<GrabFrame>,
    frames: std::sync::atomic::AtomicU32,
    /// Whether the last frame shown looks like the file's opening frame.
    like_opening: AtomicBool,
}

#[cfg(any(target_os = "linux", test))]
struct GtkFrame {
    buf: FrameBuf,
    /// The picture handed over last, once there's been one.
    shown: FrameBuf,
    fresh: bool,
    width: u32,
    height: u32,
    stride: u32,
}

#[cfg(any(target_os = "linux", test))]
struct GtkOutput {
    // VLC 3's vmem output serializes format, prepare (lock), and display
    // on its video thread. GTK only receives an owned copy of these pixels.
    frame: std::cell::UnsafeCell<Option<GtkFrame>>,
    frames: std::sync::Arc<std::sync::Mutex<Option<PresentedFrame>>>,
    /// The video tracks' visible sizes, which the format callback doesn't
    /// get (see [`gtk_frame_size`]).
    visible: Option<VideoSizes>,
}

/// Reads the playing media's video track sizes from the format callback.
/// Not `libvlc_video_get_size`, which reads the first video track only and
/// ignores rotation; and not the selected track's id, which takes the input
/// lock that stopping holds while it waits for this video thread.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy)]
struct VideoSizes {
    mp: *mut Player,
    get_media: unsafe extern "C" fn(*mut Player) -> *mut Media,
    tracks_get: unsafe extern "C" fn(*mut Media, *mut *mut *mut MediaTrack) -> c_uint,
    tracks_release: unsafe extern "C" fn(*mut *mut MediaTrack, c_uint),
    media_release: unsafe extern "C" fn(*mut Media),
}

#[cfg(any(target_os = "linux", test))]
impl VideoSizes {
    /// Each video track's visible size, the way round it's shown.
    unsafe fn get(&self) -> Vec<(u32, u32)> {
        let mut sizes = Vec::new();
        unsafe {
            let media = (self.get_media)(self.mp);
            if media.is_null() {
                return sizes;
            }
            let mut tracks: *mut *mut MediaTrack = std::ptr::null_mut();
            let count = (self.tracks_get)(media, &mut tracks);
            for i in 0..count as usize {
                let track = &**tracks.add(i);
                if track.kind == 1 && !track.details.is_null() {
                    let video = &*(track.details as *const VideoTrack);
                    let turned = video.orientation & 4 != 0;
                    sizes.push(if turned { (video.height, video.width) } else { (video.width, video.height) });
                }
            }
            if count > 0 {
                (self.tracks_release)(tracks, count);
            }
            (self.media_release)(media);
        }
        sizes
    }
}

/// The size to ask the memory output for. libVLC 3's format callback gets
/// the decoder's padded size (320×192 for 320×180 H.264, 3840×2176 for 4K),
/// and VLC scales the visible picture to whatever size it's given, so
/// passing that on left a strip of padding or a squeezed picture. Uses the
/// video track's visible size, already turned for a rotated picture, that's
/// the padded one less the least padding (the selected track can't be told
/// safely here; avcodec pads 240 to 258, so a 180 track would fit too).
/// Failing that, one the other way round, in case a rotation wasn't
/// applied. Anything else (a filter that changes the size, no size, two
/// sizes equally close) keeps the size given. Then bounds CPU copies to
/// 1080p: VLC scales larger files down to this output.
#[cfg(any(target_os = "linux", test))]
fn gtk_frame_size(padded: (u32, u32), visible: &[(u32, u32)]) -> (u32, u32) {
    let trims = |&(w, h): &(u32, u32)| w > 0 && h > 0 && w <= padded.0 && h <= padded.1 && padded.0 - w < 128 && padded.1 - h < 128;
    let closest = |sizes: Vec<(u32, u32)>| {
        let mut fit: Vec<_> = sizes.into_iter().filter(trims).map(|(w, h)| (padded.0 - w + padded.1 - h, (w, h))).collect();
        fit.sort_unstable();
        fit.dedup();
        match fit[..] {
            [] => None,
            [(_, only)] => Some(only),
            [(a, best), (b, _), ..] => Some(if a < b { best } else { padded }),
        }
    };
    let (width, height) =
        closest(visible.to_vec()).or_else(|| closest(visible.iter().map(|&(w, h)| (h, w)).collect())).unwrap_or(padded);
    let scale = (1920.0 / width as f64).min(1080.0 / height as f64).min(1.0);
    (((width as f64 * scale) as u32).max(1), ((height as f64 * scale) as u32).max(1))
}

#[cfg(any(target_os = "linux", test))]
unsafe extern "C" fn gtk_format(
    opaque: *mut *mut c_void,
    chroma: *mut c_char,
    width: *mut c_uint,
    height: *mut c_uint,
    pitches: *mut c_uint,
    lines: *mut c_uint,
) -> c_uint {
    unsafe {
        if *width == 0 || *height == 0 {
            return 0;
        }
        let output = &*(*opaque as *const GtkOutput);
        let visible = output.visible.map(|v| v.get()).unwrap_or_default();
        let (w, h) = gtk_frame_size((*width, *height), &visible);
        let stride = (w * 4 + 31) & !31;
        let len = stride as usize * h as usize;
        let (Some(buf), Some(shown)) = (FrameBuf::new(len), FrameBuf::new(len)) else { return 0 };
        *output.frame.get() = Some(GtkFrame { buf, shown, fresh: true, width: w, height: h, stride });
        std::ptr::copy_nonoverlapping(b"RV32".as_ptr().cast(), chroma, 4);
        (*width, *height, *pitches, *lines) = (w, h, stride, h);
        1
    }
}

#[cfg(any(target_os = "linux", test))]
unsafe extern "C" fn gtk_lock(opaque: *mut c_void, planes: *mut *mut c_void) -> *mut c_void {
    unsafe {
        let output = &*(opaque as *const GtkOutput);
        *planes = (*output.frame.get()).as_ref().map_or(std::ptr::null_mut(), |f| f.buf.ptr.cast());
    }
    std::ptr::null_mut()
}

#[cfg(any(target_os = "linux", test))]
unsafe extern "C" fn gtk_display(opaque: *mut c_void, _picture: *mut c_void) {
    unsafe {
        let output = &*(opaque as *const GtkOutput);
        if let Some(frame) = &mut *output.frame.get() {
            // libVLC shows the picture again every 80 ms while it's paused or
            // still. GTK has it already, and would draw the whole window again.
            if !frame.fresh && frame.buf.as_slice() == frame.shown.as_slice() {
                return;
            }
            *output.frames.lock().unwrap_or_else(|e| e.into_inner()) = Some(PresentedFrame {
                pixels: frame.buf.as_slice().to_vec(),
                width: frame.width as i32,
                height: frame.height as i32,
                stride: frame.stride as i32,
            });
            frame.fresh = false;
            // The next picture is written over the older one.
            std::mem::swap(&mut frame.buf, &mut frame.shown);
        }
    }
}

#[test]
fn the_memory_output_drops_the_decoders_padding() {
    // Padded H.264 and 4K, an odd size, portrait and a rotated picture.
    assert_eq!(gtk_frame_size((320, 192), &[(320, 180)]), (320, 180));
    assert_eq!(gtk_frame_size((3840, 2176), &[(3840, 2160)]), (1920, 1080));
    assert_eq!(gtk_frame_size((320, 192), &[(318, 178)]), (318, 178));
    assert_eq!(gtk_frame_size((192, 320), &[(180, 320)]), (180, 320));
    // A near-square rotated picture fits either way round: the track's
    // turned size decides. One the wrong way round is still used alone.
    assert_eq!(gtk_frame_size((320, 320), &[(310, 318)]), (310, 318));
    assert_eq!(gtk_frame_size((192, 320), &[(320, 180)]), (180, 320));
    // Of several video tracks, the one with the least padding: avcodec
    // pads 240 to 258 and 180 to 194.
    assert_eq!(gtk_frame_size((320, 194), &[(320, 240), (320, 180)]), (320, 180));
    assert_eq!(gtk_frame_size((320, 258), &[(320, 180), (320, 240)]), (320, 240));
    assert_eq!(gtk_frame_size((320, 192), &[(320, 180), (320, 180)]), (320, 180));
    // Two equally close can't be told apart: keep what libVLC gave.
    assert_eq!(gtk_frame_size((320, 200), &[(320, 190), (310, 200)]), (320, 200));
    // Unknown, or a filter changed the size: keep what libVLC gave.
    assert_eq!(gtk_frame_size((320, 192), &[]), (320, 192));
    assert_eq!(gtk_frame_size((320, 192), &[(0, 0)]), (320, 192));
    assert_eq!(gtk_frame_size((640, 360), &[(320, 180)]), (640, 360));
    assert_eq!(gtk_frame_size((320, 180), &[(640, 360)]), (320, 180));
}

#[cfg(all(test, target_os = "linux"))]
mod gtk_output_tests {
    use super::*;

    #[test]
    fn bounded_aligned_frames_are_copied_before_gtk_uses_them() {
        let frames = std::sync::Arc::new(std::sync::Mutex::new(None));
        let mut output = GtkOutput { frame: std::cell::UnsafeCell::new(None), frames: frames.clone(), visible: None };
        let mut opaque = std::ptr::from_mut(&mut output).cast();
        let (mut width, mut height, mut pitch, mut lines) = (3840, 2160, 0, 0);
        let mut chroma = [0; 4];
        unsafe {
            assert_eq!(gtk_format(&mut opaque, chroma.as_mut_ptr(), &mut width, &mut height, &mut pitch, &mut lines), 1);
            assert_eq!((width, height, pitch, lines), (1920, 1080, 7680, 1080));
            let mut plane = std::ptr::null_mut();
            gtk_lock(opaque, &mut plane);
            assert_eq!(plane as usize % 32, 0);
            *(plane as *mut u8) = 123;
            gtk_display(opaque, std::ptr::null_mut());
            *(plane as *mut u8) = 42;
            let shown = frames.lock().unwrap().take().unwrap();
            assert_eq!(shown.pixels[0], 123);
            assert_eq!(shown.pixels.len(), (pitch * lines) as usize);
            assert_eq!((shown.width, shown.height, shown.stride), (1920, 1080, 7680));
            width = 0;
            assert_eq!(gtk_format(&mut opaque, chroma.as_mut_ptr(), &mut width, &mut height, &mut pitch, &mut lines), 0);
        }
    }
}

struct GrabFrame {
    buf: Option<FrameBuf>,
    width: u32,
    height: u32,
    target_width: u32,
    /// The file's opening frame, to tell frames from before the jump to the
    /// start time by.
    opening: Option<Opening>,
}

/// Whether two frames of the same size are near enough the same picture,
/// from a sample of pixels.
fn alike(a: &[u8], b: &[u8]) -> bool {
    let step = (a.len() / 4096).max(1) * 4 + 1;
    let (mut sum, mut n) = (0u64, 0u64);
    for i in (0..a.len().min(b.len())).step_by(step) {
        sum += a[i].abs_diff(b[i]) as u64;
        n += 1;
    }
    n > 0 && sum < n * 3
}

/// Whether a frame has enough detail to be told apart from others: a black
/// or plain first frame looks like every dark scene.
fn detailed(a: &[u8]) -> bool {
    let step = (a.len() / 4096).max(1) * 4 + 1;
    let sample: Vec<f64> = a.iter().step_by(step).map(|&v| v as f64).collect();
    let mean = sample.iter().sum::<f64>() / sample.len().max(1) as f64;
    let var = sample.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / sample.len().max(1) as f64;
    var.sqrt() > 20.0
}

unsafe extern "C" fn grab_format(
    opaque: *mut *mut c_void,
    chroma: *mut c_char,
    width: *mut c_uint,
    height: *mut c_uint,
    pitches: *mut c_uint,
    lines: *mut c_uint,
) -> c_uint {
    unsafe {
        // Only the video output thread touches the frame.
        let g = &mut *(*(*opaque as *const Grab)).frame.get();
        if *width == 0 || *height == 0 {
            return 0;
        }
        let w = g.target_width;
        // The frame's shape comes from the file; nothing real is taller than 4:1.
        let h = (*height as u64 * w as u64 / *width as u64).clamp(2, w as u64 * 4) as u32 & !1;
        let Some(buf) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).and_then(FrameBuf::new) else {
            return 0;
        };
        std::ptr::copy_nonoverlapping(b"RV32".as_ptr() as *const c_char, chroma, 4);
        (*width, *height, *pitches, *lines) = (w, h, w * 4, h);
        g.buf = Some(buf);
        (g.width, g.height) = (w, h);
        1
    }
}

unsafe extern "C" fn grab_lock(opaque: *mut c_void, planes: *mut *mut c_void) -> *mut c_void {
    unsafe {
        let g = &*(*(opaque as *const Grab)).frame.get();
        *planes = g.buf.as_ref().map_or(std::ptr::null_mut(), |b| b.ptr as *mut c_void);
    }
    std::ptr::null_mut()
}

unsafe extern "C" fn grab_display(opaque: *mut c_void, _picture: *mut c_void) {
    let g = unsafe { &*(opaque as *const Grab) };
    // Only the video output thread touches the frame.
    let f = unsafe { &*g.frame.get() };
    if let (Some(buf), Some(opening)) = (&f.buf, &f.opening) {
        g.like_opening.store(alike(opening, buf.as_slice()), Ordering::Release);
    }
    g.frames.fetch_add(1, Ordering::Release);
}

impl Vlc {
    /// Decodes one frame about `fraction` of the way into `path` and saves it
    /// as a JPEG `width` pixels wide. Uses a separate, silent player so it
    /// never disturbs playback. Playback starts at the keyframe nearest the
    /// target rather than seeking there exactly, which would decode every
    /// frame since the last keyframe: seconds of 4K or 8K AV1. Decoders get
    /// few threads, since one frame doesn't need many.
    pub fn thumbnail(&self, path: &str, out: &Path, fraction: f64, width: u32) -> Result<(), String> {
        let length = self.parse(path, 3000).map(|m| m.duration).unwrap_or(0);
        let start = if length > 0 { ((length as f64 * fraction) as i64).clamp(0, (length - 1000).max(0)) } else { 0 };
        self.thumbnail_at(path, out, start, width, false)
    }

    /// Like [`Vlc::thumbnail`], at `start` ms into the media. With `precise`,
    /// the frame is the one at `start` rather than the keyframe before it:
    /// slower, but close frames differ. Always of libVLC's default video
    /// track: its `video-track` options don't change which one it decodes.
    pub fn thumbnail_at(&self, path: &str, out: &Path, start: i64, width: u32, precise: bool) -> Result<(), String> {
        // libVLC plays a few frames from the beginning before it jumps to the
        // start time, and they can be the ones shown after the jump: frames
        // like the file's opening are passed over.
        let opening = if start > 10_000 { self.opening(path, width) } else { None };
        let frame = match self.grab(path, start, width, precise, opening.clone()) {
            // The fast seek didn't land (see `grab`): an exact one does.
            Err(_) if !precise => self.grab(path, start, width, true, opening)?,
            other => other?,
        };
        save_frame(&frame, out)
    }

    /// The opening frame of `path`, made once and kept; `None` if it's too
    /// plain (black, say) to tell apart from other frames.
    fn opening(&self, path: &str, width: u32) -> Option<Opening> {
        // The file's size and modification time: another file at the same
        // path has another opening.
        let file = std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()));
        let key = (path.to_string(), width, file);
        let known = || self.openings.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        if let Some(known) = known() {
            return known;
        }
        let making = self.making_opening.lock().unwrap_or_else(|e| e.into_inner()).entry(key.clone()).or_default().clone();
        let _making = making.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = known() {
            return known;
        }
        let frame = self.grab(path, 0, width, false, None).ok();
        let opening = frame.and_then(|f| f.buf).map(|b| b.as_slice().to_vec()).filter(|v| detailed(v)).map(std::sync::Arc::new);
        self.openings.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), opening.clone());
        self.making_opening.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        opening
    }

    /// Decodes a frame at `start` ms into `path`, unlike `opening` if given.
    fn grab(&self, path: &str, start: i64, width: u32, precise: bool, opening: Option<Opening>) -> Result<GrabFrame, String> {
        let check = opening.is_some();
        use std::sync::atomic::Ordering::Acquire;
        use std::time::{Duration, Instant};

        let grab = Box::into_raw(Box::new(Grab {
            frame: std::cell::UnsafeCell::new(GrabFrame { buf: None, width: 0, height: 0, target_width: width, opening }),
            frames: Default::default(),
            like_opening: Default::default(),
        }));
        let wait = |deadline: Duration, done: &dyn Fn() -> bool| {
            let begin = Instant::now();
            while !done() && begin.elapsed() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            done()
        };
        let api = &self.api;
        unsafe {
            let mp = (api.libvlc_media_player_new)(self.inst);
            let c = path_cstr(path);
            let media = (api.libvlc_media_new_path)(self.inst, c.as_ptr());
            if mp.is_null() || media.is_null() {
                if !mp.is_null() {
                    (api.libvlc_media_player_release)(mp);
                }
                if !media.is_null() {
                    (api.libvlc_media_release)(media);
                }
                drop(Box::from_raw(grab));
                return Err("could not create the thumbnail player".into());
            }
            for opt in [
                // No input cache to fill first: the file is local.
                ":file-caching=0".to_string(),
                ":no-audio".to_string(),
                ":no-spu".to_string(),
                ":no-sub-autodetect-file".to_string(),
                ":avcodec-threads=2".to_string(),
                // dav1d's thread count; its tile setting doesn't add any.
                ":dav1d-thread-frames=2".to_string(),
                format!(":start-time={:.3}", start as f64 / 1000.0),
            ]
            .into_iter()
            .chain((!precise).then(|| ":input-fast-seek".to_string()))
            // Software decoding: the frame is copied to memory anyway, and
            // VideoToolbox's copy back made the first TS preview twice as slow.
            .chain(cfg!(target_os = "macos").then(|| ":no-videotoolbox".to_string()))
            {
                let o = cstr(&opt);
                (api.libvlc_media_add_option_flag)(media, o.as_ptr(), OPTION_TRUSTED | OPTION_UNIQUE);
            }
            (api.libvlc_media_player_set_media)(mp, media);
            (api.libvlc_media_release)(media);
            (api.libvlc_video_set_callbacks)(mp, grab_lock, None, Some(grab_display), grab as *mut c_void);
            (api.libvlc_video_set_format_callbacks)(mp, grab_format, None);
            (api.libvlc_media_player_play)(mp);

            // libVLC can show a frame or two from the start of the file before
            // the start time takes effect, so wait for the position to get
            // there (to its keyframe, which may be a little before), then a
            // few frames more, past any grey first frame of an open GOP.
            let g = &*grab;
            // A fast seek lands at once or not at all: some files (MKVs with
            // two video tracks, for one) ignore it and play from the start.
            // Then waiting for playback to get there would take as long as
            // the time itself, and give a frame from before it.
            let first = wait(Duration::from_secs(10), &|| g.frames.load(Acquire) >= 1);
            let reach = if precise { Duration::from_secs(10) } else { Duration::from_millis(1500) };
            let landed = first && wait(reach, &|| (api.libvlc_media_player_get_time)(mp) >= start / 2);
            let seen = g.frames.load(Acquire);
            let settled = landed && wait(Duration::from_secs(10), &|| g.frames.load(Acquire) >= seen + 2);
            // Frames from the beginning can still be on their way after the
            // jump: wait for one unlike the opening. In a scene that looks
            // like it, that never comes; then take what's there.
            if settled && check {
                wait(Duration::from_secs(3), &|| !g.like_opening.load(Acquire));
            }
            (api.libvlc_media_player_stop)(mp);
            (api.libvlc_media_player_release)(mp);
            // Stopped and released: the video output is gone, so the frame is ours.
            let g = Box::from_raw(grab).frame.into_inner();
            if !settled {
                return Err(format!("no frame decoded from {path}"));
            }
            Ok(g)
        }
    }
}

/// A file's opening frame, in the grab layout (RV32).
type Opening = std::sync::Arc<Vec<u8>>;

/// Which opening frame: by path, width, and the file's size and modification
/// time.
type OpeningKey = (String, u32, Option<(u64, Option<std::time::SystemTime>)>);

/// Writes a grabbed frame (RV32, so BGRX) out as a JPEG.
fn save_frame(g: &GrabFrame, out: &Path) -> Result<(), String> {
    let buf = g.buf.as_ref().filter(|_| g.width > 0).ok_or("no frame")?;
    let rgb: Vec<u8> = buf.as_slice().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
    let img = image::RgbImage::from_raw(g.width, g.height, rgb).ok_or("bad frame size")?;
    img.save_with_format(out, image::ImageFormat::Jpeg).map_err(|e| e.to_string())
}

fn errmsg(api: &Api) -> String {
    unsafe {
        let msg = (api.libvlc_errmsg)();
        if msg.is_null() {
            "unknown error".into()
        } else {
            CStr::from_ptr(msg).to_string_lossy().into_owned()
        }
    }
}

impl Engine for VlcEngine {
    fn name_and_version(&self) -> String {
        format!("libVLC {}", self.version)
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn rejected_args(&self) -> &[String] {
        &self.rejected_args
    }

    fn generation(&self) -> u64 {
        VlcEngine::generation(self)
    }

    fn subscribe(&self, tx: Sender<EngineEvent>) {
        VlcEngine::subscribe(self, tx)
    }

    fn fail(&self) {
        VlcEngine::fail(self)
    }

    fn shutdown(&self) {
        VlcEngine::shutdown(self)
    }

    fn new_player(&self, settings: &Settings) -> Result<std::sync::Arc<dyn Engine>, LoadError> {
        Ok(Arc::new(self.sibling(settings)?))
    }

    #[cfg(target_os = "macos")]
    fn set_nsview(&self, view: *mut c_void) {
        VlcEngine::set_nsview(self, view)
    }

    #[cfg(windows)]
    fn set_hwnd(&self, hwnd: *mut c_void) {
        VlcEngine::set_hwnd(self, hwnd)
    }

    #[cfg(target_os = "linux")]
    fn set_gtk_surface(&self, frames: std::sync::Arc<std::sync::Mutex<Option<PresentedFrame>>>) {
        VlcEngine::set_gtk_surface(self, frames)
    }

    fn open(&self, uri: &str, options: &[String], trusted: bool, user_options: &[String]) -> Result<(), String> {
        // The option is shared by every player; this one's may have been
        // changed by another window since.
        self.put_teletext_background();
        VlcEngine::open(self, uri, options, trusted, user_options)
    }

    fn stop(&self) {
        VlcEngine::stop(self)
    }

    /// As closing it begins, which ends all waiting for a server. It isn't
    /// closed yet, so libVLC says that it failed.
    fn unreached(&self) -> u64 {
        self.unreached.load(Ordering::Acquire)
    }

    fn give_up(&self) {
        if let Some(stop) = self.core.input_stop {
            self.each_child("input", |input| unsafe { stop(input) });
        }
    }

    fn hold(&self) -> Option<Hold<'_>> {
        self.closing.try_read().ok().map(|held| Hold(Some(held)))
    }

    fn set_pause(&self, pause: bool) {
        VlcEngine::set_pause(self, pause)
    }

    fn state(&self) -> State {
        VlcEngine::state(self)
    }

    fn time(&self) -> i64 {
        VlcEngine::time(self)
    }

    fn set_time(&self, ms: i64) {
        VlcEngine::set_time(self, ms)
    }

    fn length(&self) -> i64 {
        VlcEngine::length(self)
    }

    fn seekable(&self) -> bool {
        VlcEngine::seekable(self)
    }

    fn has_video(&self) -> bool {
        VlcEngine::has_video(self)
    }

    fn buffering(&self) -> f32 {
        VlcEngine::buffering(self)
    }

    fn rate(&self) -> f32 {
        VlcEngine::rate(self)
    }

    fn set_rate(&self, rate: f32) {
        VlcEngine::set_rate(self, rate)
    }

    fn next_frame(&self) {
        VlcEngine::next_frame(self)
    }

    fn volume(&self) -> i32 {
        VlcEngine::volume(self)
    }

    fn set_volume(&self, volume: i32) {
        VlcEngine::set_volume(self, volume)
    }

    fn set_start_volume(&self, volume: i32) {
        self.start_volume.store(volume, Ordering::Relaxed);
    }

    fn muted(&self) -> bool {
        VlcEngine::muted(self)
    }

    fn set_muted(&self, muted: bool) {
        VlcEngine::set_muted(self, muted)
    }

    fn expand_subitems(&self) -> SubitemExpansion {
        let subitems = self.subitems();
        if subitems.len() == 1 && self.play_subitem() {
            SubitemExpansion::Followed
        } else if subitems.len() > 1 {
            SubitemExpansion::Replace(subitems)
        } else {
            SubitemExpansion::None
        }
    }

    fn tracks(&self) -> Tracks {
        Tracks {
            audio: self.audio_tracks(),
            audio_current: self.audio_track(),
            video: self.video_tracks(),
            video_current: self.video_track(),
            subtitles: self.subtitle_tracks(),
            subtitle_current: self.subtitle_track(),
            teletext: !self.teletext_tracks().is_empty(),
            teletext_on: self.teletext_on(),
        }
    }

    fn set_audio_track(&self, id: i32) {
        VlcEngine::set_audio_track(self, id)
    }

    fn video_tracks(&self) -> Vec<Track> {
        VlcEngine::video_tracks(self)
    }

    fn video_track(&self) -> i32 {
        VlcEngine::video_track(self)
    }

    fn set_video_track(&self, id: i32) {
        VlcEngine::set_video_track(self, id)
    }

    fn subtitle_track(&self) -> i32 {
        VlcEngine::subtitle_track(self)
    }

    fn set_subtitle_track(&self, id: i32) {
        self.put_teletext_background();
        VlcEngine::set_subtitle_track(self, id)
    }

    fn add_subtitle(&self, uri: &str, select: bool) -> Result<(), String> {
        VlcEngine::add_subtitle(self, uri, select)
    }

    fn subtitle_files(&self) -> Vec<String> {
        VlcEngine::subtitle_files(self)
    }

    fn audio_delay(&self) -> i64 {
        VlcEngine::audio_delay(self)
    }

    fn set_audio_delay(&self, ms: i64) {
        VlcEngine::set_audio_delay(self, ms)
    }

    fn subtitle_delay(&self) -> i64 {
        VlcEngine::subtitle_delay(self)
    }

    fn set_subtitle_delay(&self, ms: i64) {
        VlcEngine::set_subtitle_delay(self, ms)
    }

    fn chapters(&self) -> Vec<Chapter> {
        VlcEngine::chapters(self)
    }

    fn titles(&self) -> Vec<Title> {
        VlcEngine::titles(self)
    }

    fn title(&self) -> i32 {
        VlcEngine::title(self)
    }

    fn set_title(&self, index: i32) {
        VlcEngine::set_title(self, index)
    }

    fn chapter(&self) -> i32 {
        VlcEngine::chapter(self)
    }

    fn set_chapter(&self, index: i32) {
        VlcEngine::set_chapter(self, index)
    }

    fn navigate(&self, action: Navigate) {
        VlcEngine::navigate(self, action)
    }

    fn set_teletext(&self, page: i32) {
        VlcEngine::set_teletext(self, page);
        if (1..1000).contains(&page) {
            *self.teletext_page.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.generation(), page));
        }
    }

    fn set_teletext_transparent(&self, transparent: bool) {
        // libVLC's teletext decoder reads vbi-opaque when it starts, so an
        // active teletext track is reselected to apply it, then the page is
        // requested again once the new decoder comes up.
        self.teletext_transparent.store(transparent, Ordering::Relaxed);
        self.put_teletext_background();
        if self.teletext_on() {
            let generation = self.generation();
            let track = self.subtitle_track();
            self.set_subtitle_track(-1);
            self.set_subtitle_track(track);
            let page = *self.teletext_page.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((g, page)) = page.filter(|(g, _)| *g == generation) {
                std::thread::sleep(Duration::from_millis(400));
                if self.generation() == g && self.subtitle_track() == track {
                    VlcEngine::set_teletext(self, page);
                }
            }
        }
    }

    fn apply_settings(&self, settings: &Settings, previous: Option<&Settings>, system_languages: &[String]) -> bool {
        let new = vlc_config(settings, system_languages);
        let old = previous.map(|p| vlc_config(p, system_languages));
        let mut needs_reload = false;
        self.set_hardware_decoding(settings.hardware_decoding);
        crate::webcache::set_enabled(settings.web_cache);
        for (i, (name, value)) in new.iter().enumerate() {
            if old.as_ref().is_none_or(|o| o[i].1 != *value) {
                self.set_config(name, value);
                // The player keeps its own copy of these, so set them directly too.
                if name.starts_with("video-title-") {
                    self.set_title_display(settings.show_title, settings.title_position, settings.title_timeout);
                } else if name.starts_with("deinterlace") && settings.deinterlace >= 0 {
                    let on = settings.deinterlace == 1;
                    self.set_deinterlace(on.then_some(settings.deinterlace_mode.as_str()).map(|m| if m == "auto" { "blend" } else { m }));
                } else if matches!(*name, "sub-margin" | "snapshot-prefix" | "snapshot-sequential" | "snapshot-format") {
                    // The video on screen has its own copy of these, and takes a new one as it plays.
                    let text;
                    let value = match value {
                        ConfigValue::Int(v) => Var::Int(*v),
                        ConfigValue::Bool(v) => Var::Bool(*v),
                        ConfigValue::Str(v) => {
                            text = cstr(v);
                            Var::Str(&text)
                        }
                    };
                    self.set_var(self.mp, name, &value);
                    self.each_child("video output", |vout| self.set_var(vout, name, &value));
                    continue;
                }
                if *name != "play-and-stop" {
                    needs_reload = true;
                }
            }
        }
        self.choose_visualisation(settings.visualisation);
        if previous.is_none_or(|p| p.audio_device != settings.audio_device) {
            self.set_audio_device(&self.audio_device_id(&settings.audio_device));
        }
        needs_reload
    }

    fn audio_devices(&self) -> Vec<(String, String)> {
        Instance::audio_devices(self)
    }

    fn set_aspect_ratio(&self, ratio: Option<&str>) {
        VlcEngine::set_aspect_ratio(self, ratio)
    }

    fn set_crop(&self, geometry: Option<&str>) {
        VlcEngine::set_crop(self, geometry)
    }

    fn set_deinterlace(&self, mode: Option<&str>) {
        VlcEngine::set_deinterlace(self, mode)
    }

    fn reset_deinterlace(&self, settings: &Settings) {
        // libVLC's own call only turns it on or off, not back to automatic.
        let mode = cstr(&settings.deinterlace_mode);
        let set = |obj: *mut c_void| {
            self.set_var(obj, "deinterlace-mode", &Var::Str(&mode));
            self.set_var(obj, "deinterlace", &Var::Int(settings.deinterlace));
        };
        set(self.mp);
        self.each_child("video output", set);
    }

    fn snapshot(&self, path: &Path, width: u32) -> Result<(), String> {
        VlcEngine::snapshot(self, path, width)
    }

    fn snapshot_raw(&self, dir: &Path) {
        VlcEngine::snapshot_raw(self, dir)
    }

    fn record_start(&self, dir: &Path) -> Result<Arc<Recording>, String> {
        VlcEngine::record_start(self, dir)
    }

    fn record_stop(&self) {
        VlcEngine::record_stop(self)
    }

    fn set_stereo_mode(&self, mode: StereoMode) -> bool {
        VlcEngine::set_stereo_mode(self, mode.code())
    }

    fn watch_output(&self, device: &str) {
        // On Windows the one saved can have an old id, which isn't listed.
        let id = self.audio_device_id(device);
        VlcEngine::watch_output(self, if id.is_empty() { device } else { &id })
    }

    fn on_playing(&self, settings: &Settings, effects: &Effects) {
        if !settings.audio_device.is_empty() {
            let id = self.audio_device_id(&settings.audio_device);
            if self.output_strayed(&id) {
                self.set_audio_device(&id);
            }
        }
        // The audio output picks its own stereo mode for each stream.
        if effects.stereo != StereoMode::Stereo && self.stereo_mode() != effects.stereo.code() {
            VlcEngine::set_stereo_mode(self, effects.stereo.code());
        }
    }

    fn visualisations(&self) -> Vec<Visualisation> {
        self.available_visualisations()
    }

    fn update_visualisation(&self) {
        self.follow_visualisation()
    }

    fn visualising(&self) -> bool {
        self.is_visualising()
    }

    fn sound(&self) -> Option<Vec<crate::sound::Frame>> {
        self.heard()
    }

    fn equalizer_info(&self) -> EqualizerInfo {
        EqualizerInfo { presets: self.equalizer_presets(), bands: self.equalizer_bands() }
    }

    fn equalizer_preset(&self, index: u32) -> Option<(f32, Vec<f32>)> {
        VlcEngine::equalizer_preset(self, index)
    }

    fn apply_equalizer(&self, effects: &Effects) {
        let eq = &effects.equalizer;
        self.set_equalizer(eq.enabled.then_some((eq.preamp, eq.bands.as_slice())));
        // libVLC replaces the audio filters with just the equaliser.
        self.set_audio_filters(&audio_chain(effects), &effects.audio_params(), false);
    }

    fn apply_adjust(&self, effects: &Effects) {
        self.set_adjust(&effects.adjust);
        // libVLC keeps adjust in the video filter chain, along with the others.
        self.set_video_filters(&video_chain(effects));
    }

    fn apply_video_filters(&self, effects: &Effects) {
        self.set_video_filters(&video_chain(effects));
    }

    fn apply_audio_filters(&self, effects: &Effects, previous: &Effects) {
        let crossfeed = |e: &Effects| e.audio_params().into_iter().find(|p| p.name == "stereowiden-crossfeed").map(|p| p.value);
        // VLC 3's stereo widener applies a new crossfeed as feedback, so it
        // only takes crossfeed when it starts.
        let restart = crossfeed(effects) != crossfeed(previous);
        self.set_audio_filters(&audio_chain(effects), &effects.audio_params(), restart);
    }

    fn apply_logo(&self, logo: &Logo) {
        self.set_logo(logo)
    }

    fn apply_marquee(&self, marquee: &Marquee) {
        self.set_marquee(marquee)
    }

    fn source(&self) -> Option<Source> {
        VlcEngine::source(self)
    }

    fn menu_pointer(&self, x: i32, y: i32, click: bool) {
        VlcEngine::menu_pointer(self, x, y, click);
    }

    fn set_zoom(&self, factor: f32) {
        VlcEngine::set_zoom(self, factor)
    }

    fn stream_info(&self) -> StreamInfo {
        VlcEngine::stream_info(self)
    }

    fn video_aspect(&self) -> Option<f64> {
        let current = Engine::video_track(self);
        self.with_tracks(|_, tracks| {
            let videos: Vec<_> = tracks.iter().filter(|t| t.kind == 1 && !t.details.is_null()).collect();
            let track = videos.iter().find(|t| t.id == current).or(videos.first())?;
            // SAFETY: a video track's details, which last as long as the list does.
            let video = unsafe { &*(track.details as *const VideoTrack) };
            if video.width == 0 || video.height == 0 {
                return None;
            }
            let pixel = if video.sar_num > 0 && video.sar_den > 0 { f64::from(video.sar_num) / f64::from(video.sar_den) } else { 1.0 };
            let aspect = f64::from(video.width) * pixel / f64::from(video.height);
            Some(if video.orientation >= 4 { 1.0 / aspect } else { aspect })
        })
        .flatten()
    }

    fn media_title(&self) -> Option<String> {
        VlcEngine::media_title(self)
    }

    fn media_info(&self) -> Option<MediaInfo> {
        VlcEngine::media_info(self)
    }

    fn stats(&self) -> Option<Stats> {
        VlcEngine::stats(self)
    }

    fn parse(&self, path: &str, timeout_ms: i32) -> Result<MediaMeta, String> {
        Instance::parse(self, path, timeout_ms)
    }

    fn inspect(&self, uri: &str, options: &[String], timeout_ms: i32, stop: &dyn Fn() -> bool) -> Result<(i64, Vec<TrackInfo>), String> {
        VlcEngine::inspect(self, uri, options, timeout_ms, stop)
    }

    fn thumbnail(&self, path: &str, out: &Path, fraction: f64, width: u32) -> Result<(), String> {
        VlcEngine::thumbnail(self, path, out, fraction, width)
    }

    fn thumbnail_at(&self, path: &str, out: &Path, start: i64, width: u32, precise: bool) -> Result<(), String> {
        VlcEngine::thumbnail_at(self, path, out, start, width, precise)
    }

    fn browse(&self, url: &str, timeout_ms: i32) -> Result<Vec<BrowseEntry>, String> {
        VlcEngine::browse(self, url, timeout_ms)
    }

    fn discovery_start(&self) -> bool {
        VlcEngine::discovery_start(self)
    }

    fn discovery_stop(&self) {
        VlcEngine::discovery_stop(self)
    }

    fn discovered(&self) -> Vec<Found> {
        VlcEngine::discovered(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{Filter, Transform};

    fn on(values: &[(&str, f32)]) -> Filter {
        Filter { enabled: true, values: values.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
    }

    #[test]
    fn teletext_tracks_pair_by_position() {
        // A DVB recording: the first teletext track is listed by PID 106.
        let text = [(3, true), (4, true), (5, true)];
        assert_eq!(teletext_ids(&text, &[106, 4, 5]), [106, 4, 5]);
        // Mixed tracks keep their kinds by position.
        assert_eq!(teletext_ids(&[(2, false), (3, true)], &[7, 8]), [8]);
        // An added subtitle file makes the counts differ: ids are matched.
        assert_eq!(teletext_ids(&[(3, true), (4, false)], &[3, 4, 9]), [3]);
        assert!(teletext_ids(&[], &[]).is_empty());
    }

    #[test]
    fn fourcc_reads_codes() {
        assert_eq!(fourcc(u32::from_le_bytes(*b"telx")), "telx");
        assert!(is_teletext(u32::from_le_bytes(*b"telx")));
        assert_eq!(fourcc(u32::from_le_bytes(*b"mp4a")), "mp4a");
        assert_eq!(kbps(0.25), 2000.0);
    }

    #[test]
    fn system_languages_unless_overridden() {
        let mut s = Settings::default();
        let langs = vec!["en".to_string(), "hi".to_string()];
        let lang = |s: &Settings| vlc_config(s, &langs).into_iter().find(|(k, _)| *k == "sub-language").unwrap().1;
        assert_eq!(lang(&s), ConfigValue::Str("en,hi".into()));
        s.subtitle_language = Some("fr".into());
        assert_eq!(lang(&s), ConfigValue::Str("fr".into()));
    }

    #[test]
    fn video_chain_follows_the_effects() {
        let mut e = Effects::default();
        assert_eq!(video_chain(&e), "");
        e.transform = Transform::Rotate90;
        e.adjust.enabled = true;
        assert!(e.set_filter("sharpen", on(&[("sigma", 0.5)])));
        assert!(e.set_filter("invert", on(&[])));
        assert!(e.set_filter("edges", on(&[])));
        assert!(e.set_filter("posterize", on(&[("level", 5.6)])));
        e.set_filter("grain", Filter { enabled: false, ..on(&[("variance", 3.0)]) });
        assert_eq!(video_chain(&e), "transform{type=90}:adjust:sharpen{sigma=0.5}:posterize{level=6}:invert:gradient{mode=edge}");
        e.transform = Transform::FlipHorizontal;
        e.adjust.enabled = false;
        assert_eq!(video_chain(&e), "transform{type=hflip}:sharpen{sigma=0.5}:posterize{level=6}:invert:gradient{mode=edge}");
        e.set_filter("blur", on(&[("sigma", f32::NAN)]));
        assert!(video_chain(&e).contains("gaussianblur{sigma=2}"));
        e.set_filter("rotate", on(&[]));
        assert!(video_chain(&e).contains("rotate{angle=30}"));
    }

    #[test]
    fn audio_chain_keeps_the_equalizer_first() {
        let mut e = Effects::default();
        assert_eq!(audio_chain(&e), "");
        e.set_filter("pitch", on(&[("pitch-shift", 3.0)]));
        e.set_filter("compressor", on(&[]));
        assert_eq!(audio_chain(&e), "compressor:scaletempo_pitch");
        e.equalizer.enabled = true;
        assert_eq!(audio_chain(&e), "equalizer:compressor:scaletempo_pitch");
    }

    #[test]
    fn numbers_read_like_vlc_expects() {
        assert_eq!(vlc_number(0.05, false), "0.05");
        assert_eq!(vlc_number(2.0, false), "2");
        assert_eq!(vlc_number(-0.0001, false), "0");
        assert_eq!(vlc_number(-11.5, false), "-11.5");
        assert_eq!(vlc_number(5.6, true), "6");
    }
}

#[path = "vlc_visual.rs"]
mod vlc_visual;

#[path = "vlc_sound.rs"]
mod vlc_sound;

#[cfg(test)]
#[path = "vlc_it.rs"]
mod vlc_it;
