//! Hears a stretch of what's being played, for syncing subtitles to it: how
//! loud it is in a few bands of speech, every 20 ms.
//!
//! libVLC does the decoding, in a player of its own that writes to a file.
//! What it's given is a small file with only the sound in it, cut out of
//! - the video, when that's on a disk,
//! - what the web cache or a torrent already has of it, which grows as it
//!   plays, or
//! - for an HLS stream, which libVLC fetches itself, a few of its segments.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::container::cut::{self, Failure, Input, OnDisk, Shown, Stretch};
use crate::convert::sout::{self, Module};
use crate::engine::{Engine, State};
use crate::keyframes::CancelToken;
use crate::subsync::{FRAME_MS, SyncError};
use crate::webcache;

/// Makes a player for decoding.
pub type MakePlayer = Arc<dyn Fn() -> Result<Arc<dyn Engine>, String> + Send + Sync>;

/// The bands loudness is measured in, in Hz. Speech goes up and down in all of
/// them at once, which music and noise seldom do.
const BANDS: [(f64, f64); 4] = [(200.0, 500.0), (500.0, 1000.0), (1000.0, 2000.0), (2000.0, 4000.0)];

/// How loud it is in each of the [`BANDS`], in dBFS.
pub type Loudness = [f32; BANDS.len()];

/// Part of a video's sound.
#[derive(Default)]
pub struct Heard {
    /// Where it starts, in ms.
    pub from: i64,
    /// One for every [`FRAME_MS`].
    pub loudness: Vec<Loudness>,
}

impl Heard {
    pub fn to(&self) -> i64 {
        self.from + self.loudness.len() as i64 * FRAME_MS
    }

    /// Adds what follows it, or starts over with what doesn't.
    fn add(&mut self, next: Heard) {
        // What comes first from a decoder isn't all there yet.
        const START: i64 = 200;
        let new = self.to() - next.from;
        if self.loudness.is_empty() || new < START || next.to() <= self.to() {
            if next.loudness.len() > self.loudness.len() || next.to() > self.to() {
                *self = next;
            }
            return;
        }
        self.loudness.extend_from_slice(&next.loudness[(new / FRAME_MS) as usize..]);
    }
}

/// What came of asking for more of a video's sound.
pub enum More {
    Heard,
    /// There's none now, but there may be later.
    Later,
    /// That was all.
    Nothing,
}

enum From {
    /// A file on a disk, heard at once.
    Disk(PathBuf),
    /// What's here of a video that's played from the web.
    Cache(Option<webcache::Here>),
    Torrent(PathBuf),
    /// An HLS stream's segments.
    Segments(Option<Segments>),
}

/// A video whose sound can be heard.
pub struct Soundtrack {
    from: From,
    uri: String,
    /// Which of its sound tracks.
    track: usize,
    player: MakePlayer,
    /// The player's length and position, in ms.
    now: Arc<dyn Fn() -> (i64, i64) + Send + Sync>,
    /// For files that are deleted again.
    scratch: PathBuf,
    headers: Vec<(&'static str, String)>,
    pub heard: Heard,
}

/// What a video is, for [`Soundtrack::new`].
pub struct Playing {
    /// Its path or address.
    pub uri: String,
    /// The libVLC options it's played with.
    pub options: Vec<String>,
    pub track: usize,
    pub now: Arc<dyn Fn() -> (i64, i64) + Send + Sync>,
}

/// The stretch that's heard at once: mostly enough, and a small enough file.
const PIECE_MS: i64 = 300_000;
const MOST_FETCHED: u64 = 512 * 1024 * 1024;
/// The least that's worth decoding of what has come since.
const WORTH: i64 = 10_000;

impl Soundtrack {
    /// `None` for what can't be heard but by playing it: a camera, a disc, a
    /// live stream.
    pub fn new(playing: &Playing, player: MakePlayer, scratch: &Path) -> Option<Self> {
        let uri = playing.uri.clone();
        let http = crate::container::source::is_http(&uri);
        let mut headers = Vec::new();
        let from = if !uri.contains("://") {
            From::Disk(uri.clone().into())
        } else if crate::extensions::torrent::is_torrent_url(&uri) {
            From::Torrent(crate::extensions::torrent::file_of(&uri)?.into())
        } else if webcache::has(&uri) {
            From::Cache(None)
        } else if http {
            for option in &playing.options {
                match option.trim_start_matches([':', '-']).split_once('=') {
                    Some(("http-referrer", value)) => headers.push(("referer", value.to_string())),
                    Some(("http-user-agent", value)) => headers.push(("user-agent", value.to_string())),
                    _ => {}
                }
            }
            From::Segments(None)
        } else {
            return None;
        };
        let _ = std::fs::create_dir_all(scratch);
        Some(Self { from, uri, track: playing.track, player, now: playing.now.clone(), scratch: scratch.to_path_buf(), headers, heard: Heard::default() })
    }

    /// Whether subtitles inside it can be read.
    pub fn has_subtitles(&self) -> bool {
        !matches!(self.from, From::Segments(_))
    }

    /// Whether more of it may be here later.
    pub fn grows(&self) -> bool {
        matches!(self.from, From::Cache(_) | From::Torrent(_))
    }

    /// Hears more, of at most `limit` ms. `wanted` is what to hear of a file
    /// that's all there.
    pub fn more(&mut self, wanted: Stretch, limit: i64, cancel: &CancelToken) -> Result<More, SyncError> {
        let (length, at) = (self.now)();
        if matches!(self.from, From::Disk(_)) {
            let begun = !self.heard.loudness.is_empty();
            let heard = self.heard.to() - self.heard.from;
            if begun && heard > wanted.to - wanted.from - WORTH {
                return Ok(More::Nothing);
            }
            let from = if begun { self.heard.to() - 1000 } else { wanted.from };
            let to = (from + PIECE_MS).min(from + wanted.to - wanted.from - heard);
            return match self.hear(Stretch { from, to }, cancel)? {
                Some(next) => {
                    self.heard.add(next);
                    Ok(if self.heard.to() - self.heard.from > heard { More::Heard } else { More::Nothing })
                }
                None if begun => Ok(More::Nothing),
                None => Err(SyncError::NoSpeech),
            };
        }
        if let From::Segments(segments) = &mut self.from {
            if segments.is_none() {
                *segments = Some(Segments::find(&self.uri, &self.headers).ok_or(SyncError::RemoteStream)?);
            }
            return self.fetch(at, limit, cancel);
        }

        let to = self.heard.to();
        if !self.heard.loudness.is_empty() && (to - self.heard.from >= limit || length > 0 && to > length - WORTH) {
            return Ok(More::Nothing);
        }
        let kept = match &self.from {
            From::Torrent(_) => crate::extensions::torrent::kept(&self.uri, length),
            _ => webcache::kept(&self.uri, length),
        };
        let parts = kept.map(|k| k.parts).unwrap_or_default();
        // What follows, or else what's being watched.
        let follows = parts.iter().find(|(from, until)| !self.heard.loudness.is_empty() && *from < to - 1000 && *until > to + WORTH).map(|(_, until)| (to - 1000, *until));
        let watched = || parts.iter().find(|(from, until)| (*from - 1000..*until).contains(&at) && *until - *from > WORTH && !(*from..*until).contains(&(to - 1000)));
        let Some((from, until)) = follows.or_else(|| watched().copied()) else { return Ok(More::Later) };
        let room = if follows.is_some() { limit - (to - 1000 - self.heard.from) } else { limit };
        // All of a torrent's file may be here.
        let from = if follows.is_none() && until - from > limit { (at - limit / 2).clamp(from, until - limit) } else { from };
        let to = until.min(from + room.min(PIECE_MS));
        // Where a part begins may only be a guess, and a little too early.
        for late in [0, 10_000, 30_000] {
            let stretch = Stretch { from: from + late, to };
            if stretch.to - stretch.from < WORTH || late > 0 && follows.is_some() {
                break;
            }
            if let Some(heard) = self.hear(stretch, cancel)? {
                let before = (self.heard.from, self.heard.to());
                self.heard.add(heard);
                return Ok(if before == (self.heard.from, self.heard.to()) { More::Later } else { More::Heard });
            }
        }
        Ok(More::Later)
    }

    /// The subtitles of its `track`th subtitle track in `stretch`.
    pub fn subtitles(&mut self, track: usize, stretch: Stretch, cancel: &CancelToken) -> Result<Vec<Shown>, SyncError> {
        let stop = || cancel.is_cancelled();
        let mut input = self.input().ok_or_else(unread)?;
        let found = cut::subtitles(&mut *input, track, stretch, &stop);
        self.give_back(input);
        found.map_err(|e| match e {
            Failure::Stopped => SyncError::Cancelled,
            Failure::Pictures => SyncError::UnsupportedSubtitle("These subtitles are pictures, which can't be synced automatically".into()),
            Failure::Unknown => unread(),
        })
    }

    fn input(&mut self) -> Option<Box<dyn Input>> {
        match &mut self.from {
            From::Disk(path) => Some(Box::new(OnDisk::open(path, false).ok()?)),
            From::Torrent(path) => Some(Box::new(OnDisk::open(path, true).ok()?)),
            From::Cache(here) => Some(Box::new(here.take().or_else(|| webcache::Here::open(&self.uri))?)),
            From::Segments(_) => None,
        }
    }

    /// Keeps what was fetched of a web video's index for the next time.
    fn give_back(&mut self, input: Box<dyn Input>) {
        if let From::Cache(here) = &mut self.from {
            let input: Box<dyn std::any::Any> = input;
            *here = input.downcast().ok().map(|i| *i);
        }
    }

    /// `None` if there's nothing to hear there.
    fn hear(&mut self, stretch: Stretch, cancel: &CancelToken) -> Result<Option<Heard>, SyncError> {
        let stop = || cancel.is_cancelled();
        let Some(mut input) = self.input() else {
            return if let From::Disk(_) = self.from { Err(SyncError::Io("The video can't be read".into())) } else { Ok(None) };
        };
        let (part, mut file) = Part::new(&self.scratch)?;
        let found = cut::sound(&mut *input, self.track, stretch, &mut file, &stop);
        let mut length = stretch.to - stretch.from;
        // What to decode, where it starts, and which of its sound tracks.
        let decoded = match found {
            Ok(found) => Some((part.0.as_path(), found.from, 0)),
            Err(Failure::Stopped) => return Err(SyncError::Cancelled),
            // Another kind of file, which libVLC only knows its place in
            // from the start.
            Err(Failure::Unknown | Failure::Pictures) => match &self.from {
                From::Disk(path) => {
                    length += self.heard.to();
                    Some((path.as_path(), 0, self.track))
                }
                From::Cache(_) => {
                    length += self.heard.to();
                    file.set_len(0).and_then(|()| file.rewind()).map_err(no_room)?;
                    input.only_here(true);
                    let other = !cut::known(&mut *input);
                    (other && copy_here(&mut *input, &mut file, &stop)? > 0).then_some((part.0.as_path(), 0, self.track))
                }
                _ => None,
            },
        };
        drop(file);
        let heard = match decoded {
            Some((path, from, track)) => Some(Heard { from, loudness: self.decode(path, track, length, cancel)? }),
            None => None,
        };
        self.give_back(input);
        Ok(heard.filter(|heard| !heard.loudness.is_empty()))
    }

    /// Fetches the next segments of an HLS stream.
    fn fetch(&mut self, at: i64, limit: i64, cancel: &CancelToken) -> Result<More, SyncError> {
        let From::Segments(Some(segments)) = &self.from else { return Ok(More::Nothing) };
        let heard = !self.heard.loudness.is_empty();
        if heard && self.heard.to() - self.heard.from >= limit {
            return Ok(More::Nothing);
        }
        let start = if heard { self.heard.to() - 1000 } else { (at - 30_000).clamp(0, (segments.length() - PIECE_MS).max(0)) };
        let wanted: Vec<&Segment> = segments.list.iter().filter(|s| s.to > start && s.from < start + PIECE_MS).collect();
        let Some(first) = wanted.first().filter(|_| !heard || segments.length() > self.heard.to() + WORTH) else { return Ok(More::Nothing) };
        let (from, until) = (first.from, wanted.last().map_or(0, |s| s.to));
        let (part, mut file) = Part::new(&self.scratch)?;
        let mut init = None;
        let mut left = MOST_FETCHED;
        for segment in wanted {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            let unreachable = || SyncError::Io("This stream couldn't be read".into());
            let mut add = |url: &str| {
                let bytes = get(url, &self.headers, left).ok_or_else(unreachable)?;
                left -= bytes.len() as u64;
                file.write_all(&bytes).map_err(no_room)
            };
            if segment.init.is_some() && init != segment.init {
                init = segment.init.clone();
                add(init.as_deref().unwrap_or_default())?;
            }
            add(&segment.url)?;
            if left == 0 {
                break;
            }
        }
        drop(file);
        // A rendition of its own has just the one.
        let track = if segments.only_sound { 0 } else { self.track };
        let loudness = self.decode(&part.0, track, until - from + 1000, cancel)?;
        if loudness.is_empty() {
            return Ok(More::Nothing);
        }
        let before = self.heard.to();
        self.heard.add(Heard { from, loudness });
        Ok(if heard && self.heard.to() <= before { More::Nothing } else { More::Heard })
    }

    /// How loud sound track `track` of a file is, for `length` ms from its start.
    fn decode(&self, path: &Path, track: usize, length: i64, cancel: &CancelToken) -> Result<Vec<Loudness>, SyncError> {
        const SILENT: Duration = Duration::from_secs(30);
        let (out, _) = Part::new(&self.scratch)?;
        // At its own rate: libVLC's resampling here loses time as it goes.
        let modules = [
            Module::new("transcode").word("acodec", "s16l"),
            Module::new("std").chain("access", &[Module::new("file").flag("no-format")]).word("mux", "wav").text("dst", out.0.to_string_lossy()),
        ];
        let mut options = crate::convert::job_options();
        options.extend([":no-video", ":no-spu", ":no-sout-video", ":no-sout-spu"].map(String::from));
        options.extend([format!(":audio-track={track}"), format!(":stop-time={}", length / 1000 + 1), sout::option(&modules)]);
        let player = (self.player)().map_err(SyncError::Io)?;
        let result = player.open(&path.to_string_lossy(), &options, true, &[]).map_err(SyncError::Io);
        let (mut size, mut grew) = (0, Instant::now());
        let result = result.and_then(|()| {
            loop {
                if cancel.is_cancelled() {
                    return Err(SyncError::Cancelled);
                }
                if matches!(player.state(), State::Ended | State::Stopped | State::Error) {
                    return Ok(());
                }
                let now = std::fs::metadata(&out.0).map_or(0, |m| m.len());
                if now > size {
                    (size, grew) = (now, Instant::now());
                }
                // The most there can be: what it's told to end at is only
                // minded by some demuxers.
                if size > (length as u64 + 2000) * 192 * 2 * 8 || grew.elapsed() > SILENT {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        player.stop();
        player.shutdown();
        result?;
        let file = File::open(&out.0).map_err(|e| SyncError::Io(e.to_string()))?;
        Ok(loudness(BufReader::new(file), (length / FRAME_MS) as usize).unwrap_or_default())
    }
}

/// Why subtitles inside a video can't be read.
pub fn unread() -> SyncError {
    SyncError::UnsupportedSubtitle("The subtitles inside this kind of video can't be synced automatically".into())
}

fn no_room(e: std::io::Error) -> SyncError {
    SyncError::Io(format!("Couldn't write a temporary file: {e}"))
}

/// A temporary file, deleted when it's dropped.
struct Part(PathBuf);

impl Part {
    fn new(folder: &Path) -> Result<(Self, File), SyncError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = folder.join(format!("sync-{}-{}.part", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let file = File::create(&path).map_err(no_room)?;
        Ok((Self(path), file))
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Copies what's here from the start, without a gap.
fn copy_here(input: &mut dyn Input, out: &mut File, stop: &dyn Fn() -> bool) -> Result<u64, SyncError> {
    let mut buffer = vec![0; 1024 * 1024];
    let mut copied = 0;
    if input.seek(SeekFrom::Start(0)).is_err() {
        return Ok(0);
    }
    while let Ok(n @ 1..) = input.read(&mut buffer) {
        if stop() {
            return Err(SyncError::Cancelled);
        }
        out.write_all(&buffer[..n]).map_err(no_room)?;
        copied += n as u64;
    }
    Ok(copied)
}

/// How loud a WAV file is, for each of its first `most` frames.
pub fn loudness(mut wav: impl Read + Seek, most: usize) -> Option<Vec<Loudness>> {
    let mut header = [0; 12];
    wav.read_exact(&mut header).ok()?;
    let (mut rate, mut channels) = (0u32, 0u16);
    loop {
        let mut chunk = [0; 8];
        wav.read_exact(&mut chunk).ok()?;
        let len = u32::from_le_bytes(chunk[4..].try_into().ok()?);
        match &chunk[..4] {
            b"fmt " => {
                let mut format = vec![0; len as usize];
                wav.read_exact(&mut format).ok()?;
                channels = u16::from_le_bytes(format.get(2..4)?.try_into().ok()?);
                rate = u32::from_le_bytes(format.get(4..8)?.try_into().ok()?);
            }
            b"data" => break,
            _ => {
                wav.seek(SeekFrom::Current(i64::from(len) + i64::from(len % 2))).ok()?;
            }
        }
    }
    if rate < 4000 || channels == 0 {
        return None;
    }
    let rate = f64::from(rate);
    let mut filters = BANDS.map(|(from, to)| (Filter::above(from, rate), Filter::below(to.min(rate * 0.45), rate)));
    let mut out = Vec::new();
    let (mut sums, mut count, mut at) = ([0.0; BANDS.len()], 0u32, 0u64);
    let mut end = (rate * FRAME_MS as f64 / 1000.0) as u64;
    let mut buffer = vec![0; 64 * 1024 * 2 * usize::from(channels)];
    while out.len() < most {
        let mut got = 0;
        while got < buffer.len() {
            match wav.read(&mut buffer[got..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        if got == 0 {
            break;
        }
        for sample in buffer[..got].chunks_exact(2 * usize::from(channels)) {
            let (channel, _) = sample.as_chunks::<2>();
            let of = |i: usize| f64::from(i16::from_le_bytes(channel[i])) / 32768.0;
            // In surround sound, speech comes from the centre, which libVLC
            // has after the sides and the back, before the bass.
            let value = match channel.len() {
                n @ ..5 => (0..n).map(of).sum::<f64>() / n as f64,
                n => of(4.max(n - 2)) + (of(0) + of(1)) / 4.0,
            };
            for ((above, below), sum) in filters.iter_mut().zip(&mut sums) {
                *sum += below.next(above.next(value)).powi(2);
            }
            count += 1;
            at += 1;
            if at == end {
                out.push(sums.map(|sum| (10.0 * (sum / f64::from(count) + 1e-9).log10()) as f32));
                (sums, count) = ([0.0; BANDS.len()], 0);
                // Not a whole number of samples for every rate.
                end = ((out.len() + 1) as f64 * rate * FRAME_MS as f64 / 1000.0) as u64;
            }
        }
    }
    out.truncate(most);
    Some(out)
}

/// A second-order Butterworth filter.
struct Filter {
    b: [f64; 3],
    a: [f64; 2],
    past: [f64; 2],
}

impl Filter {
    fn above(hz: f64, rate: f64) -> Self {
        Self::new(hz, rate, |cos| [(1.0 + cos) / 2.0, -1.0 - cos])
    }

    fn below(hz: f64, rate: f64) -> Self {
        Self::new(hz, rate, |cos| [(1.0 - cos) / 2.0, 1.0 - cos])
    }

    fn new(hz: f64, rate: f64, b: impl Fn(f64) -> [f64; 2]) -> Self {
        let (sin, cos) = (std::f64::consts::TAU * hz / rate).sin_cos();
        let alpha = sin * std::f64::consts::FRAC_1_SQRT_2;
        let [outer, middle] = b(cos).map(|b| b / (1.0 + alpha));
        Self { b: [outer, middle, outer], a: [-2.0 * cos / (1.0 + alpha), (1.0 - alpha) / (1.0 + alpha)], past: [0.0; 2] }
    }

    fn next(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.past[0];
        self.past = [self.b[1] * x - self.a[0] * y + self.past[1], self.b[2] * x - self.a[1] * y];
        y
    }
}

// HLS

struct Segment {
    url: String,
    /// What comes before the first segment with the same.
    init: Option<String>,
    from: i64,
    to: i64,
}

struct Segments {
    list: Vec<Segment>,
    /// They're of a rendition with nothing but sound.
    only_sound: bool,
}

const MOST_PLAYLIST: u64 = 16 * 1024 * 1024;
/// The longest stream that's believed, a month.
const MOST_SECONDS: f64 = 2_678_400.0;

fn request(url: &str, headers: &[(&'static str, String)]) -> Option<reqwest::blocking::Response> {
    let mut asking = crate::container::source::client().ok()?.get(url);
    for (name, value) in headers {
        asking = asking.header(*name, value);
    }
    asking.send().ok()?.error_for_status().ok()
}

/// At most `most` bytes of it.
fn get(url: &str, headers: &[(&'static str, String)], most: u64) -> Option<Vec<u8>> {
    // Once more: a stream's servers are busy ones.
    (0..2).find_map(|_| {
        let mut bytes = Vec::new();
        request(url, headers)?.take(most).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    })
}

/// A playlist, and the address it came from in the end. Not the start of a
/// video or a radio station, which could go on for ever.
fn playlist(url: &str, headers: &[(&'static str, String)]) -> Option<(reqwest::Url, String)> {
    let response = request(url, headers)?;
    let base = response.url().clone();
    let mut reader = BufReader::new(response.take(MOST_PLAYLIST));
    if !reader.fill_buf().ok()?.trim_ascii_start().trim_prefix(b"\xEF\xBB\xBF").starts_with(b"#EXT") {
        return None;
    }
    let mut text = String::new();
    reader.read_to_string(&mut text).ok()?;
    Some((base, text))
}

/// The value of `name` in a tag's list of them.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag.split_once(':')?.1;
    loop {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => after.split_at(after.find(',').unwrap_or(after.len())),
        };
        if key.trim() == name {
            return Some(value);
        }
        rest = next.trim_start_matches(',');
    }
}

impl Segments {
    /// `None` for what isn't an HLS stream, a live one (which has no times to
    /// go by), or one that's encrypted.
    fn find(url: &str, headers: &[(&'static str, String)]) -> Option<Self> {
        let (base, text) = playlist(url, headers)?;
        if !text.contains("#EXT-X-STREAM-INF") {
            return Self::read(&base, &text, false);
        }
        // Sound on its own is the least to fetch, or else the smallest video.
        let (sound, video) = variants(&text);
        let only_sound = sound.is_some();
        let (base, text) = playlist(base.join(sound.or(video)?).ok()?.as_str(), headers)?;
        Self::read(&base, &text, only_sound)
    }

    fn read(base: &reqwest::Url, text: &str, only_sound: bool) -> Option<Self> {
        let full = |url: &str| base.join(url).ok().map(String::from);
        let (mut list, mut init, mut at, mut length, mut ended) = (Vec::new(), None, 0.0, 0.0, false);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some(info) = line.strip_prefix("#EXTINF:") {
                length = info.split(',').next()?.trim().parse::<f64>().ok().filter(|s| (0.0..=MOST_SECONDS).contains(s))? * 1000.0;
            } else if line.starts_with("#EXT-X-MAP:") {
                if attribute(line, "BYTERANGE").is_some() {
                    return None;
                }
                init = Some(full(attribute(line, "URI")?)?);
            } else if line.starts_with("#EXT-X-BYTERANGE") || line.starts_with("#EXT-X-KEY") && attribute(line, "METHOD") != Some("NONE") {
                return None;
            } else if line.starts_with("#EXT-X-ENDLIST") {
                ended = true;
            } else if !line.starts_with('#') {
                list.push(Segment { url: full(line)?, init: init.clone(), from: at as i64, to: (at + length) as i64 });
                at += length;
                if at > MOST_SECONDS * 1000.0 {
                    return None;
                }
            }
        }
        (ended && !list.is_empty()).then_some(Self { list, only_sound })
    }

    fn length(&self) -> i64 {
        self.list.last().map_or(0, |s| s.to)
    }
}

/// The addresses of a stream's default sound on its own, if it has that, and
/// of its smallest video.
fn variants(text: &str) -> (Option<&str>, Option<&str>) {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let sounds = || lines.iter().filter(|l| l.starts_with("#EXT-X-MEDIA:") && attribute(l, "TYPE") == Some("AUDIO") && attribute(l, "URI").is_some());
    let sound = sounds().find(|l| attribute(l, "DEFAULT") == Some("YES")).or_else(|| sounds().next()).and_then(|l| attribute(l, "URI"));
    let video = lines
        .windows(2)
        .filter(|w| w[0].starts_with("#EXT-X-STREAM-INF:") && !w[1].starts_with('#'))
        .min_by_key(|w| attribute(w[0], "BANDWIDTH").and_then(|b| b.parse::<u64>().ok()).unwrap_or(u64::MAX))
        .map(|w| w[1]);
    (sound, video)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(info: &str) -> Option<Segments> {
        let text = format!("#EXTM3U\n#EXTINF:{info},\na.ts\n#EXTINF:{info},\nb.ts\n#EXT-X-ENDLIST\n");
        Segments::read(&"https://example.org/film/list.m3u8".parse().unwrap(), &text, false)
    }

    #[test]
    fn a_playlist_with_impossible_lengths_isnt_read() {
        let segments = read("6.5").unwrap();
        assert_eq!((segments.length(), segments.list[1].from, segments.list[1].url.as_str()), (13_000, 6_500, "https://example.org/film/b.ts"));
        for info in ["-10", "NaN", "inf", "1e16", "2000000"] {
            assert!(read(info).is_none(), "{info}");
        }
    }

    #[test]
    fn a_wav_chunk_of_odd_length_is_passed_over() {
        let mut wav = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0\x01\0\x01\0\x40\x1F\0\0\x80\x3E\0\0\x02\0\x10\0data".to_vec();
        wav.extend(640u32.to_le_bytes());
        wav.extend([0; 640]);
        assert_eq!(loudness(std::io::Cursor::new(wav), 100).unwrap().len(), 2);
    }
}
