//! Cuts a stretch of one sound track out of an MKV/WebM or MP4/MOV file into
//! a small file of its own, and reads when a stretch of a subtitle track is
//! shown. Syncing subtitles takes both.
//!
//! libVLC decodes the small file from its start. Having it start in the
//! middle of the video instead doesn't say where it really did: at a
//! keyframe somewhere before, or for some files at the beginning.
//!
//! Only the track's own packets are read, so it takes little of a file on a
//! disk, and of a video on the web only what's already here ([`Input`]).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use super::mkv::{self, EbmlIter};
use super::mp4::{self, BoxIter};

/// What's read: a file, or a part of one.
pub trait Input: Read + Seek + std::any::Any {
    fn size(&self) -> u64;
    /// Whether reading what isn't here already fails rather than fetching it.
    fn only_here(&mut self, _only: bool) {}
    /// Whether what isn't here reads as zeros.
    fn has_holes(&self) -> bool {
        false
    }
}

/// A file on a disk.
pub struct OnDisk {
    file: File,
    size: u64,
    holes: bool,
}

impl OnDisk {
    /// With `holes`, it may still be downloading: what's missing is zeros.
    pub fn open(path: &std::path::Path, holes: bool) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size, holes })
    }
}

impl Read for OnDisk {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for OnDisk {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Input for OnDisk {
    fn size(&self) -> u64 {
        self.size
    }

    fn has_holes(&self) -> bool {
        self.holes
    }
}

/// A stretch of a video, in ms.
#[derive(Clone, Copy, Debug)]
pub struct Stretch {
    pub from: i64,
    pub to: i64,
}

/// When a subtitle is shown, and its text if that can be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub from: i64,
    pub to: i64,
    pub text: String,
}

/// Why nothing could be cut.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Another kind of file, or one laid out in a way this doesn't read.
    Unknown,
    /// The subtitles are pictures.
    Pictures,
    /// Nobody waits for it any more.
    Stopped,
}

/// Packets further apart than this aren't one piece of sound: libVLC would
/// join them, and what follows would seem to come too early.
const GAP_MS: f64 = 400.0;
/// Most of a file's index that's read.
const MAX_INDEX: u64 = 64 * 1024 * 1024;
const MAX_PACKET: u64 = 8 * 1024 * 1024;
/// Most entries of an MP4's tables. Raw sound has one for each sample.
const MAX_ENTRIES: usize = 8_000_000;

type Stop<'a> = &'a dyn Fn() -> bool;

fn at(input: &mut dyn Input, pos: u64, len: usize) -> Option<Vec<u8>> {
    input.seek(SeekFrom::Start(pos)).ok()?;
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// As many of the `len` bytes from `pos` as there are.
fn up_to<'a>(input: &mut dyn Input, pos: u64, bytes: &'a mut [u8]) -> Option<&'a [u8]> {
    input.seek(SeekFrom::Start(pos)).ok()?;
    let mut got = 0;
    while got < bytes.len() {
        match input.read(&mut bytes[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    (got > 0).then_some(&bytes[..got])
}

/// Which kind of file it is, by how it starts.
fn is_mkv(input: &mut dyn Input) -> Option<bool> {
    let start = at(input, 0, 12)?;
    if start.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some(true);
    }
    [&b"ftyp"[..], b"moov", b"mdat", b"wide", b"free", b"skip"].contains(&&start[4..8]).then_some(false)
}

/// Writes what there is of the `track`th sound track (from 0, in libVLC's
/// order) in `stretch` to `out`, which has to be empty, and says what
/// stretch that is.
pub fn sound(input: &mut dyn Input, track: usize, stretch: Stretch, out: &mut File, stop: Stop) -> Result<Stretch, Failure> {
    input.only_here(false);
    match is_mkv(input).ok_or(Failure::Unknown)? {
        true => mkv_sound(input, track, stretch, out, stop),
        false => mp4_sound(input, track, stretch, out, stop),
    }
}

/// The subtitles of the `track`th subtitle track shown in `stretch`.
pub fn subtitles(input: &mut dyn Input, track: usize, stretch: Stretch, stop: Stop) -> Result<Vec<Shown>, Failure> {
    input.only_here(false);
    match is_mkv(input).ok_or(Failure::Unknown)? {
        true => mkv_subtitles(input, track, stretch, stop),
        false => mp4_subtitles(input, track, stretch, stop),
    }
}

// Matroska

const ID_TIMESTAMP: u32 = 0xE7;
const ID_BLOCK_DURATION: u32 = 0x9B;
const SOUND: u64 = 2;
const SUBTITLES: u64 = 17;

struct Track<'a> {
    number: u64,
    codec: String,
    /// The whole entry, as it is in the file.
    entry: &'a [u8],
}

struct Layout {
    /// How long a tick is, in ms.
    tick: f64,
    tracks: Vec<u8>,
    /// Where the clusters that can be started from are, and their times.
    cues: Vec<(i64, u64)>,
    first_cluster: u64,
    end: u64,
}

fn layout(input: &mut dyn Input) -> Option<Layout> {
    let mut input = input;
    let size = input.size();
    input.seek(SeekFrom::Start(0)).ok()?;
    let (_, header, data) = mkv::read_element_header(&mut input, size).ok()?;
    input.seek(SeekFrom::Start(data + header?)).ok()?;
    let (id, segment, start) = mkv::read_element_header(&mut input, size).ok()?;
    if id != mkv::ID_SEGMENT {
        return None;
    }
    let end = segment.map_or(size, |s| start.saturating_add(s).min(size));
    let (mut elsewhere, mut found) = (Vec::new(), std::collections::HashMap::new());
    let (mut pos, mut first_cluster) = (start, None);
    for _ in 0..512 {
        input.seek(SeekFrom::Start(pos)).ok()?;
        let Ok((id, len, data)) = mkv::read_element_header(&mut input, end) else { break };
        if id == mkv::ID_CLUSTER {
            first_cluster = Some(pos);
            break;
        }
        let len = len?;
        if id == mkv::ID_SEEK_HEAD && len <= MAX_INDEX {
            mkv::parse_seek_head(&at(input, data, len as usize)?, start, &mut elsewhere);
        }
        found.insert(id, (data, len));
        pos = data + len;
    }
    let mut section = |id: u32| {
        let (data, len) = found.get(&id).copied().or_else(|| {
            let (_, pos) = elsewhere.iter().find(|(i, pos)| *i == id && *pos < end)?;
            input.seek(SeekFrom::Start(*pos)).ok()?;
            let (found, len, data) = mkv::read_element_header(&mut input, end).ok()?;
            (found == id).then_some((data, len?))
        })?;
        (len <= MAX_INDEX).then(|| at(input, data, len as usize)).flatten()
    };
    let scale = section(mkv::ID_INFO)
        .and_then(|info| EbmlIter::new(&info).find(|(id, _)| *id == mkv::ID_TIMESTAMP_SCALE).map(|(_, v)| mkv::read_uint(v)))
        .filter(|s| *s > 0)
        .unwrap_or(1_000_000);
    let tick = scale as f64 / 1e6;
    let tracks = section(mkv::ID_TRACKS)?;
    let mut cues = Vec::new();
    for (_, point) in EbmlIter::new(&section(mkv::ID_CUES).unwrap_or_default()).filter(|(id, _)| *id == mkv::ID_CUE_POINT) {
        let (mut time, mut cluster) = (None, None);
        for (id, value) in EbmlIter::new(point) {
            match id {
                mkv::ID_CUE_TIME => time = Some((mkv::read_uint(value) as f64 * tick) as i64),
                mkv::ID_CUE_TRACK_POSITIONS if cluster.is_none() => {
                    cluster = EbmlIter::new(value).find(|(id, _)| *id == mkv::ID_CUE_CLUSTER_POSITION).map(|(_, v)| start.saturating_add(mkv::read_uint(v)));
                }
                _ => {}
            }
        }
        cues.extend(time.zip(cluster).filter(|(_, at)| *at < end));
    }
    cues.sort_unstable();
    Some(Layout { tick, tracks, cues, first_cluster: first_cluster?, end })
}

impl Layout {
    /// The tracks of a kind, in libVLC's order: by their number.
    fn tracks(&self, kind: u64) -> Vec<Track<'_>> {
        let mut tracks: Vec<Track> = EbmlIter::new(&self.tracks)
            .filter(|(id, _)| *id == mkv::ID_TRACK_ENTRY)
            .filter_map(|(_, entry)| {
                let value = |wanted: u32| EbmlIter::new(entry).find(|(id, _)| *id == wanted).map(|(_, v)| v);
                (mkv::read_uint(value(mkv::ID_TRACK_TYPE)?) == kind).then_some(())?;
                let codec = String::from_utf8_lossy(value(mkv::ID_CODEC_ID)?).trim_end_matches('\0').to_string();
                Some(Track { number: mkv::read_uint(value(mkv::ID_TRACK_NUMBER)?), codec, entry })
            })
            .collect();
        tracks.sort_by_key(|t| t.number);
        tracks
    }

    /// Gives each block of track `number` from around `from` on: its time and
    /// length in ms, and its contents from the track number on. Ends when
    /// told to (`false`), or where the file (or what's here of it) does.
    fn blocks(&self, input: &mut dyn Input, number: u64, from: i64, stop: Stop, mut block: impl FnMut(f64, Option<f64>, &[u8]) -> bool) -> Result<(), Failure> {
        let before = self.cues.partition_point(|(time, _)| *time <= from);
        let mut pos = if before == 0 { self.first_cluster } else { self.cues[before - 1].1 };
        input.only_here(true);
        let mut time = 0i64;
        let mut head = [0; 48];
        let mut passed = 0u32;
        while pos < self.end {
            passed += 1;
            if passed.is_multiple_of(256) && stop() {
                return Err(Failure::Stopped);
            }
            let Some(head) = up_to(input, pos, &mut head) else { break };
            let Some((id, id_len)) = mkv::read_vint_id(head) else { break };
            let Some((len, len_len)) = mkv::read_vint_value(&head[id_len..]) else { break };
            let start = id_len + len_len;
            let data = pos + start as u64;
            if id == mkv::ID_CLUSTER {
                // Its elements come next, however long it says it is.
                pos = data;
                continue;
            }
            let Some(len) = len else { break };
            pos = data + len;
            // Nothing but these and a few small others are in a cluster.
            if id == 0 || len > self.end {
                break;
            }
            let inside = &head[start..];
            let whole = |input: &mut dyn Input| (len <= MAX_PACKET).then(|| at(input, data, len as usize)).flatten();
            let of_track = |contents: &[u8]| matches!(mkv::read_vint_value(contents), Some((Some(n), _)) if n == number);
            let when = |contents: &[u8]| {
                let (_, n) = mkv::read_vint_value(contents)?;
                let relative = i16::from_be_bytes(contents.get(n..n + 2)?.try_into().ok()?);
                Some(time.saturating_add(i64::from(relative)) as f64 * self.tick)
            };
            match id {
                ID_TIMESTAMP => match at(input, data, len.min(8) as usize) {
                    Some(value) => time = mkv::read_uint(&value) as i64,
                    None => break,
                },
                mkv::ID_SIMPLE_BLOCK if of_track(inside) => {
                    let Some(contents) = whole(input) else { break };
                    let Some(at) = when(&contents) else { break };
                    if !block(at, None, &contents) {
                        break;
                    }
                }
                mkv::ID_BLOCK_GROUP => {
                    // The block comes first but for a few odd files, so one
                    // of another track needn't be read.
                    let first = mkv::read_vint_id(inside).filter(|(id, _)| *id == mkv::ID_BLOCK);
                    let other = first.and_then(|(_, n)| Some(!of_track(&inside[n + mkv::read_vint_value(&inside[n..])?.1..])));
                    if other == Some(true) {
                        continue;
                    }
                    let Some(group) = whole(input) else { break };
                    let value = |wanted: u32| EbmlIter::new(&group).find(|(id, _)| *id == wanted).map(|(_, v)| v);
                    let Some(contents) = value(mkv::ID_BLOCK).filter(|c| of_track(c)) else { continue };
                    let Some(at) = when(contents) else { break };
                    if !block(at, value(ID_BLOCK_DURATION).map(|d| mkv::read_uint(d) as f64 * self.tick), contents) {
                        break;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn element(id: u32, contents: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let mut out = id[id.iter().position(|b| *b != 0).unwrap_or(3)..].to_vec();
    out.extend_from_slice(&((contents.len() as u64) | 1 << 56).to_be_bytes());
    out.extend_from_slice(contents);
    out
}

fn mkv_sound(input: &mut dyn Input, track: usize, stretch: Stretch, out: &mut File, stop: Stop) -> Result<Stretch, Failure> {
    let layout = layout(input).ok_or(Failure::Unknown)?;
    let tracks = layout.tracks(SOUND);
    let track = tracks.get(track).ok_or(Failure::Unknown)?;

    let mut header = element(mkv::ID_EBML, &[element(0x4282, b"matroska"), element(0x4287, &[4]), element(0x4285, &[2])].concat());
    header.extend([0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]); // A segment of any length.
    header.extend(element(mkv::ID_INFO, &element(mkv::ID_TIMESTAMP_SCALE, &1_000_000u32.to_be_bytes())));
    header.extend(element(mkv::ID_TRACKS, &element(mkv::ID_TRACK_ENTRY, track.entry)));
    let mut writing = std::io::BufWriter::new(out);
    writing.write_all(&header).map_err(|_| Failure::Unknown)?;

    // Silence that isn't compressed is zeros too.
    let holes = input.has_holes() && !track.codec.starts_with("A_PCM/");
    let (mut first, mut last) = (None, None::<f64>);
    layout.blocks(input, track.number, stretch.from, stop, |time, _, contents| {
        if time < stretch.from as f64 {
            return true;
        }
        if time > stretch.to as f64 || last.is_some_and(|last| time - last > GAP_MS) {
            return false;
        }
        if holes && is_hole(contents) {
            // Not here yet, so it starts later than asked.
            return first.is_none();
        }
        let start = *first.get_or_insert(time);
        last = Some(time);
        // Each in a cluster of its own, at its time from the start of the cut.
        let mut contents = contents.to_vec();
        if let Some((_, n)) = mkv::read_vint_value(&contents) {
            contents[n..n + 2].fill(0);
        }
        let at = ((time - start).max(0.0).round() as u64).to_be_bytes();
        let cluster = element(mkv::ID_CLUSTER, &[element(ID_TIMESTAMP, &at), element(mkv::ID_SIMPLE_BLOCK, &contents)].concat());
        writing.write_all(&cluster).is_ok()
    })?;
    writing.flush().map_err(|_| Failure::Unknown)?;
    let (first, last) = first.zip(last).ok_or(Failure::Unknown)?;
    Ok(Stretch { from: first.round() as i64, to: last.round() as i64 })
}

/// Whether a packet is only zeros: a part of a torrent that isn't here yet.
fn is_hole(packet: &[u8]) -> bool {
    packet.len() > 64 && packet[8..].iter().all(|b| *b == 0)
}

fn mkv_subtitles(input: &mut dyn Input, track: usize, stretch: Stretch, stop: Stop) -> Result<Vec<Shown>, Failure> {
    let layout = layout(input).ok_or(Failure::Unknown)?;
    let tracks = layout.tracks(SUBTITLES);
    let track = tracks.get(track).ok_or(Failure::Unknown)?;
    if !track.codec.starts_with("S_TEXT/") && !["S_ASS", "S_SSA"].contains(&track.codec.as_str()) {
        return Err(Failure::Pictures);
    }
    let fields = track.codec.ends_with("ASS") || track.codec.ends_with("SSA");
    let packing = Packing::of(track.entry);
    let mut shown = Vec::new();
    layout.blocks(input, track.number, stretch.from, stop, |time, length, contents| {
        if time > stretch.to as f64 {
            return false;
        }
        if let (Some(length), Some((_, n))) = (length, mkv::read_vint_value(contents)) {
            let text = contents.get(n + 3..).and_then(|packed| packing.unpack(packed)).unwrap_or_default();
            let text = String::from_utf8_lossy(&text).into_owned();
            // After when it's read, its layer, style, name, margins and effect.
            let text = if fields { text.splitn(9, ',').nth(8).unwrap_or_default().to_string() } else { text };
            shown.push(Shown { from: time as i64, to: (time + length) as i64, text });
        }
        true
    })?;
    Ok(shown)
}

/// How a track's packets are packed.
enum Packing {
    None,
    Zlib,
    /// Each lacks the same first bytes.
    Start(Vec<u8>),
}

impl Packing {
    fn of(entry: &[u8]) -> Self {
        let inside = |bytes: &[u8], wanted: u32| EbmlIter::new(bytes).find(|(id, _)| *id == wanted).map(|(_, v)| v.to_vec());
        let packed = inside(entry, mkv::ID_CONTENT_ENCODINGS).and_then(|e| inside(&e, mkv::ID_CONTENT_ENCODING)).and_then(|e| inside(&e, mkv::ID_CONTENT_COMPRESSION));
        match packed {
            None => Self::None,
            Some(p) if inside(&p, mkv::ID_CONTENT_COMP_ALGO).is_some_and(|a| mkv::read_uint(&a) == 3) => Self::Start(inside(&p, mkv::ID_CONTENT_COMP_SETTINGS).unwrap_or_default()),
            Some(_) => Self::Zlib,
        }
    }

    fn unpack(&self, packet: &[u8]) -> Option<Vec<u8>> {
        match self {
            Self::None => Some(packet.to_vec()),
            Self::Start(start) => Some([start, packet].concat()),
            Self::Zlib => {
                let mut out = Vec::new();
                flate2::read::ZlibDecoder::new(packet).take(MAX_PACKET).read_to_end(&mut out).ok()?;
                Some(out)
            }
        }
    }
}

// MP4

/// One track's packets.
struct Samples<'a> {
    stsd: &'a [u8],
    hdlr: &'a [u8],
    timescale: u32,
    /// When its first is, on the video's clock, in ms.
    offset: i64,
    stts: Vec<(u32, u32)>,
    stsc: Vec<mp4::StscEntry>,
    size: u32,
    count: usize,
    sizes: Vec<u32>,
    chunks: Vec<u64>,
}

struct Sample {
    /// In the track's own ticks.
    time: u64,
    ticks: u32,
    pos: u64,
    size: u32,
}

fn child<'a>(bytes: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(bytes, |inside, name| BoxIter::new(inside).find(|(kind, _)| kind == *name).map(|(_, contents)| contents))
}

fn moov(input: &mut dyn Input) -> Option<Vec<u8>> {
    let size = input.size();
    let mut pos = 0;
    for _ in 0..4096 {
        let mut head = [0; 16];
        let head = up_to(input, pos, &mut head)?;
        let short = u64::from(mp4::be_u32(head, 0)?);
        let (start, len) = match short {
            0 => (8, size - pos),
            1 => (16, u64::from_be_bytes(head.get(8..16)?.try_into().ok()?)),
            n => (8, n),
        };
        if len < start {
            return None;
        }
        if head.get(4..8)? == b"moov" {
            return (len <= MAX_INDEX).then(|| at(input, pos + start, (len - start) as usize)).flatten();
        }
        pos = pos.checked_add(len)?;
    }
    None
}

impl<'a> Samples<'a> {
    /// The `nth` track that `is` what's looked for, by its handler and codec.
    fn of(moov: &'a [u8], nth: usize, is: impl Fn(&[u8], &[u8]) -> bool) -> Option<Self> {
        let movie = child(moov, &[b"mvhd"]).and_then(mp4::parse_mvhd).map_or(1000, |(timescale, _)| timescale);
        let (trak, stbl) = BoxIter::new(moov)
            .filter(|(kind, _)| kind == b"trak")
            .filter_map(|(_, trak)| Some((trak, child(trak, &[b"mdia", b"minf", b"stbl"])?)))
            .filter(|(trak, stbl)| {
                let handler = child(trak, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)).unwrap_or_default();
                let codec = child(stbl, &[b"stsd"]).and_then(|d| d.get(12..16)).unwrap_or_default();
                is(handler, codec)
            })
            .nth(nth)?;
        let mdhd = child(trak, &[b"mdia", b"mdhd"])?;
        let timescale = mp4::be_u32(mdhd, if *mdhd.first()? == 1 { 20 } else { 12 }).filter(|t| *t > 0)?;
        let table = |name: &[u8; 4]| child(stbl, &[name]);
        let (size, count, sizes) = mp4::parse_stsz(table(b"stsz")?, MAX_ENTRIES)?;
        let chunks = table(b"stco").map(|b| mp4::parse_stco(b, MAX_ENTRIES)).or_else(|| table(b"co64").map(|b| mp4::parse_co64(b, MAX_ENTRIES)))?;
        let samples = Self {
            stsd: table(b"stsd")?,
            hdlr: child(trak, &[b"mdia", b"hdlr"])?,
            timescale,
            offset: child(trak, &[b"edts", b"elst"]).map_or(0, |e| mp4::parse_elst_offset(e, movie, timescale)),
            stts: mp4::parse_stts(table(b"stts")?, MAX_ENTRIES),
            stsc: mp4::parse_stsc(table(b"stsc")?, MAX_ENTRIES),
            size,
            count,
            sizes,
            chunks,
        };
        // Fragments list theirs elsewhere, and more than one kind of sound
        // in a track can't be cut as one.
        let whole = samples.count > 0 && samples.count < MAX_ENTRIES && !samples.chunks.is_empty() && !samples.stsc.is_empty();
        (whole && samples.stsc.iter().all(|e| e.sample_desc_index == samples.stsc[0].sample_desc_index)).then_some(samples)
    }

    fn ms(&self, ticks: u64) -> i64 {
        i64::try_from(u128::from(ticks) * 1000 / u128::from(self.timescale)).unwrap_or(i64::MAX).saturating_add(self.offset)
    }

    fn all(&self) -> impl Iterator<Item = Sample> + '_ {
        let mut times = self.stts.iter().flat_map(|(count, ticks)| std::iter::repeat_n(*ticks, *count as usize));
        let (mut entry, mut chunk, mut in_chunk, mut pos, mut time) = (0, 0, 0, self.chunks[0], 0);
        (0..self.count).map_while(move |i| {
            if in_chunk == self.stsc[entry].samples_per_chunk {
                chunk += 1;
                in_chunk = 0;
                pos = *self.chunks.get(chunk)?;
                while self.stsc.get(entry + 1).is_some_and(|next| next.first_chunk as usize <= chunk + 1) {
                    entry += 1;
                }
            }
            let size = if self.size > 0 { self.size } else { *self.sizes.get(i)? };
            let sample = Sample { time, ticks: times.next()?, pos, size };
            in_chunk += 1;
            pos = pos.saturating_add(u64::from(size));
            time += u64::from(sample.ticks);
            Some(sample)
        })
    }
}

fn mp4_sound(input: &mut dyn Input, track: usize, stretch: Stretch, out: &mut File, stop: Stop) -> Result<Stretch, Failure> {
    let moov = moov(input).ok_or(Failure::Unknown)?;
    let track = Samples::of(&moov, track, |handler, _| handler == b"soun").ok_or(Failure::Unknown)?;
    input.only_here(true);
    let holes = input.has_holes();
    let mut writing = std::io::BufWriter::new(out);
    let failed = |_| Failure::Unknown;
    let ftyp = boxed(b"ftyp", &[b"isom\0\0\x02\0isommp42"]);
    writing.write_all(&ftyp).map_err(failed)?;
    writing.write_all(&[0, 0, 0, 1, b'm', b'd', b'a', b't', 0, 0, 0, 0, 0, 0, 0, 0]).map_err(failed)?;
    let data = ftyp.len() as u64 + 16;

    let (mut sizes, mut times, mut total) = (Vec::new(), Vec::<(u32, u32)>::new(), 0u64);
    let (mut from, mut to) = (None, 0);
    // Packets next to each other are read at once.
    let mut wanted = track.all().skip_while(|s| track.ms(s.time) < stretch.from).take_while(|s| track.ms(s.time) <= stretch.to).peekable();
    'all: while let Some(first) = wanted.next() {
        if stop() {
            return Err(Failure::Stopped);
        }
        let mut piece = vec![first];
        let mut len = u64::from(piece[0].size);
        while let Some(next) = wanted.next_if(|s| Some(s.pos) == piece[0].pos.checked_add(len) && len < 256 * 1024) {
            len += u64::from(next.size);
            piece.push(next);
        }
        let Some(bytes) = (len <= MAX_PACKET).then(|| at(input, piece[0].pos, len as usize)).flatten() else {
            // Not here yet, so it starts later than asked.
            if from.is_none() {
                continue;
            }
            break;
        };
        let mut start = 0;
        for sample in piece {
            let packet = &bytes[start..start + sample.size as usize];
            start += sample.size as usize;
            if holes && is_hole(packet) {
                if from.is_none() {
                    continue;
                }
                break 'all;
            }
            writing.write_all(packet).map_err(failed)?;
            total += packet.len() as u64;
            sizes.push(sample.size);
            match times.last_mut() {
                Some((count, ticks)) if *ticks == sample.ticks => *count += 1,
                _ => times.push((1, sample.ticks)),
            }
            from.get_or_insert(track.ms(sample.time));
            to = track.ms(sample.time + u64::from(sample.ticks));
        }
    }
    let from = from.ok_or(Failure::Unknown)?;

    let be = |values: &[u32]| values.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
    let ticks: u64 = times.iter().map(|(count, ticks)| u64::from(*count) * u64::from(*ticks)).sum();
    let (ticks, length) = (ticks.min(u32::MAX.into()) as u32, to.saturating_sub(from).clamp(0, u32::MAX.into()) as u32);
    let unity = be(&[0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000]);
    let stbl = boxed(
        b"stbl",
        &[
            &boxed(b"stsd", &[track.stsd]),
            &boxed(b"stts", &[&be(&[0, times.len() as u32]), &be(&times.iter().flat_map(|(c, t)| [*c, *t]).collect::<Vec<_>>())]),
            &boxed(b"stsc", &[&be(&[0, 1, 1, sizes.len() as u32, track.stsc[0].sample_desc_index])]),
            &boxed(b"stsz", &[&be(&[0, 0, sizes.len() as u32]), &be(&sizes)]),
            &boxed(b"stco", &[&be(&[0, 1, data as u32])]),
        ],
    );
    let dinf = boxed(b"dinf", &[&boxed(b"dref", &[&be(&[0, 1]), &boxed(b"url ", &[&be(&[1])])])]);
    let minf = boxed(b"minf", &[&boxed(b"smhd", &[&[0; 8]]), &dinf, &stbl]);
    let mdhd = boxed(b"mdhd", &[&be(&[0, 0, 0, track.timescale, ticks, 0x55C4_0000])]);
    let mdia = boxed(b"mdia", &[&mdhd, &boxed(b"hdlr", &[track.hdlr]), &minf]);
    let tkhd = boxed(b"tkhd", &[&be(&[7, 0, 0, 1, 0, length, 0, 0, 0, 0x0100_0000]), &unity, &[0; 8]]);
    let mvhd = boxed(b"mvhd", &[&be(&[0, 0, 0, 1000, length, 0x1_0000, 0x0100_0000, 0, 0]), &unity, &[0; 24], &be(&[2])]);
    writing.write_all(&boxed(b"moov", &[&mvhd, &boxed(b"trak", &[&tkhd, &mdia])])).map_err(failed)?;
    let out = writing.into_inner().map_err(|_| Failure::Unknown)?;
    out.seek(SeekFrom::Start(data - 8)).map_err(failed)?;
    out.write_all(&(total + 16).to_be_bytes()).map_err(failed)?;
    Ok(Stretch { from, to })
}

fn boxed(name: &[u8; 4], contents: &[&[u8]]) -> Vec<u8> {
    let contents = contents.concat();
    [&(contents.len() as u32 + 8).to_be_bytes()[..], name, &contents].concat()
}

fn mp4_subtitles(input: &mut dyn Input, track: usize, stretch: Stretch, stop: Stop) -> Result<Vec<Shown>, Failure> {
    let moov = moov(input).ok_or(Failure::Unknown)?;
    // Chapter names are a "text" track too, but not of this codec.
    let is = |handler: &[u8], codec: &[u8]| matches!(handler, b"sbtl" | b"subt" | b"subp") || (handler == b"text" && codec == b"tx3g");
    let track = Samples::of(&moov, track, is).ok_or(Failure::Unknown)?;
    if track.stsd.get(12..16) != Some(b"tx3g") {
        return Err(Failure::Pictures);
    }
    input.only_here(true);
    let mut shown = Vec::new();
    for sample in track.all() {
        let (from, to) = (track.ms(sample.time), track.ms(sample.time + u64::from(sample.ticks)));
        if to < stretch.from {
            continue;
        }
        if from > stretch.to {
            break;
        }
        if stop() {
            return Err(Failure::Stopped);
        }
        // Two bytes say how long the text is: none while nothing is shown.
        if sample.size <= 2 {
            continue;
        }
        let Some(packet) = (u64::from(sample.size) <= MAX_PACKET).then(|| at(input, sample.pos, sample.size as usize)).flatten() else { break };
        let len = usize::from(mp4::be_u16(&packet, 0).unwrap_or(0));
        let text = String::from_utf8_lossy(packet.get(2..2 + len).unwrap_or_default()).into_owned();
        if !text.is_empty() {
            shown.push(Shown { from, to, text });
        }
    }
    Ok(shown)
}

/// Whether it's a kind of file that can be cut.
pub fn known(input: &mut dyn Input) -> bool {
    is_mkv(input).is_some()
}
