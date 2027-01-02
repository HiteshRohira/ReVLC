//! Automatic subtitle synchronization by aligning subtitle cue timings
//! against speech activity in the video's sound (see [`crate::soundtrack`]).
//!
//! Speech is told from music and effects by how its loudness goes up and down
//! at the pace of syllables, frame by frame (20 ms), then cross-correlated against the subtitle cue timeline via an
//! exact local-Pearson FFT cross-correlation over ±60 s. Low-confidence matches
//! are rejected so ambiguous or non-speech audio never applies a bogus delay.
//! For a video that's still being loaded, it's tried again as more of it comes.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::container::cut::Stretch;
use crate::keyframes::CancelToken;
use crate::soundtrack::{Loudness, MakePlayer, More, Playing, Soundtrack};

/// Analysis frame size in milliseconds (50 Hz frame rate).
pub const FRAME_MS: i64 = 20;

/// Maximum subtitle shift searched and applied (±60 s, matching libVLC's limit).
pub const MAX_OFFSET_MS: i64 = 60_000;
/// Maximum contiguous analysis window (15 minutes = 45,000 frames).
const MAX_WINDOW_MS: i64 = 900_000;
/// Minimum clip length needed for reliable correlation.
const MIN_DURATION_MS: i64 = 4_000;
/// Minimum number of subtitle cues in the analysis window.
const MIN_CUES: usize = 3;
/// Shifts smaller than this are treated as already in sync for automatic sync.
pub const ALREADY_SYNCED_THRESHOLD_MS: i64 = 150;
/// Shifts smaller than this from the current delay are treated as already synced on manual trigger.
pub const MANUAL_NO_CHANGE_THRESHOLD_MS: i64 = 80;

/// Safety cap on subtitle file size (16 MiB).
const MAX_SUBTITLE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum duration of a single dialogue cue (longer cues are typically watermarks/credits).
const MAX_CUE_DURATION_MS: i64 = 25_000;

/// Minimum peak Pearson correlation for a confident match.
const MIN_CORRELATION: f64 = 0.14;
/// Minimum peak Z-score over background lags for a confident match, and how
/// much more for each second of delay: subtitles are seldom far off, and a
/// match by chance can be anywhere.
const MIN_Z_SCORE: f64 = 4.5;
const MIN_Z_SCORE_PER_SECOND: f64 = 0.05;
/// Minimum ratio of best peak over second-best distant peak.
const MIN_PEAK_RATIO: f64 = 1.4;
/// Exclusion neighborhood around the peak when estimating background noise (ms).
const PEAK_EXCLUSION_MS: i64 = 2_000;

/// Anything quieter than this (dBFS) is silence.
const SILENCE_DB: f32 = -60.0;

/// A single subtitle dialogue cue interval in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Where to read subtitle cues from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubtitleSource {
    /// An external subtitle file on disk (SRT, VTT, ASS/SSA).
    External(PathBuf),
    /// An embedded subtitle stream inside the video container (0-based, in libVLC's order).
    Embedded { stream_index: usize },
}

/// Result of correlating audio speech activity against subtitle cues.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncEstimate {
    /// Optimal subtitle delay in ms (rounded to 10 ms, clamped to ±60 s).
    /// Positive shifts subtitles later; negative shifts subtitles earlier.
    pub offset_ms: i64,
    /// Normalized confidence in `0.0..=1.0`.
    pub confidence: f32,
    /// Peak local Pearson correlation in `-1.0..=1.0`.
    pub correlation: f32,
    /// Peak Z-score above background lags.
    pub z_score: f32,
    /// Whether the estimate passes all safety thresholds.
    pub confident: bool,
}

/// Live automatic subtitle sync state pushed to the UI over `player://subsync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SubSyncStatus {
    #[default]
    Idle,
    Syncing {
        auto: bool,
    },
    #[serde(rename_all = "camelCase")]
    Synced {
        offset_ms: i64,
        previous_delay_ms: i64,
        applied: bool,
        confidence: f32,
        auto: bool,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        reason: String,
        auto: bool,
    },
}

/// Why synchronization could not produce a confident delay.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncError {
    Cancelled,
    RemoteStream,
    UnsupportedSubtitle(String),
    TooShort,
    NotLoaded,
    NoCues,
    NoSpeech,
    LowConfidence(SyncEstimate),
    Io(String),
}

impl SyncError {
    pub fn user_message(&self) -> String {
        match self {
            SyncError::Cancelled => "Cancelled".into(),
            SyncError::RemoteStream => "This kind of stream can't be synced automatically".into(),
            SyncError::UnsupportedSubtitle(msg) => msg.clone(),
            SyncError::TooShort => "This video is too short to auto-sync".into(),
            SyncError::NotLoaded => "Not enough of this video has loaded to sync it yet. Try again in a minute".into(),
            SyncError::NoCues => "Couldn't read any dialogue timings from these subtitles".into(),
            SyncError::NoSpeech => "No speech could be detected in this video's audio".into(),
            SyncError::LowConfidence(_) => "Couldn't find a confident match between speech and subtitles".into(),
            SyncError::Io(msg) => msg.clone(),
        }
    }
}

/// Parameters for a single synchronization run.
pub struct SyncRequest {
    pub playing: Playing,
    pub subtitle: SubtitleSource,
    pub encoding_hint: String,
    /// Where temporary files go.
    pub scratch: PathBuf,
    /// How long to wait for more of a video that's still being loaded.
    pub patience: Duration,
}

/// A stretch this long is tried even if there will be more.
const ENOUGH_MS: i64 = 60_000;
/// A match in one shorter than this has to be found again in a longer one,
/// if there will be more.
const SURE_MS: i64 = 180_000;
/// A match is taken as it is once nothing more has come for this long.
const STALLED: Duration = Duration::from_secs(60);
/// How often to look whether more has been loaded.
const AGAIN: Duration = Duration::from_secs(5);
/// The latest a subtitle can be. Later ones are mistakes in the file.
const MAX_HOURS: i64 = 9_999;
/// Two matches this close are the same.
const SAME_MS: i64 = 200;

/// Runs end-to-end subtitle synchronization for what's playing.
pub fn synchronize(req: &SyncRequest, player: MakePlayer, cancel: &CancelToken) -> Result<SyncEstimate, SyncError> {
    let mut sound = Soundtrack::new(&req.playing, player, &req.scratch).ok_or(SyncError::RemoteStream)?;
    let file = match &req.subtitle {
        SubtitleSource::External(path) => Some(load_external_cues(path, &req.encoding_hint)?),
        SubtitleSource::Embedded { .. } => None,
    };
    if file.as_ref().is_some_and(|cues| cues.len() < MIN_CUES) {
        return Err(SyncError::NoCues);
    }
    if file.is_none() && !sound.has_subtitles() {
        return Err(crate::soundtrack::unread());
    }
    let (length, at) = (req.playing.now)();
    let (from, len) = select_window(file.as_deref(), Some(length), at);
    if len < MIN_DURATION_MS {
        return Err(SyncError::TooShort);
    }
    let wanted = Stretch { from, to: from + len };

    let end = Instant::now() + req.patience;
    let mut found: Result<SyncEstimate, SyncError> = Err(SyncError::NotLoaded);
    let mut last = Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }
        match sound.more(wanted, MAX_WINDOW_MS, cancel)? {
            More::Nothing => return found,
            More::Later if Instant::now() >= end || found.is_ok() && last.elapsed() >= STALLED => return found,
            More::Later => {
                let again = Instant::now() + AGAIN;
                while Instant::now() < again && !cancel.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            More::Heard => {
                last = Instant::now();
                let heard = Stretch { from: sound.heard.from, to: sound.heard.to() };
                if sound.grows() && heard.to - heard.from < ENOUGH_MS && length > ENOUGH_MS {
                    continue;
                }
                let read;
                let cues = match (&file, &req.subtitle) {
                    (None, SubtitleSource::Embedded { stream_index }) => {
                        let around = Stretch { from: heard.from - MAX_OFFSET_MS, to: heard.to + MAX_OFFSET_MS };
                        let shown = sound.subtitles(*stream_index, around, cancel)?;
                        read = finalize_cues(shown.iter().filter(|s| !is_drawing(&s.text)).map(|s| RawCue { cue: Cue { start_ms: s.from, end_ms: s.to }, non_speech: is_non_speech_cue(&s.text) }).collect());
                        &read
                    }
                    (cues, _) => cues.as_deref().unwrap_or_default(),
                };
                let next = estimate(&sound.heard.loudness, heard, cues);
                let sure = match (&found, &next) {
                    (_, Ok(_)) if !sound.grows() || heard.to - heard.from >= SURE_MS => true,
                    (Ok(before), Ok(now)) => (before.offset_ms - now.offset_ms).abs() <= SAME_MS,
                    _ => false,
                };
                if sure {
                    return next;
                }
                found = next;
            }
        }
    }
}

fn estimate(loudness: &[Loudness], heard: Stretch, cues: &[Cue]) -> Result<SyncEstimate, SyncError> {
    if heard.to - heard.from < MIN_DURATION_MS {
        return Err(SyncError::TooShort);
    }
    if cues.iter().filter(|c| c.end_ms >= heard.from && c.start_ms <= heard.to).count() < MIN_CUES {
        return Err(SyncError::NoCues);
    }
    let around = (MAX_OFFSET_MS / FRAME_MS) as usize;
    let subs = cues_to_activity(cues, heard.from - MAX_OFFSET_MS, loudness.len() + 2 * around);
    let estimate = correlate_activity(&speech_activity(loudness), &subs)?;
    if estimate.confident { Ok(estimate) } else { Err(SyncError::LowConfidence(estimate)) }
}

/// Decodes subtitle file bytes into a UTF-8 `String`, honouring BOMs and the
/// user's configured encoding hint before falling back to Windows-1252.
pub fn decode_subtitle_bytes(bytes: &[u8], encoding_hint: &str) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return encoding_rs::UTF_16LE.decode_without_bom_handling(rest).0.into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return encoding_rs::UTF_16BE.decode_without_bom_handling(rest).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    if !encoding_hint.trim().is_empty()
        && let Some(enc) = encoding_rs::Encoding::for_label(encoding_hint.trim().as_bytes())
    {
        return enc.decode(bytes).0.into_owned();
    }
    encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned()
}

fn load_external_cues(path: &Path, encoding_hint: &str) -> Result<Vec<Cue>, SyncError> {
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    if let Some(ref e) = ext
        && matches!(e.as_str(), "idx" | "sub" | "sup" | "pgs" | "cdg")
    {
        return Err(SyncError::UnsupportedSubtitle("Image-based subtitles can't be synced automatically".into()));
    }
    let meta = std::fs::metadata(path).map_err(|e| SyncError::Io(format!("Couldn't read subtitle file: {e}")))?;
    if meta.len() as usize > MAX_SUBTITLE_BYTES {
        return Err(SyncError::UnsupportedSubtitle("Subtitle file is too large to analyze".into()));
    }
    let bytes = std::fs::read(path).map_err(|e| SyncError::Io(format!("Couldn't read subtitle file: {e}")))?;
    let text = decode_subtitle_bytes(&bytes, encoding_hint);
    let cues = parse_subtitles(&text, ext.as_deref());
    if cues.is_empty() {
        return Err(SyncError::NoCues);
    }
    Ok(cues)
}

/// Parses subtitle cue timings from SRT, WebVTT, or ASS/SSA text.
pub fn parse_subtitles(text: &str, ext_hint: Option<&str>) -> Vec<Cue> {
    let ext = ext_hint.map(|e| e.to_ascii_lowercase());
    let looks_ass = ext.as_deref().is_some_and(|e| e == "ass" || e == "ssa")
        || text.contains("[Events]")
        || text.lines().any(|l| l.trim_start().starts_with("Dialogue:"));
    let looks_vtt = ext.as_deref().is_some_and(|e| e == "vtt" || e == "webvtt")
        || text.trim_start_matches('\u{feff}').trim_start().starts_with("WEBVTT");

    let raw = if looks_ass {
        parse_ass(text)
    } else if looks_vtt {
        let v = parse_vtt(text);
        if v.is_empty() { parse_srt(text) } else { v }
    } else {
        let s = parse_srt(text);
        if !s.is_empty() {
            s
        } else {
            let v = parse_vtt(text);
            if !v.is_empty() { v } else { parse_ass(text) }
        }
    };
    finalize_cues(raw)
}

struct RawCue {
    cue: Cue,
    non_speech: bool,
}

/// Whether an ASS line has drawing commands (e.g. `{\p1}m 0 0 l 100 100`).
fn is_drawing(text: &str) -> bool {
    ["\\p1", "\\p2", "\\p3", "\\p4"].iter().any(|p| text.contains(p))
}

fn finalize_cues(mut raw: Vec<RawCue>) -> Vec<Cue> {
    raw.retain(|r| (0..=MAX_HOURS * 3_600_000).contains(&r.cue.start_ms) && r.cue.end_ms > r.cue.start_ms && (r.cue.end_ms - r.cue.start_ms) <= MAX_CUE_DURATION_MS);
    let speech_count = raw.iter().filter(|r| !r.non_speech).count();
    let mut cues: Vec<Cue> = if speech_count >= MIN_CUES {
        raw.into_iter().filter(|r| !r.non_speech).map(|r| r.cue).collect()
    } else {
        raw.into_iter().map(|r| r.cue).collect()
    };
    cues.sort_by_key(|c| (c.start_ms, c.end_ms));
    cues
}

/// Strips inline HTML `<...>` and ASS `{...}` tags and normalizes whitespace.
fn strip_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_angle = false;
    let mut in_brace = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if !in_angle => in_brace = true,
            '}' if in_brace => in_brace = false,
            '<' if !in_brace => in_angle = true,
            '>' if in_angle => in_angle = false,
            '\\' if !in_brace && !in_angle => {
                if let Some(&next) = chars.peek()
                    && matches!(next, 'N' | 'n' | 'h')
                {
                    chars.next();
                    out.push(' ');
                }
            }
            _ if !in_angle && !in_brace => out.push(c),
            _ => {}
        }
    }
    out
}

/// True when the stripped cue text is purely musical symbols or a sound-effect
/// annotation like `[music]` or `(instrumental)` rather than spoken dialogue.
fn is_non_speech_cue(text: &str) -> bool {
    let cleaned = strip_markup(text);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.chars().all(|c| matches!(c, '♪' | '♫' | '♩' | '♬' | '-' | ' ' | '\t' | '\r' | '\n' | '.' | ',' | '!')) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with('[') && lower.ends_with(']')) || (lower.starts_with('(') && lower.ends_with(')')) {
        let inner = lower[1..lower.len() - 1].trim();
        if inner.contains("music") || inner.contains("instrumental") || inner.contains("song") || inner.contains("applause") || inner.contains("silence") {
            return true;
        }
    }
    false
}

/// Parses an SRT/VTT timestamp: `HH:MM:SS,mmm`, `HH:MM:SS.mmm`, or `MM:SS.mmm`.
fn parse_srt_vtt_timestamp(raw: &str) -> Option<i64> {
    let token = raw.split_whitespace().next()?;
    let parts: Vec<&str> = token.split(':').collect();
    let (h, m, sec_part) = match parts.as_slice() {
        [h, m, s] => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?, *s),
        [m, s] => (0i64, m.parse::<i64>().ok()?, *s),
        _ => return None,
    };
    if !(0..=MAX_HOURS).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    let (secs_str, frac_str) = match sec_part.find([',', '.']) {
        Some(idx) => (&sec_part[..idx], Some(&sec_part[idx + 1..])),
        None => (sec_part, None),
    };
    let s: i64 = secs_str.parse().ok()?;
    if !(0..=59).contains(&s) {
        return None;
    }
    let ms = match frac_str {
        None | Some("") => 0,
        Some(f) => {
            let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
            match digits.len() {
                0 => 0,
                1 => digits.parse::<i64>().ok()? * 100,
                2 => digits.parse::<i64>().ok()? * 10,
                _ => digits[..3].parse::<i64>().ok()?,
            }
        }
    };
    Some(((h * 3600 + m * 60 + s) * 1000) + ms)
}

/// Parses an ASS/SSA timestamp: `H:MM:SS.cc` (centiseconds).
fn parse_ass_timestamp(raw: &str) -> Option<i64> {
    let token = raw.trim();
    let parts: Vec<&str> = token.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    if !(0..=MAX_HOURS).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    let (secs_str, frac_str) = match parts[2].find(['.', ',']) {
        Some(idx) => (&parts[2][..idx], Some(&parts[2][idx + 1..])),
        None => (parts[2], None),
    };
    let s: i64 = secs_str.parse().ok()?;
    if !(0..=59).contains(&s) {
        return None;
    }
    let ms = match frac_str {
        None | Some("") => 0,
        Some(f) => {
            let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
            match digits.len() {
                0 => 0,
                1 => digits.parse::<i64>().ok()? * 100,
                2 => digits.parse::<i64>().ok()? * 10,
                _ => digits[..3].parse::<i64>().ok()?,
            }
        }
    };
    Some(((h * 3600 + m * 60 + s) * 1000) + ms)
}

fn parse_srt(text: &str) -> Vec<RawCue> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
        if let Some((left, right)) = line.split_once("-->")
            && let (Some(start_ms), Some(end_ms)) = (parse_srt_vtt_timestamp(left), parse_srt_vtt_timestamp(right))
        {
            i += 1;
            let mut body = String::new();
            while i < lines.len() {
                let l = lines[i].trim();
                if l.is_empty() {
                    break;
                }
                if l.contains("-->") {
                    break;
                }
                if !body.is_empty() {
                    body.push(' ');
                }
                body.push_str(l);
                i += 1;
            }
            let cleaned = strip_markup(&body);
            if !cleaned.trim().is_empty() {
                out.push(RawCue {
                    cue: Cue { start_ms, end_ms },
                    non_speech: is_non_speech_cue(&body),
                });
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_vtt(text: &str) -> Vec<RawCue> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
        if line.starts_with("NOTE") || line.starts_with("STYLE") || line.starts_with("REGION") {
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        }
        if let Some((left, right)) = line.split_once("-->")
            && let (Some(start_ms), Some(end_ms)) = (parse_srt_vtt_timestamp(left), parse_srt_vtt_timestamp(right))
        {
            i += 1;
            let mut body = String::new();
            while i < lines.len() {
                let l = lines[i].trim();
                if l.is_empty() || l.contains("-->") {
                    break;
                }
                if !body.is_empty() {
                    body.push(' ');
                }
                body.push_str(l);
                i += 1;
            }
            let cleaned = strip_markup(&body);
            if !cleaned.trim().is_empty() {
                out.push(RawCue {
                    cue: Cue { start_ms, end_ms },
                    non_speech: is_non_speech_cue(&body),
                });
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_ass(text: &str) -> Vec<RawCue> {
    let mut out = Vec::new();
    let mut in_events = !text.contains("[Events]");
    let (mut start_idx, mut end_idx, mut text_idx) = (1usize, 2usize, 9usize);

    for raw_line in text.lines() {
        let line = raw_line.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Format:").or_else(|| line.strip_prefix("format:")) {
            for (idx, col) in rest.split(',').enumerate() {
                match col.trim().to_ascii_lowercase().as_str() {
                    "start" => start_idx = idx,
                    "end" => end_idx = idx,
                    "text" => text_idx = idx,
                    _ => {}
                }
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("Dialogue:").or_else(|| line.strip_prefix("dialogue:")) else {
            continue;
        };
        let fields: Vec<&str> = rest.splitn(text_idx + 1, ',').collect();
        if fields.len() <= start_idx.max(end_idx).max(text_idx) {
            continue;
        }
        let body = fields[text_idx];
        if is_drawing(body) {
            continue;
        }
        let Some(start_ms) = parse_ass_timestamp(fields[start_idx]) else { continue };
        let Some(end_ms) = parse_ass_timestamp(fields[end_idx]) else { continue };
        let cleaned = strip_markup(body);
        if cleaned.trim().is_empty() {
            continue;
        }
        out.push(RawCue {
            cue: Cue { start_ms, end_ms },
            non_speech: is_non_speech_cue(body),
        });
    }
    out
}

/// Picks a contiguous analysis window `[window_start_ms, window_start_ms + window_len_ms)`
/// up to `MAX_WINDOW_MS` long, preferring the full file for shorter clips and a
/// dialogue-rich window around playback or the first cues for long films.
pub fn select_window(cues: Option<&[Cue]>, duration_ms: Option<i64>, playback_pos_ms: i64) -> (i64, i64) {
    let known = cues.unwrap_or_default();
    let cues_start = known.first().map_or(0, |c| c.start_ms.max(0));
    let cues_end = known.last().map_or(MAX_WINDOW_MS, |c| c.end_ms.max(0));
    let total_ms = duration_ms.filter(|&d| d > 0).unwrap_or_else(|| cues_end + MAX_OFFSET_MS);
    if total_ms <= MAX_WINDOW_MS {
        return (0, total_ms);
    }

    let half = MAX_WINDOW_MS / 2;
    let max_start = (total_ms - MAX_WINDOW_MS).max(0);
    if playback_pos_ms > half {
        let centered = (playback_pos_ms - half).clamp(0, max_start);
        let nearby = known
            .iter()
            .filter(|c| c.end_ms >= centered && c.start_ms <= centered + MAX_WINDOW_MS)
            .count();
        // One inside the video isn't read yet.
        if nearby >= 15 || cues.is_none() {
            return (centered, MAX_WINDOW_MS);
        }
    }

    let start = if cues_start < 120_000 { 0 } else { (cues_start - MAX_OFFSET_MS).clamp(0, max_start) };
    (start, (total_ms - start).min(MAX_WINDOW_MS))
}

/// How much like speech each frame sounds: how far loudness swings at the pace
/// of syllables (2 to 10 a second), set against the half minute around it.
fn speech_activity(loudness: &[Loudness]) -> Vec<f32> {
    let bands = loudness.first().map_or(0, |bands| bands.len());
    let mut swing = vec![0.0f32; loudness.len()];
    for band in 0..bands {
        let level: Vec<f32> = loudness.iter().map(|bands| bands[band].max(SILENCE_DB)).collect();
        let change: Vec<f32> = smooth_boxcar(&level, 2).iter().zip(smooth_boxcar(&level, 12)).map(|(now, around)| (now - around).powi(2)).collect();
        for (sum, power) in swing.iter_mut().zip(smooth_boxcar(&change, 25)) {
            *sum += power.max(0.0).sqrt() / bands as f32;
        }
    }
    const AROUND: usize = 750;
    let usual = smooth_boxcar(&swing, AROUND);
    let apart: Vec<f32> = swing.iter().zip(&usual).map(|(v, usual)| (v - usual).powi(2)).collect();
    // Not less than 2 dB, for the small swings of silence to stay small.
    swing.iter().zip(&usual).zip(smooth_boxcar(&apart, AROUND)).map(|((v, usual), power)| ((v - usual) / power.max(4.0).sqrt()).clamp(-2.0, 2.0)).collect()
}

/// Builds a smoothed `[0.0, 1.0]` subtitle activity timeline aligned to
/// `[window_start_ms, window_start_ms + n_frames * FRAME_MS)`.
pub fn cues_to_activity(cues: &[Cue], window_start_ms: i64, n_frames: usize) -> Vec<f32> {
    let mut raw = vec![0.0f32; n_frames];
    let limit = n_frames as i64;
    for cue in cues {
        let s = ((cue.start_ms - window_start_ms) / FRAME_MS).clamp(0, limit) as usize;
        let e = ((cue.end_ms - window_start_ms + FRAME_MS - 1) / FRAME_MS).clamp(0, limit) as usize;
        for v in &mut raw[s..e] {
            *v = 1.0;
        }
    }
    smooth_boxcar(&raw, 2)
}

/// Symmetric boxcar moving average of radius `r` (window size `2*r + 1`).
fn smooth_boxcar(signal: &[f32], radius: usize) -> Vec<f32> {
    let n = signal.len();
    if n == 0 || radius == 0 {
        return signal.to_vec();
    }
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0f64);
    let mut acc = 0.0f64;
    for &v in signal {
        acc += v as f64;
        prefix.push(acc);
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius + 1).min(n);
        out.push(((prefix[hi] - prefix[lo]) / (hi - lo) as f64) as f32);
    }
    out
}

/// Computes the optimal subtitle delay by exact local-Pearson FFT cross-correlation.
/// `subs` starts as long before `audio` as it ends after it, which is how far
/// it's moved either way: each delay is judged by all of `audio`.
///
/// Sign convention:
/// - `offset_ms > 0`: subtitles appear later (when cues were earlier than speech).
/// - `offset_ms < 0`: subtitles appear earlier (when cues were later than speech).
pub fn correlate_activity(audio: &[f32], subs: &[f32]) -> Result<SyncEstimate, SyncError> {
    let m = audio.len();
    let max_lag = subs.len().saturating_sub(m) / 2;
    if (m as i64) * FRAME_MS < MIN_DURATION_MS || max_lag < 5 {
        return Err(SyncError::TooShort);
    }

    // Check that both audio and subtitles have meaningful dynamic activity.
    let (a_mean, a_var) = mean_and_var(audio);
    if a_var < 1e-4 {
        return Err(SyncError::NoSpeech);
    }
    let (s_mean, s_var) = mean_and_var(subs);
    if s_var < 1e-4 || s_mean < 0.004 || s_mean > 0.995 {
        return Err(SyncError::NoCues);
    }

    // FFT cross-correlation: C[j] = sum_t audio[t] * subs[t + j]
    // Maximized when the subtitles from j on align with the audio, i.e. delay = max_lag - j.
    let fft_len = subs.len().next_power_of_two();
    let mut fa = vec![(0.0f64, 0.0f64); fft_len];
    let mut fs = vec![(0.0f64, 0.0f64); fft_len];
    for (f, v) in fa.iter_mut().zip(audio) {
        f.0 = *v as f64;
    }
    for (f, v) in fs.iter_mut().zip(subs) {
        f.0 = *v as f64;
    }
    fft_in_place(&mut fa, false);
    fft_in_place(&mut fs, false);
    for i in 0..fft_len {
        // fs[i] * conj(fa[i])
        let (ar, ai) = fa[i];
        let (sr, si) = fs[i];
        fa[i] = (ar * sr + ai * si, ar * si - ai * sr);
    }
    fft_in_place(&mut fa, true);

    // Prefix sums for exact O(1) local Pearson correlation.
    let (ps, ps2) = prefix_sums(subs);
    let n = m as f64;
    let sum_a = a_mean * n;
    let var_a = a_var * n;

    let total_lags = 2 * max_lag + 1;
    let mut corrs = Vec::with_capacity(total_lags);
    let mut best_idx = 0usize;
    let mut best_r = f64::NEG_INFINITY;

    for idx in 0..total_lags {
        let j = total_lags - 1 - idx;
        let sum_s = ps[j + m] - ps[j];
        let sum_s2 = ps2[j + m] - ps2[j];

        let num = fa[j].0 - (sum_a * sum_s) / n;
// Hardly any subtitles there would match any one sound.
        let var_s = (sum_s2 - (sum_s * sum_s) / n).max(0.02 * n);
        let denom = (var_a * var_s).sqrt();
        let r = if denom > 1e-9 { (num / denom).clamp(-1.0, 1.0) } else { 0.0 };
        corrs.push(r);
        if r > best_r {
            best_r = r;
            best_idx = idx;
        }
    }

    // Parabolic sub-bin refinement around the discrete correlation peak.
    let best_lag = best_idx as isize - max_lag as isize;
    let sub_delta = if best_idx > 0 && best_idx + 1 < corrs.len() {
        let (y0, y1, y2) = (corrs[best_idx - 1], corrs[best_idx], corrs[best_idx + 1]);
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 {
            (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    } else {
        0.0
    };
    let raw_ms = (best_lag as f64 + sub_delta) * FRAME_MS as f64;
    let offset_ms = ((raw_ms / 10.0).round() as i64 * 10).clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS);

    // Estimate background correlation statistics outside ±2 s of the peak.
    let excl = (PEAK_EXCLUSION_MS / FRAME_MS) as usize;
    let mut bg_sum = 0.0f64;
    let mut bg_sum2 = 0.0f64;
    let mut bg_count = 0usize;
    let mut second_best = f64::NEG_INFINITY;
    for (i, &r) in corrs.iter().enumerate() {
        if i.abs_diff(best_idx) <= excl {
            continue;
        }
        bg_sum += r;
        bg_sum2 += r * r;
        bg_count += 1;
        if r > second_best {
            second_best = r;
        }
    }

    if bg_count < 10 {
        return Ok(SyncEstimate {
            offset_ms,
            confidence: 0.0,
            correlation: best_r as f32,
            z_score: 0.0,
            confident: false,
        });
    }

    let bg_mean = bg_sum / bg_count as f64;
    let bg_var = (bg_sum2 / bg_count as f64 - bg_mean * bg_mean).max(0.0);
    let bg_std = bg_var.sqrt();
    let z_score = if bg_std > 1e-6 {
        (best_r - bg_mean) / bg_std
    } else if best_r > MIN_CORRELATION {
        // Perfectly flat zero background with a clean positive peak (e.g. synthetic silence).
        20.0
    } else {
        0.0
    };
    let peak_above = (best_r - bg_mean).max(0.0);
    let second_above = (second_best - bg_mean).max(1e-6);
    let peak_ratio = peak_above / second_above;

    let confident = best_r >= MIN_CORRELATION && z_score >= MIN_Z_SCORE + MIN_Z_SCORE_PER_SECOND * offset_ms.abs() as f64 / 1000.0 && peak_ratio >= MIN_PEAK_RATIO;

    let c_r = ((best_r - 0.10) / 0.40).clamp(0.0, 1.0);
    let c_z = ((z_score - 3.0) / 7.0).clamp(0.0, 1.0);
    let c_p = ((peak_ratio - 1.1) / 1.0).clamp(0.0, 1.0);
    let confidence = (0.4 * c_r + 0.4 * c_z + 0.2 * c_p) as f32;

    Ok(SyncEstimate {
        offset_ms,
        confidence,
        correlation: best_r as f32,
        z_score: z_score as f32,
        confident,
    })
}

fn mean_and_var(signal: &[f32]) -> (f64, f64) {
    if signal.is_empty() {
        return (0.0, 0.0);
    }
    let n = signal.len() as f64;
    let sum: f64 = signal.iter().map(|&v| v as f64).sum();
    let mean = sum / n;
    let var = signal
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    (mean, var)
}

fn prefix_sums(signal: &[f32]) -> (Vec<f64>, Vec<f64>) {
    let mut p1 = Vec::with_capacity(signal.len() + 1);
    let mut p2 = Vec::with_capacity(signal.len() + 1);
    p1.push(0.0);
    p2.push(0.0);
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in signal {
        let x = v as f64;
        s1 += x;
        s2 += x * x;
        p1.push(s1);
        p2.push(s2);
    }
    (p1, p2)
}

/// Iterative radix-2 Cooley-Tukey FFT in place (`buf.len()` must be a power of 2).
fn fft_in_place(buf: &mut [(f64, f64)], inverse: bool) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two());
    if n <= 1 {
        return;
    }

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        let angle = sign * std::f64::consts::TAU / len as f64;
        let (w_len_i, w_len_r) = angle.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for k in 0..half {
                let (ur, ui) = buf[start + k];
                let (vr, vi) = buf[start + k + half];
                let tr = vr * wr - vi * wi;
                let ti = vr * wi + vi * wr;
                buf[start + k] = (ur + tr, ui + ti);
                buf[start + k + half] = (ur - tr, ui - ti);
                let next_wr = wr * w_len_r - wi * w_len_i;
                let next_wi = wr * w_len_i + wi * w_len_r;
                wr = next_wr;
                wi = next_wi;
            }
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / n as f64;
        for (re, im) in buf.iter_mut() {
            *re *= inv_n;
            *im *= inv_n;
        }
    }
}

#[cfg(test)]
#[path = "subsync_it.rs"]
mod subsync_it;

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: usize = 8_000;
    const AROUND_MS: i64 = 40_000;

    /// How much like speech 16-bit mono samples sound.
    fn heard(samples: &[i16]) -> Vec<f32> {
        let rate = SAMPLE_RATE as u32;
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend([rate, rate * 2].iter().flat_map(|n| n.to_le_bytes()));
        wav.extend(b"\x02\0\x10\0data");
        wav.extend((bytes.len() as u32).to_le_bytes());
        wav.extend(bytes);
        speech_activity(&crate::soundtrack::loudness(std::io::Cursor::new(wav), usize::MAX).unwrap())
    }

    fn around(cues: &[Cue], frames: usize) -> Vec<f32> {
        cues_to_activity(cues, -AROUND_MS, frames + 2 * (AROUND_MS / FRAME_MS) as usize)
    }

    #[test]
    fn impossible_times_in_subtitles_are_left_out() {
        let text = "1\n9999999999999999:00:00,000 --> 9999999999999999:00:02,000\nNever\n\n2\n00:00:01,000 --> 00:00:02,000\nHello\n";
        assert_eq!(parse_subtitles(text, Some("srt")), [Cue { start_ms: 1000, end_ms: 2000 }]);
        let far = RawCue { cue: Cue { start_ms: i64::MAX - 1, end_ms: i64::MAX }, non_speech: false };
        assert!(finalize_cues(vec![far]).is_empty());
    }

    /// Deterministic PRNG (xorshift64) so tests need no extra crates.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn next_f32(&mut self) -> f32 {
            (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    /// Generates an irregular speech-like pattern of cues over `duration_ms`.
    pub(crate) fn synthetic_dialogue(seed: u64, duration_ms: i64) -> Vec<Cue> {
        let mut rng = Rng(seed);
        let mut cues = Vec::new();
        let mut t = 4_000i64;
        while t + 5_000 < duration_ms {
            let gap = 500 + (rng.next_u64() % 4_200) as i64;
            t += gap;
            let len = 900 + (rng.next_u64() % 2_600) as i64;
            if t + len + 4_000 >= duration_ms {
                break;
            }
            cues.push(Cue { start_ms: t, end_ms: t + len });
            t += len;
        }
        cues
    }

    /// Synthesizes 8 kHz mono speech-band PCM where spoken lines occur at `cues`
    /// plus a small background noise floor.
    pub(crate) fn synthesize_audio_pcm(cues: &[Cue], duration_ms: i64, noise_amp: f32) -> Vec<i16> {
        let total_samples = ((duration_ms as usize) * SAMPLE_RATE) / 1_000;
        let mut rng = Rng(0xDEAD_BEEF_CAFE_BABE);
        let mut samples = vec![0i16; total_samples];
        let mut active = vec![false; total_samples];
        for c in cues {
            let s = ((c.start_ms.max(0) as usize) * SAMPLE_RATE) / 1_000;
            let e = (((c.end_ms.max(0) as usize) * SAMPLE_RATE) / 1_000).min(total_samples);
            for a in &mut active[s..e] {
                *a = true;
            }
        }
        for (i, out) in samples.iter_mut().enumerate() {
            let noise = (rng.next_f32() * 2.0 - 1.0) * noise_amp;
            let speech = if active[i] {
                let t = i as f32 / SAMPLE_RATE as f32;
                // Four and a half syllables a second, in every band of speech.
                let syllable = (std::f32::consts::TAU * 4.5 * t).sin().max(0.0);
                let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
                0.25 * syllable * (tone(350.0) + 0.7 * tone(700.0) + 0.5 * tone(1400.0) + 0.3 * tone(2800.0))
            } else {
                0.0
            };
            *out = ((speech + noise).clamp(-1.0, 1.0) * 32767.0) as i16;
        }
        samples
    }

    #[test]
    fn parses_srt_with_tags_bom_and_filters_non_speech() {
        let srt = "\u{feff}1\r\n00:00:01,250 --> 00:00:03,500\r\n<i>Hello</i>, world!\r\n\r\n2\r\n00:00:04,000 --> 00:00:06,000\r\n♪ ♪\r\n\r\n3\r\n00:00:07,100 --> 00:00:09,050 X1:0 Y1:0\r\nSecond line\r\nacross two rows\r\n\r\n4\r\n00:00:10,000 --> 00:00:12,000\r\n[upbeat music]\r\n\r\n5\r\n00:00:13,000 --> 00:00:15,500\r\nThird spoken line.\r\n";
        let cues = parse_subtitles(srt, Some("srt"));
        assert_eq!(
            cues,
            vec![
                Cue { start_ms: 1_250, end_ms: 3_500 },
                Cue { start_ms: 7_100, end_ms: 9_050 },
                Cue { start_ms: 13_000, end_ms: 15_500 },
            ]
        );
    }

    #[test]
    fn parses_vtt_short_and_long_timestamps_skipping_notes_and_styles() {
        let vtt = "WEBVTT\n\nSTYLE\n::cue { color: white; }\n\nNOTE\n00:00.000 --> 00:05.000\nNot a cue\n\n00:02.500 --> 00:05.120 align:start position:0%\n<v Alice>Good morning.</v>\n\ncue-2\n01:02:03.400 --> 01:02:06.000\nLong timestamp line\n\n01:02:07.000 --> 01:02:09.500\nThird line\n";
        let cues = parse_subtitles(vtt, Some("vtt"));
        assert_eq!(
            cues,
            vec![
                Cue { start_ms: 2_500, end_ms: 5_120 },
                Cue { start_ms: 3_723_400, end_ms: 3_726_000 },
                Cue { start_ms: 3_727_000, end_ms: 3_729_500 },
            ]
        );
    }

    #[test]
    fn parses_ass_with_custom_column_order_commas_and_skips_comments_and_drawings() {
        let ass = "[Script Info]\nTitle: Sample\n\n[Events]\nFormat: Layer, End, Start, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nComment: 0,0:00:05.00,0:00:01.00,Default,,0,0,0,,Ignored comment\nDialogue: 0,0:00:04.25,0:00:01.50,Default,,0,0,0,,{\\an8}First, with comma\\Nand break\nDialogue: 0,0:00:08.00,0:00:06.00,Sign,,0,0,0,,{\\p1}m 0 0 l 100 100\nDialogue: 0,0:00:12.80,0:00:10.05,Default,,0,0,0,,Second line\nDialogue: 0,0:00:16.00,0:00:14.00,Default,,0,0,0,,Third line\n";
        let cues = parse_subtitles(ass, Some("ass"));
        assert_eq!(
            cues,
            vec![
                Cue { start_ms: 1_500, end_ms: 4_250 },
                Cue { start_ms: 10_050, end_ms: 12_800 },
                Cue { start_ms: 14_000, end_ms: 16_000 },
            ]
        );
    }

    #[test]
    fn decodes_utf16_and_windows_1252_subtitles() {
        let utf16_text = "1\n00:00:01,000 --> 00:00:03,000\nCafé\n";
        let mut utf16le = vec![0xFF, 0xFE];
        for unit in utf16_text.encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_subtitle_bytes(&utf16le, ""), utf16_text);

        // Windows-1252 `é` = 0xE9 (invalid UTF-8).
        let cp1252 = b"1\n00:00:01,000 --> 00:00:03,000\nCaf\xe9\n";
        assert!(decode_subtitle_bytes(cp1252, "").contains("Café"));
    }

    #[test]
    fn correlates_exact_zero_positive_and_negative_offsets() {
        let duration_ms = 120_000;
        let speech_cues = synthetic_dialogue(42, duration_ms);
        assert!(speech_cues.len() >= 15);
        let pcm = synthesize_audio_pcm(&speech_cues, duration_ms, 0.015);
        let audio_act = heard(&pcm);

        for true_delay_ms in [0i64, 2_450, -3_720, 18_500, -14_200] {
            // If optimal delay is `true_delay_ms`, raw subtitle cues are at `speech - true_delay_ms`.
            let shifted_cues: Vec<Cue> = speech_cues
                .iter()
                .filter_map(|c| {
                    let s = c.start_ms - true_delay_ms;
                    let e = c.end_ms - true_delay_ms;
                    (s >= 0 && e <= duration_ms).then_some(Cue { start_ms: s, end_ms: e })
                })
                .collect();
            let sub_act = around(&shifted_cues, audio_act.len());
            let est = correlate_activity(&audio_act, &sub_act).expect("estimate");
            assert!(est.confident, "delay={true_delay_ms}: expected confident, got {est:?}");
            assert!(
                (est.offset_ms - true_delay_ms).abs() <= 40,
                "delay={true_delay_ms}: estimated {} (est={est:?})",
                est.offset_ms
            );
            assert!(est.confidence > 0.6, "delay={true_delay_ms}: low confidence {est:?}");
        }
    }

    #[test]
    fn rejects_uncorrelated_and_noisy_audio() {
        let duration_ms = 120_000;
        let speech_cues = synthetic_dialogue(101, duration_ms);
        let unrelated_cues = synthetic_dialogue(999_999, duration_ms);
        let pcm = synthesize_audio_pcm(&speech_cues, duration_ms, 0.02);
        let audio_act = heard(&pcm);
        let wrong_sub = around(&unrelated_cues, audio_act.len());

        let est = correlate_activity(&audio_act, &wrong_sub).expect("estimate");
        assert!(!est.confident, "unrelated subtitles must not be confident: {est:?}");

        // Pure random noise audio against subtitles must also be rejected.
        let mut rng = Rng(777);
        let noisy_act: Vec<f32> = (0..audio_act.len()).map(|_| rng.next_f32()).collect();
        let sub_act = around(&speech_cues, audio_act.len());
        let est = correlate_activity(&noisy_act, &sub_act).expect("estimate");
        assert!(!est.confident, "random noise must not be confident: {est:?}");
    }

    #[test]
    fn handles_empty_silent_and_short_inputs_gracefully() {
        assert_eq!(correlate_activity(&[], &[]), Err(SyncError::TooShort));
        let short = vec![0.5f32; 50];
        assert_eq!(correlate_activity(&short, &short), Err(SyncError::TooShort));

        let silent = vec![0.0f32; 1_000];
        let mut sub = vec![0.0f32; 1_000];
        for v in &mut sub[100..250] {
            *v = 1.0;
        }
        assert_eq!(correlate_activity(&silent[200..800], &sub), Err(SyncError::NoSpeech));
        assert_eq!(correlate_activity(&sub[100..800], &silent), Err(SyncError::NoCues));
        assert!(parse_subtitles("", Some("srt")).is_empty());
    }

    #[test]
    fn selects_full_window_for_short_clips_and_playback_window_for_long_films() {
        let short_cues = synthetic_dialogue(7, 300_000);
        assert_eq!(select_window(Some(&short_cues), Some(300_000), 10_000), (0, 300_000));

        // 2-hour movie with cues throughout.
        let long_cues = synthetic_dialogue(7, 7_200_000);
        let (start_0, len_0) = select_window(Some(&long_cues), Some(7_200_000), 0);
        assert_eq!((start_0, len_0), (0, MAX_WINDOW_MS));

        let (start_mid, len_mid) = select_window(Some(&long_cues), Some(7_200_000), 3_600_000);
        assert_eq!(len_mid, MAX_WINDOW_MS);
        assert!((3_000_000..=3_300_000).contains(&start_mid));
    }
}
