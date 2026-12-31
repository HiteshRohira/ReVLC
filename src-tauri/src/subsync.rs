//! Automatic subtitle synchronization by aligning subtitle cue timings
//! against speech activity extracted from the video's audio track.
//!
//! Audio is decoded on a low-priority FFmpeg child process (cancelled
//! immediately when the user switches videos, tracks, or cancels), downsampled
//! to 8 kHz mono and bandpass-filtered to the human speech range (200–3400 Hz).
//! Speech activity is estimated frame-by-frame (20 ms) using a local adaptive
//! noise floor, then cross-correlated against the subtitle cue timeline via an
//! exact local-Pearson FFT cross-correlation over ±60 s. Low-confidence matches
//! are rejected so ambiguous or non-speech audio never applies a bogus delay.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::keyframes::{self, CancelToken};

/// Analysis frame size in milliseconds (50 Hz frame rate).
pub const FRAME_MS: i64 = 20;
/// Audio sample rate extracted from FFmpeg (8000 Hz => 160 samples / 20 ms frame).
const SAMPLE_RATE: usize = 8_000;
const SAMPLES_PER_FRAME: usize = (SAMPLE_RATE * FRAME_MS as usize) / 1_000;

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

/// Safety cap on subtitle file / extracted subtitle stream size (16 MiB).
const MAX_SUBTITLE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum duration of a single dialogue cue (longer cues are typically watermarks/credits).
const MAX_CUE_DURATION_MS: i64 = 25_000;

/// Minimum peak Pearson correlation for a confident match.
const MIN_CORRELATION: f64 = 0.14;
/// Minimum peak Z-score over background lags for a confident match.
const MIN_Z_SCORE: f64 = 4.5;
/// Minimum ratio of best peak over second-best distant peak.
const MIN_PEAK_RATIO: f64 = 1.25;
/// Exclusion neighborhood around the peak when estimating background noise (ms).
const PEAK_EXCLUSION_MS: i64 = 2_000;

/// Absolute silence floor in dBFS below which frames count as silent.
const ABS_SILENCE_DB: f32 = -55.0;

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
    /// An embedded subtitle stream inside the video container (0-based FFmpeg subtitle stream index).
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
    NoFfmpeg,
    RemoteStream,
    UnsupportedSubtitle(String),
    TooShort,
    NoCues,
    NoSpeech,
    LowConfidence(SyncEstimate),
    Io(String),
}

impl SyncError {
    pub fn user_message(&self) -> String {
        match self {
            SyncError::Cancelled => "Cancelled".into(),
            SyncError::NoFfmpeg => "Auto-sync needs FFmpeg, which isn't installed on this computer".into(),
            SyncError::RemoteStream => "Auto-sync is only available for local videos".into(),
            SyncError::UnsupportedSubtitle(msg) => msg.clone(),
            SyncError::TooShort => "This video is too short to auto-sync".into(),
            SyncError::NoCues => "Couldn't read any dialogue timings from these subtitles".into(),
            SyncError::NoSpeech => "No speech could be detected in this video's audio".into(),
            SyncError::LowConfidence(_) => "Couldn't find a confident match between speech and subtitles".into(),
            SyncError::Io(msg) => msg.clone(),
        }
    }
}

/// Parameters for a single synchronization run.
pub struct SyncRequest {
    pub video_path: PathBuf,
    pub subtitle: SubtitleSource,
    pub audio_stream_index: usize,
    pub duration_ms: Option<i64>,
    pub playback_pos_ms: i64,
    pub encoding_hint: String,
}

/// Runs end-to-end subtitle synchronization for a local video and subtitle source.
pub fn synchronize(req: &SyncRequest, cancel: &CancelToken) -> Result<SyncEstimate, SyncError> {
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    if !req.video_path.is_file() {
        return Err(SyncError::RemoteStream);
    }
    let ffmpeg = keyframes::ffmpeg().ok_or(SyncError::NoFfmpeg)?;

    let cues = match &req.subtitle {
        SubtitleSource::External(path) => load_external_cues(path, &req.encoding_hint)?,
        SubtitleSource::Embedded { stream_index } => {
            extract_embedded_cues(&ffmpeg, &req.video_path, *stream_index, req.duration_ms, cancel)?
        }
    };
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    if cues.len() < MIN_CUES {
        return Err(SyncError::NoCues);
    }

    let (window_start_ms, window_len_ms) = select_window(&cues, req.duration_ms, req.playback_pos_ms);
    if window_len_ms < MIN_DURATION_MS {
        return Err(SyncError::TooShort);
    }

    let window_cues = cues
        .iter()
        .filter(|c| c.end_ms >= window_start_ms && c.start_ms <= window_start_ms + window_len_ms)
        .count();
    if window_cues < MIN_CUES {
        return Err(SyncError::NoCues);
    }

    let frame_db = extract_audio_frame_db(
        &ffmpeg,
        &req.video_path,
        req.audio_stream_index,
        window_start_ms,
        window_len_ms,
        cancel,
    )?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }

    let n_frames = frame_db.len();
    if (n_frames as i64) * FRAME_MS < MIN_DURATION_MS {
        return Err(SyncError::TooShort);
    }

    let audio_activity = db_frames_to_speech_activity(&frame_db);
    let sub_activity = cues_to_activity(&cues, window_start_ms, n_frames);
    let estimate = correlate_activity(&audio_activity, &sub_activity)?;
    if !estimate.confident {
        return Err(SyncError::LowConfidence(estimate));
    }
    Ok(estimate)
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

fn finalize_cues(mut raw: Vec<RawCue>) -> Vec<Cue> {
    raw.retain(|r| r.cue.start_ms >= 0 && r.cue.end_ms > r.cue.start_ms && (r.cue.end_ms - r.cue.start_ms) <= MAX_CUE_DURATION_MS);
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
    if h < 0 || !(0..=59).contains(&m) {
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
    if h < 0 || !(0..=59).contains(&m) {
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
        // Skip ASS vector drawing commands (e.g. `{\p1}m 0 0 l 100 100`).
        if body.contains("\\p1") || body.contains("\\p2") || body.contains("\\p3") || body.contains("\\p4") {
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
pub fn select_window(cues: &[Cue], duration_ms: Option<i64>, playback_pos_ms: i64) -> (i64, i64) {
    let cues_start = cues.first().map_or(0, |c| c.start_ms.max(0));
    let cues_end = cues.last().map_or(0, |c| c.end_ms.max(0));
    let total_ms = duration_ms.filter(|&d| d > 0).unwrap_or_else(|| cues_end + MAX_OFFSET_MS);
    if total_ms <= MAX_WINDOW_MS {
        return (0, total_ms);
    }

    let half = MAX_WINDOW_MS / 2;
    let max_start = (total_ms - MAX_WINDOW_MS).max(0);
    if playback_pos_ms > half {
        let centered = (playback_pos_ms - half).clamp(0, max_start);
        let nearby = cues
            .iter()
            .filter(|c| c.end_ms >= centered && c.start_ms <= centered + MAX_WINDOW_MS)
            .count();
        if nearby >= 15 {
            return (centered, MAX_WINDOW_MS);
        }
    }

    let start = if cues_start < 120_000 { 0 } else { (cues_start - MAX_OFFSET_MS).clamp(0, max_start) };
    (start, (total_ms - start).min(MAX_WINDOW_MS))
}

/// Extracts an embedded text subtitle stream via FFmpeg, converting to SRT on stdout.
fn extract_embedded_cues(
    ffmpeg: &Path,
    video: &Path,
    stream_index: usize,
    duration_ms: Option<i64>,
    cancel: &CancelToken,
) -> Result<Vec<Cue>, SyncError> {
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    let map = format!("0:s:{stream_index}");
    let mut cmd = keyframes::command(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error"]);
    // Cap extraction duration if the video is very long so embedded MKV extraction stays fast.
    if duration_ms.is_some_and(|d| d > MAX_WINDOW_MS + 180_000) {
        let cap_secs = format!("{:.3}", (MAX_WINDOW_MS + 180_000) as f64 / 1000.0);
        cmd.args(["-t", &cap_secs]);
    }
    cmd.arg("-i")
        .arg(video)
        .args(["-map", &map, "-c:s", "srt", "-f", "srt", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| SyncError::Io(format!("Couldn't start FFmpeg: {e}")))?;
    keyframes::lower_priority(child.id());
    let Some(mut out) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SyncError::Io("Couldn't read FFmpeg output".into()));
    };
    let slot = Arc::new(Mutex::new(Some(child)));
    let registered = cancel.register(Arc::clone(&slot));

    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    if registered {
        loop {
            if cancel.is_cancelled() {
                break;
            }
            match out.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let take = n.min(MAX_SUBTITLE_BYTES.saturating_sub(bytes.len()));
                    bytes.extend_from_slice(&chunk[..take]);
                    if bytes.len() >= MAX_SUBTITLE_BYTES {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
    drop(out);
    cancel.unregister(&slot);
    let mut child = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(c) = child.as_mut()
        && (cancel.is_cancelled() || bytes.len() >= MAX_SUBTITLE_BYTES)
    {
        let _ = c.kill();
    }
    let status = child.and_then(|mut c| c.wait().ok());
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    if bytes.is_empty() || !status.is_some_and(|s| s.success()) {
        return Err(SyncError::UnsupportedSubtitle(
            "This embedded subtitle track couldn't be read (image-based subtitles aren't supported)".into(),
        ));
    }
    let text = decode_subtitle_bytes(&bytes, "");
    let cues = parse_subtitles(&text, Some("srt"));
    if cues.is_empty() {
        return Err(SyncError::NoCues);
    }
    Ok(cues)
}

/// Decodes speech-band audio from `video` with FFmpeg and computes log-RMS (dBFS)
/// for every 20 ms frame in `[window_start_ms, window_start_ms + window_len_ms)`.
fn extract_audio_frame_db(
    ffmpeg: &Path,
    video: &Path,
    audio_stream_index: usize,
    window_start_ms: i64,
    window_len_ms: i64,
    cancel: &CancelToken,
) -> Result<Vec<f32>, SyncError> {
    let first = run_audio_ffmpeg(ffmpeg, video, Some(audio_stream_index), window_start_ms, window_len_ms, cancel)?;
    if !first.is_empty() || audio_stream_index == 0 {
        return Ok(first);
    }
    // Fall back to default audio stream if track index differed from FFmpeg's stream order.
    run_audio_ffmpeg(ffmpeg, video, None, window_start_ms, window_len_ms, cancel)
}

fn run_audio_ffmpeg(
    ffmpeg: &Path,
    video: &Path,
    audio_stream_index: Option<usize>,
    window_start_ms: i64,
    window_len_ms: i64,
    cancel: &CancelToken,
) -> Result<Vec<f32>, SyncError> {
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    let mut cmd = keyframes::command(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error"]);
    if window_start_ms > 0 {
        cmd.args(["-ss", &format!("{:.3}", window_start_ms as f64 / 1000.0)]);
    }
    cmd.arg("-i").arg(video);
    if window_len_ms > 0 {
        cmd.args(["-t", &format!("{:.3}", window_len_ms as f64 / 1000.0)]);
    }
    let map = match audio_stream_index {
        Some(idx) => format!("0:a:{idx}"),
        None => "0:a:0".into(),
    };
    cmd.args([
        "-map",
        &map,
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "1",
        "-ar",
        "8000",
        "-af",
        "highpass=f=200,lowpass=f=3400",
        "-f",
        "s16le",
        "-",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| SyncError::Io(format!("Couldn't start FFmpeg: {e}")))?;
    keyframes::lower_priority(child.id());
    let Some(mut out) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SyncError::Io("Couldn't read FFmpeg audio output".into()));
    };
    let slot = Arc::new(Mutex::new(Some(child)));
    let registered = cancel.register(Arc::clone(&slot));

    let expected_frames = ((window_len_ms.max(0) / FRAME_MS) as usize).min(60_000);
    let mut frame_db = Vec::with_capacity(expected_frames);
    let max_frames = ((MAX_WINDOW_MS / FRAME_MS) as usize) + 500;
    let mut sum_sq = 0.0f64;
    let mut sample_in_frame = 0usize;
    let mut leftover_byte: Option<u8> = None;
    let mut buf = [0u8; 32 * 1024];

    if registered {
        'read: loop {
            if cancel.is_cancelled() {
                break;
            }
            let n = match out.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            };
            let mut slice = &buf[..n];
            if let Some(prev) = leftover_byte.take()
                && !slice.is_empty()
            {
                let sample = i16::from_le_bytes([prev, slice[0]]) as f64 / 32768.0;
                sum_sq += sample * sample;
                sample_in_frame += 1;
                if sample_in_frame == SAMPLES_PER_FRAME {
                    frame_db.push(rms_to_db((sum_sq / SAMPLES_PER_FRAME as f64).sqrt()));
                    sum_sq = 0.0;
                    sample_in_frame = 0;
                    if frame_db.len() >= max_frames {
                        break 'read;
                    }
                }
                slice = &slice[1..];
            }
            let (pairs, rem) = slice.as_chunks::<2>();
            for &pair in pairs {
                let sample = i16::from_le_bytes(pair) as f64 / 32768.0;
                sum_sq += sample * sample;
                sample_in_frame += 1;
                if sample_in_frame == SAMPLES_PER_FRAME {
                    frame_db.push(rms_to_db((sum_sq / SAMPLES_PER_FRAME as f64).sqrt()));
                    sum_sq = 0.0;
                    sample_in_frame = 0;
                    if frame_db.len() >= max_frames {
                        break 'read;
                    }
                }
            }
            if let Some(&tail) = rem.first() {
                leftover_byte = Some(tail);
            }
        }
    }
    drop(out);
    cancel.unregister(&slot);
    let mut child = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(c) = child.as_mut()
        && (cancel.is_cancelled() || frame_db.len() >= max_frames)
    {
        let _ = c.kill();
    }
    if let Some(mut c) = child {
        let _ = c.wait();
    }
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    Ok(frame_db)
}

#[inline]
fn rms_to_db(rms: f64) -> f32 {
    (20.0 * (rms + 1e-7).log10()) as f32
}

/// Converts raw mono 8 kHz `i16` samples directly to frame dB values (used in unit tests).
#[cfg(test)]
pub fn pcm_to_frame_db(samples: &[i16]) -> Vec<f32> {
    samples
        .as_chunks::<SAMPLES_PER_FRAME>()
        .0
        .iter()
        .map(|chunk| {
            let sum_sq: f64 = chunk
                .iter()
                .map(|&s| {
                    let v = s as f64 / 32768.0;
                    v * v
                })
                .sum();
            rms_to_db((sum_sq / SAMPLES_PER_FRAME as f64).sqrt())
        })
        .collect()
}

/// Converts per-frame log-RMS (dBFS) into a bounded `[0.0, 1.0]` speech-activity
/// envelope using a local 15-second adaptive noise floor and light smoothing.
pub fn db_frames_to_speech_activity(frame_db: &[f32]) -> Vec<f32> {
    let n = frame_db.len();
    if n == 0 {
        return Vec::new();
    }
    // 5-second blocks (250 frames each); estimate local background noise floor as
    // the 25th percentile in each block, then take the minimum across the 3-block
    // (15 s) neighborhood so continuous speech doesn't raise the floor.
    const BLOCK: usize = 250;
    let n_blocks = n.div_ceil(BLOCK);
    let mut block_floor = Vec::with_capacity(n_blocks);
    let mut scratch = Vec::with_capacity(BLOCK);
    for b in 0..n_blocks {
        let start = b * BLOCK;
        let end = (start + BLOCK).min(n);
        scratch.clear();
        scratch.extend_from_slice(&frame_db[start..end]);
        scratch.sort_unstable_by(|a, b| a.total_cmp(b));
        let p25 = scratch[scratch.len() / 4];
        block_floor.push(p25);
    }

    let mut raw = vec![0.0f32; n];
    for (i, &db) in frame_db.iter().enumerate() {
        if db < ABS_SILENCE_DB {
            continue;
        }
        let b = i / BLOCK;
        let lo = b.saturating_sub(1);
        let hi = (b + 1).min(n_blocks - 1);
        let mut local_floor = block_floor[b];
        for &f in &block_floor[lo..=hi] {
            if f < local_floor {
                local_floor = f;
            }
        }
        let floor = local_floor.max(ABS_SILENCE_DB);
        let excess = db - floor;
        raw[i] = ((excess - 3.0) / 12.0).clamp(0.0, 1.0);
    }
    smooth_boxcar(&raw, 2)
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
///
/// Sign convention:
/// - `offset_ms > 0`: subtitles appear later (when cues were earlier than speech).
/// - `offset_ms < 0`: subtitles appear earlier (when cues were later than speech).
pub fn correlate_activity(audio: &[f32], subs: &[f32]) -> Result<SyncEstimate, SyncError> {
    let m = audio.len().min(subs.len());
    if (m as i64) * FRAME_MS < MIN_DURATION_MS {
        return Err(SyncError::TooShort);
    }
    let audio = &audio[..m];
    let subs = &subs[..m];

    // Check that both audio and subtitles have meaningful dynamic activity.
    let (a_mean, a_var) = mean_and_var(audio);
    if a_var < 1e-4 || a_mean < 0.004 || a_mean > 0.995 {
        return Err(SyncError::NoSpeech);
    }
    let (s_mean, s_var) = mean_and_var(subs);
    if s_var < 1e-4 || s_mean < 0.004 || s_mean > 0.995 {
        return Err(SyncError::NoCues);
    }

    let max_lag = ((MAX_OFFSET_MS / FRAME_MS) as usize).min((m * 45) / 100);
    if max_lag < 5 {
        return Err(SyncError::TooShort);
    }

    // FFT cross-correlation: C[d] = sum_t audio[t] * subs[t - d]
    // Maximized when shifted subtitle subs[t - d] aligns with audio[t], i.e. delay = +d.
    let fft_len = (2 * m).next_power_of_two();
    let mut fa = vec![(0.0f64, 0.0f64); fft_len];
    let mut fs = vec![(0.0f64, 0.0f64); fft_len];
    for i in 0..m {
        fa[i].0 = audio[i] as f64;
        fs[i].0 = subs[i] as f64;
    }
    fft_in_place(&mut fa, false);
    fft_in_place(&mut fs, false);
    for i in 0..fft_len {
        // fa[i] * conj(fs[i])
        let (ar, ai) = fa[i];
        let (sr, si) = fs[i];
        fa[i] = (ar * sr + ai * si, ai * sr - ar * si);
    }
    fft_in_place(&mut fa, true);

    // Prefix sums for exact O(1) local Pearson correlation on the overlapping window.
    let (pa, pa2) = prefix_sums(audio);
    let (ps, ps2) = prefix_sums(subs);

    let total_lags = 2 * max_lag + 1;
    let mut corrs = Vec::with_capacity(total_lags);
    let mut best_idx = 0usize;
    let mut best_r = f64::NEG_INFINITY;

    for idx in 0..total_lags {
        let d = idx as isize - max_lag as isize;
        let (a_lo, a_hi, s_lo, s_hi, sum_as) = if d >= 0 {
            let k = d as usize;
            (k, m, 0, m - k, fa[k].0)
        } else {
            let k = (-d) as usize;
            (0, m - k, k, m, fa[fft_len - k].0)
        };
        let n = (a_hi - a_lo) as f64;
        let sum_a = pa[a_hi] - pa[a_lo];
        let sum_a2 = pa2[a_hi] - pa2[a_lo];
        let sum_s = ps[s_hi] - ps[s_lo];
        let sum_s2 = ps2[s_hi] - ps2[s_lo];

        let num = sum_as - (sum_a * sum_s) / n;
        let var_a = (sum_a2 - (sum_a * sum_a) / n).max(0.0);
        let var_s = (sum_s2 - (sum_s * sum_s) / n).max(0.0);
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

    let confident = best_r >= MIN_CORRELATION && z_score >= MIN_Z_SCORE && peak_ratio >= MIN_PEAK_RATIO;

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
mod tests {
    use super::*;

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
    fn synthetic_dialogue(seed: u64, duration_ms: i64) -> Vec<Cue> {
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
    fn synthesize_audio_pcm(cues: &[Cue], duration_ms: i64, noise_amp: f32) -> Vec<i16> {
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
                // Modulated multi-harmonic voice-band signal (440 Hz + 880 Hz).
                let env = 0.65 + 0.35 * (std::f32::consts::TAU * 4.5 * t).sin();
                0.35 * env * ((std::f32::consts::TAU * 440.0 * t).sin() + 0.5 * (std::f32::consts::TAU * 880.0 * t).sin())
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
        let db = pcm_to_frame_db(&pcm);
        let audio_act = db_frames_to_speech_activity(&db);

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
            let sub_act = cues_to_activity(&shifted_cues, 0, audio_act.len());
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
        let audio_act = db_frames_to_speech_activity(&pcm_to_frame_db(&pcm));
        let wrong_sub = cues_to_activity(&unrelated_cues, 0, audio_act.len());

        let est = correlate_activity(&audio_act, &wrong_sub).expect("estimate");
        assert!(!est.confident, "unrelated subtitles must not be confident: {est:?}");

        // Pure random noise audio against subtitles must also be rejected.
        let mut rng = Rng(777);
        let noisy_act: Vec<f32> = (0..audio_act.len()).map(|_| rng.next_f32()).collect();
        let sub_act = cues_to_activity(&speech_cues, 0, audio_act.len());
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
        assert_eq!(correlate_activity(&silent, &sub), Err(SyncError::NoSpeech));
        assert_eq!(correlate_activity(&sub, &silent), Err(SyncError::NoCues));
        assert!(parse_subtitles("", Some("srt")).is_empty());
    }

    #[test]
    fn selects_full_window_for_short_clips_and_playback_window_for_long_films() {
        let short_cues = synthetic_dialogue(7, 300_000);
        assert_eq!(select_window(&short_cues, Some(300_000), 10_000), (0, 300_000));

        // 2-hour movie with cues throughout.
        let long_cues = synthetic_dialogue(7, 7_200_000);
        let (start_0, len_0) = select_window(&long_cues, Some(7_200_000), 0);
        assert_eq!((start_0, len_0), (0, MAX_WINDOW_MS));

        let (start_mid, len_mid) = select_window(&long_cues, Some(7_200_000), 3_600_000);
        assert_eq!(len_mid, MAX_WINDOW_MS);
        assert!((3_000_000..=3_300_000).contains(&start_mid));
    }

    #[test]
    fn end_to_end_sync_with_real_ffmpeg_when_available() {
        let Some(ffmpeg) = keyframes::ffmpeg() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("revlc-subsync-it-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Write a deterministic 40-second WAV with speech-band bursts, then mux into MP4 with FFmpeg.
        let duration_ms = 40_000;
        let cues = synthetic_dialogue(2025, duration_ms);
        let pcm = synthesize_audio_pcm(&cues, duration_ms, 0.005);
        let raw_path = dir.join("speech.pcm");
        let mut raw_bytes = Vec::with_capacity(pcm.len() * 2);
        for s in &pcm {
            raw_bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&raw_path, &raw_bytes).unwrap();

        let video_path = dir.join("clip.mp4");
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "s16le", "-ar", "8000", "-ac", "1", "-i"])
            .arg(&raw_path)
            .args(["-c:a", "aac", "-b:a", "64k"])
            .arg(&video_path)
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg mux failed");

        // Write an SRT shifted late by 2.30 s (so optimal delay is -2300 ms).
        let shift_ms = -2_300i64;
        let fmt_ts = |ms: i64| {
            let h = ms / 3_600_000;
            let m = (ms % 3_600_000) / 60_000;
            let s = (ms % 60_000) / 1_000;
            let r = ms % 1_000;
            format!("{h:02}:{m:02}:{s:02},{r:03}")
        };
        let mut srt = String::new();
        for (idx, c) in cues.iter().enumerate() {
            let s = c.start_ms - shift_ms;
            let e = c.end_ms - shift_ms;
            if s >= 0 && e <= duration_ms {
                srt.push_str(&format!("{}\n{} --> {}\nSpoken line {}\n\n", idx + 1, fmt_ts(s), fmt_ts(e), idx + 1));
            }
        }
        let srt_path = dir.join("clip.en.srt");
        std::fs::write(&srt_path, &srt).unwrap();

        let req = SyncRequest {
            video_path: video_path.clone(),
            subtitle: SubtitleSource::External(srt_path),
            audio_stream_index: 0,
            duration_ms: Some(duration_ms),
            playback_pos_ms: 0,
            encoding_hint: String::new(),
        };
        let cancel = CancelToken::new();
        let est = synchronize(&req, &cancel).expect("external SRT sync");
        assert!(est.confident, "expected confident sync: {est:?}");
        assert!(
            (est.offset_ms - shift_ms).abs() <= 60,
            "expected ~{shift_ms} ms, got {} ms ({est:?})",
            est.offset_ms
        );

        // Also test embedded subtitle extraction in an MKV container.
        let mkv_path = dir.join("clip.mkv");
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&video_path)
            .arg("-i")
            .arg(dir.join("clip.en.srt"))
            .args(["-c:a", "copy", "-c:s", "srt"])
            .arg(&mkv_path)
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg mkv mux failed");

        let emb_req = SyncRequest {
            video_path: mkv_path,
            subtitle: SubtitleSource::Embedded { stream_index: 0 },
            audio_stream_index: 0,
            duration_ms: Some(duration_ms),
            playback_pos_ms: 0,
            encoding_hint: String::new(),
        };
        let emb_est = synchronize(&emb_req, &cancel).expect("embedded MKV sync");
        assert!(emb_est.confident, "expected confident embedded sync: {emb_est:?}");
        assert!(
            (emb_est.offset_ms - shift_ms).abs() <= 60,
            "expected ~{shift_ms} ms, got {} ms ({emb_est:?})",
            emb_est.offset_ms
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
